//! One run: classify the diff, prove the clean code, get mutants, test them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::advice::{self, TestFile};
use crate::config::{Config, Target};
use crate::crew::{Crew, Task, both, explain, spread};
use crate::exec::{self, Interrupt, Spec};
use crate::generator::{self, Gate};
use crate::lines::{self, Lines};
use crate::plan::{self, Kind, Mutant, Plan, SavedFile, SavedMutant, Segment};
use crate::progress::say;
use crate::repo::{Change, Home, Repo, sha256};
use crate::report::{
    Dismissals, Ignored, MutantResult, PlanInfo, Report, Status, TestsShown, Timing,
};
use crate::rust_lang;
use crate::spacing;
use crate::stop::{Failure, Result, Stage, Stop, internal};
use crate::verdict::{Counts, Results, TargetResult, Verdict, advice as decide_advice, decide};
use crate::worker::{Clock, Subject, Worker, diff_failure, left, out_of_time};

type Blobs = BTreeMap<String, Vec<u8>>;

pub struct Inputs {
    pub repo: Repo,
    pub base: String,
    pub head: String,
    pub commits: u64,
    pub config: Arc<Config>,
    pub cache: PathBuf,
    pub interrupt: Interrupt,
    pub dismissals: Dismissals,
    pub jobs: usize,
    /// `None` stops after the baseline.
    pub plan: Option<(Kind, PathBuf)>,
    pub phase: Phase,
}

/// Which part of a check this run does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Both,
    /// Only get the mutants. No command of a target runs, except `normalize`.
    Plan,
    /// Only test saved mutants. The generator is never called.
    Replay,
}

impl Phase {
    pub fn flag(self) -> Option<&'static str> {
        match self {
            Self::Both => None,
            Self::Plan => Some("--plan-only"),
            Self::Replay => Some("--replay-only"),
        }
    }
}

pub struct Run {
    inputs: Arc<Inputs>,
    started: Instant,
    ignored: Vec<Ignored>,
    /// Changed production files without a line that can carry a mutant.
    unproved: BTreeMap<String, (String, String)>,
    /// Shared with the thread that builds the extra clones while the generator works.
    subjects: Arc<Vec<Subject>>,
    /// Changed files without a line to mutate, in targets without a subject. The change can still break those targets.
    beside: Vec<Subject>,
    /// Deleted files in targets with `normalize`, checked once the workspace is set up.
    deleted_to_check: Vec<Subject>,
    mutants: Vec<MutantResult>,
    /// IDs and normalized results already tested, so one bug is not counted twice.
    seen: BTreeSet<String>,
    plan: Plan,
    /// Files with survivors that are gone. Their code can live on in another one.
    gone: BTreeSet<String>,
    plan_info: PlanInfo,
    /// Test files `advise` may show, per target. Read once, from the clean clone.
    test_files: BTreeMap<usize, Vec<TestFile>>,
    tests_shown: Option<TestsShown>,
    timing: Timing,
    /// The clean tests still passed after the last kill, so every kill counts.
    kills_confirmed: bool,
    /// Post-run clean confirmation ran and failed.
    confirm_failed: bool,
    /// With `Phase::Plan`, the usable mutants of each target.
    usable: BTreeMap<usize, usize>,
    /// With `Phase::Plan`, the earlier survivors that the replay will test.
    kept_open: Vec<MutantResult>,
}

/// What the calls to the generator wait for, and what ends them.
struct Terms<'a> {
    deadline: Instant,
    clean: &'a Gate,
    interrupt: &'a Interrupt,
}

/// A generator request that is ready to be sent.
struct Request {
    target: usize,
    batch: Vec<Segment>,
    /// It also asks for the survivors of the files that are gone.
    asks_for_gone: bool,
}

/// Reused mutants that can be tested while the generator works on the edited files.
struct Prepared {
    seen: BTreeSet<String>,
    slots: Vec<(String, Option<MutantResult>)>,
    tasks: Vec<Task>,
}

/// What `classify` already knows about a file's code before a clone exists.
struct CodeCheck {
    same_code: bool,
    touched: Lines,
    hidden: Lines,
    head_key: String,
    normalized: bool,
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl Run {
    pub fn new(inputs: Inputs) -> Self {
        Self {
            inputs: Arc::new(inputs),
            started: Instant::now(),
            ignored: Vec::new(),
            unproved: BTreeMap::new(),
            subjects: Arc::default(),
            beside: Vec::new(),
            deleted_to_check: Vec::new(),
            mutants: Vec::new(),
            seen: BTreeSet::new(),
            plan: Plan::default(),
            gone: BTreeSet::new(),
            plan_info: PlanInfo::default(),
            test_files: BTreeMap::new(),
            tests_shown: None,
            timing: Timing::default(),
            kills_confirmed: false,
            confirm_failed: false,
            usable: BTreeMap::new(),
            kept_open: Vec::new(),
        }
    }

    /// Always ends in a report. Only bad input is an error.
    pub fn execute(mut self) -> Result<Report> {
        let failure = match self.steps() {
            Ok(()) => None,
            Err(Stop::Failed(failure)) => Some(*failure),
            Err(usage) => return Err(usage),
        };
        Ok(self.report(failure))
    }

    fn steps(&mut self) -> Result<()> {
        let inputs = Arc::clone(&self.inputs);
        // Before any work, because a wrong plan file is a wrong argument.
        self.load_plan()?;
        self.subjects = Arc::new(self.classify()?);
        if self.subjects.is_empty() && self.deleted_to_check.is_empty() {
            return Ok(());
        }
        self.need_test_patterns()?;
        let limit = Duration::from_secs(inputs.config.limits.baseline_secs);
        let deadline = Instant::now() + limit;
        let home = inputs.repo.home(&inputs.cache, limit)?;
        // Another run may have changed the plan while this one waited for its turn.
        self.load_plan()?;
        let interrupt = inputs.interrupt.group();
        let mut first = self.first_worker(&home, interrupt.clone(), deadline)?;
        self.drop_unchanged_runtime(&first)?;
        if self.subjects.is_empty() {
            return Ok(());
        }
        if self.is_advice() {
            // Before the tests run, because a test may change its own files.
            self.read_test_files(first.root())?;
        }
        self.timing.baseline = millis(self.started.elapsed());
        first.clock.baseline_left = left(deadline);
        self.run_tests(first, &home, interrupt)
    }

    fn first_worker(
        &self,
        home: &Home,
        interrupt: Interrupt,
        deadline: Instant,
    ) -> Result<Worker> {
        let inputs = &self.inputs;
        let clock = Clock {
            baseline_left: left(deadline),
            baseline_spent: Duration::ZERO,
            deadline,
        };
        let worker = Worker::new(
            Arc::clone(&inputs.config),
            interrupt,
            inputs.repo.workspace(home, &inputs.head, 0)?,
            clock,
            inputs.jobs > 1,
        )?;
        if inputs.phase != Phase::Plan {
            worker.set_up(self.subjects.iter().chain(&self.beside), deadline)?;
        }
        Ok(worker)
    }

    fn run_tests(
        &mut self,
        first: Worker,
        home: &Home,
        interrupt: Interrupt,
    ) -> Result<()> {
        let inputs = Arc::clone(&self.inputs);
        let mut crew = Crew::new(first, interrupt, self.is_advice());
        let result = match &inputs.plan {
            Some((_, path)) => self.work(&mut crew, home, path),
            None => self.prove_only(&mut crew, home),
        };
        self.timing.baseline += millis(crew.workers[0].clock.baseline_spent);
        result
    }

    fn load_plan(&mut self) -> Result<()> {
        if let Some((kind, path)) = &self.inputs.plan {
            self.plan = Plan::load(path, *kind)?;
        }
        Ok(())
    }

    /// `advise` without test files would be a check with a softer name.
    fn need_test_patterns(&self) -> Result<()> {
        let mut targets = self.used_targets().into_iter().map(|(_, target)| target);
        match targets.find(|target| self.is_advice() && target.tests.is_none()) {
            Some(target) => Err(Stop::Usage(format!(
                "advise needs `tests` in target {:?}, the test files it may show to the generator",
                target.name
            ))),
            None => Ok(()),
        }
    }

    /// Prove every changed file, in every clone.
    fn prove_only(
        &self,
        crew: &mut Crew,
        home: &Home,
    ) -> Result<()> {
        say("building and testing the clean code");
        for subject in self.subjects.iter().chain(&self.beside) {
            crew.workers[0].prove(subject)?;
        }
        if self.inputs.jobs == 1 {
            return Ok(());
        }
        let started = Instant::now();
        let jobs = self.inputs.jobs;
        let workers = hire(&self.inputs, &self.subjects, home, crew, jobs, false)?;
        crew.workers[0].clock.spend(started.elapsed());
        crew.workers.extend(workers);
        let files: Vec<usize> = (0..self.subjects.len()).collect();
        crew.prove_together(&self.subjects, &files)
    }

    fn is_advice(&self) -> bool {
        matches!(self.inputs.plan, Some((Kind::Advise, _)))
    }

    fn work(
        &mut self,
        crew: &mut Crew,
        home: &Home,
        plan_path: &Path,
    ) -> Result<()> {
        crew.workers[0].clock.deadline =
            Instant::now() + Duration::from_secs(self.inputs.config.limits.total_secs);
        let before = self.plan.clone();
        // An error here leaves the plan as it was, so there is nothing to save.
        self.follow_renames(&crew.workers[0])?;
        let result = self.mutate(crew, home, plan_path);
        // First, because it removes what does not fit the code of this run, and the old entries belong to other code.
        self.mark_open();
        if self.plan.files.values().any(|file| file.key.is_empty()) {
            // Files with an answer keep it, because it is paid for. For the others the old mutants are better than none,
            // together with the survivors that came from other files.
            let new = std::mem::replace(&mut self.plan.files, before.files);
            for (path, mut file) in new {
                if !file.key.is_empty() {
                    self.plan.files.insert(path, file);
                    continue;
                }
                file.mutants.retain(|m| m.open);
                if !file.mutants.is_empty() {
                    let old = self.plan.files.entry(path.clone()).or_default();
                    drop_respaced_copies(&self.subjects, &path, old, &mut file.mutants);
                    old.add_open(file.mutants);
                }
            }
        }
        // A replay that found nothing to test leaves the plan as it was.
        if matches!(&result, Err(Stop::Failed(failure)) if failure.stage == Stage::Plan) {
            return result;
        }
        crate::report::write_json(plan_path, &self.plan)?;
        result
    }

    /// Get the mutants that a replay needs, and no test runs.
    fn plan_only(
        &mut self,
        crew: &mut Crew,
        plan_path: &Path,
    ) -> Result<()> {
        let (missing, requests) = self.open_requests(&crew.workers[0])?;
        let deadline = crew.workers[0].clock.deadline;
        let clean = Gate::default();
        clean.open(deadline);
        let terms = Terms {
            deadline,
            clean: &clean,
            interrupt: &crew.interrupt,
        };
        self.ask(&requests, &missing, &terms)?;
        // The mutants are paid for. A crash from here on must not lose them.
        crate::report::write_json(plan_path, &self.plan)?;
        self.test_mutants(crew, &self.planned(), &mut BTreeMap::new())?;
        // A replay cannot ask for more.
        self.top_up(crew)
    }

    fn mutate(
        &mut self,
        crew: &mut Crew,
        home: &Home,
        plan_path: &Path,
    ) -> Result<()> {
        if self.inputs.phase == Phase::Plan {
            return self.plan_only(crew, plan_path);
        }
        let (missing, requests) = self.open_requests(&crew.workers[0])?;
        let mut pretested = self.prove_and_ask(crew, home, plan_path, &missing, &requests)?;
        self.test_mutants(crew, &self.planned(), &mut pretested)?;
        if !self.is_advice() && self.inputs.phase == Phase::Both {
            self.top_up(crew)?;
        }
        self.need_clear_results()?;
        self.need_tests(&crew.workers[0])?;
        // A broken environment can also look like a mutant that does not build.
        let judged: BTreeSet<&str> = self
            .mutants
            .iter()
            .filter(|m| matches!(m.status, Status::Killed | Status::CheckFailed))
            .map(|m| m.file.as_str())
            .collect();
        let judged: Vec<&Subject> = self
            .subjects
            .iter()
            .filter(|s| judged.contains(s.path.as_str()))
            .collect();
        // Nothing can turn this verdict green, and the kills are tested again once the survivor is caught.
        if !self.is_advice() && self.mutants.iter().any(MutantResult::is_open_gap) {
            return Ok(());
        }
        if let Err(err) = crew.confirm(&judged) {
            self.confirm_failed = true;
            return Err(err);
        }
        self.kills_confirmed = self.mutants.iter().any(|m| m.status == Status::Killed);
        Ok(())
    }

    /// The kills of one target say nothing about another one where no test ran.
    fn need_tests(
        &self,
        worker: &Worker,
    ) -> Result<()> {
        let targets = &self.inputs.config.targets;
        let beside: BTreeSet<usize> = self.beside.iter().map(|s| s.target).collect();
        let changed = |path: &String| targets.iter().position(|t| t.covers(path).is_some());
        let untested: BTreeSet<&str> = self
            .unproved
            .keys()
            .filter_map(changed)
            .filter(|index| beside.contains(index) && !worker.has_tested(*index))
            .map(|index| targets[index].name.as_str())
            .collect();
        let is_dismissed = self.inputs.dismissals.contains_key(&self.diff_id());
        if untested.is_empty() || is_dismissed || self.is_advice() {
            return Ok(());
        }
        let untested: Vec<&str> = untested.into_iter().collect();
        let message = format!(
            "no line can be mutated and no test ran in target: {}",
            untested.join(", ")
        );
        Err(Failure::new(Stage::NothingToMutate, message).into())
    }

    /// A mutant without a clear result can hide a gap. Only a reviewer can say that it does not matter.
    fn need_clear_results(&self) -> Result<()> {
        let is_open = |m: &&MutantResult| m.dismissed.is_none();
        let mut unclear = self
            .mutants
            .iter()
            .filter(is_open)
            .filter_map(|m| Some((m.place(), m.unclear.clone()?)));
        let Some((place, mut failure)) = unclear.next() else {
            return Ok(());
        };
        failure.message = format!("{place}: {}", failure.message);
        let more = unclear.count();
        if more > 0 {
            failure.message.push_str(&format!(
                ", and {more} more mutant(s) without a clear result"
            ));
        }
        Err(failure.into())
    }

    fn planned(&self) -> Vec<SavedMutant> {
        self.subjects
            .iter()
            .filter_map(|s| self.plan.files.get(&s.path))
            .flat_map(|file| file.mutants.iter().cloned())
            .collect()
    }

    /// The generator only waits for the network, so the clean code is built and tested in the meantime, and any
    /// already-saved mutants run while the calls are in flight. When one side fails, the other one stops.
    fn prove_and_ask(
        &mut self,
        crew: &mut Crew,
        home: &Home,
        plan_path: &Path,
        missing: &[usize],
        requests: &[Request],
    ) -> Result<BTreeMap<String, MutantResult>> {
        let most =
            self.planned().len() + requests.len() * self.inputs.config.limits.mutants_per_call;
        let jobs = self.inputs.jobs.min(most);
        let deadline = crew.workers[0].clock.deadline;
        // Without a request there is no waiting time to use.
        let warm_up = !requests.is_empty();
        let prepared = warm_up
            .then(|| self.prepare_cached(&crew.workers[0]))
            .flatten();
        let cached_tasks = prepared.as_ref().map_or(&[][..], |p| p.tasks.as_slice());
        let mut cached_tested = Vec::new();
        let mut ask_done = false;
        let (inputs, subjects) = (Arc::clone(&self.inputs), Arc::clone(&self.subjects));
        let interrupt = crew.interrupt.clone();
        let clean = Gate::default();
        let beside = std::mem::take(&mut self.beside);
        let prove = || {
            prove_one_of_each_target(&subjects, &beside, &mut crew.workers[0])?;
            clean.open(crew.workers[0].clock.deadline);
            let started = Instant::now();
            let workers = hire(&inputs, &subjects, home, crew, jobs, warm_up)?;
            // Building is part of the baseline. It takes nothing from the time for the mutants.
            crew.workers[0].clock.spend(started.elapsed());
            crew.workers.extend(workers);
            let synced = crew.workers[0].clock;
            for worker in &mut crew.workers[1..] {
                worker.clock = synced;
            }
            if !cached_tasks.is_empty() {
                let (tested, outcome) = crew.test(&subjects, cached_tasks);
                cached_tested = tested;
                outcome?;
            }
            Ok(())
        };
        let result = both(&interrupt, prove, || {
            let terms = Terms {
                deadline,
                clean: &clean,
                interrupt: &interrupt,
            };
            self.ask(requests, missing, &terms)?;
            ask_done = true;
            // The mutants are paid for. A crash from here on must not lose them.
            crate::report::write_json(plan_path, &self.plan)
        });
        self.beside = beside;
        self.finish_cached(result, ask_done, prepared, cached_tested)
    }

    fn prepare_cached(
        &self,
        worker: &Worker,
    ) -> Option<Prepared> {
        let planned = self.planned();
        if planned.is_empty() {
            return None;
        }
        let mut seen = self.seen.clone();
        let mut slots = Vec::new();
        let mut tasks = Vec::new();
        for saved in &planned {
            let mutant = &saved.mutant;
            let index = self.subjects.iter().position(|s| s.path == mutant.file)?;
            let mut result = MutantResult::new(mutant);
            result.id = plan::mutant_id(mutant, &self.subjects[index].head_text);
            if !seen.insert(result.id.clone()) {
                continue;
            }
            let id = result.id.clone();
            out_of_time(worker.clock.deadline).ok()?;
            match screen(
                &self.subjects,
                worker,
                Some(index),
                mutant,
                &mut result,
                &mut seen,
            )
            .ok()?
            {
                Ok((subject, text)) => {
                    let (killer_test, killer_command) = self.remembered_killer(subject, saved);
                    slots.push((id, None));
                    tasks.push(Task {
                        open: saved.open,
                        dismissed: self.inputs.dismissals.contains_key(&result.id),
                        subject,
                        text,
                        killer_test,
                        killer_command,
                        result,
                    });
                },
                Err(why) => {
                    result.reject_reason = Some(why.to_owned());
                    slots.push((id, Some(result)));
                },
            }
        }
        (!tasks.is_empty()).then_some(Prepared { seen, slots, tasks })
    }

    fn finish_cached(
        &mut self,
        result: Result<()>,
        ask_done: bool,
        prepared: Option<Prepared>,
        cached_tested: Vec<Option<MutantResult>>,
    ) -> Result<BTreeMap<String, MutantResult>> {
        if let Err(stop) = result {
            if ask_done
                && !cached_tested.is_empty()
                && let Some(prepared) = prepared
            {
                self.keep_finished_cached(prepared, cached_tested);
            }
            return Err(stop);
        }
        Ok(prepared.map_or_else(BTreeMap::new, |p| self.commit_cached(p, cached_tested)))
    }

    fn commit_cached(
        &mut self,
        prepared: Prepared,
        tested: Vec<Option<MutantResult>>,
    ) -> BTreeMap<String, MutantResult> {
        self.seen = prepared.seen;
        let mut pretested = BTreeMap::new();
        let mut tested = tested.into_iter();
        for (id, slot) in prepared.slots {
            if let Some(done) = slot.or_else(|| tested.next().flatten()) {
                pretested.insert(id, done);
            }
        }
        pretested
    }

    fn keep_finished_cached(
        &mut self,
        prepared: Prepared,
        tested: Vec<Option<MutantResult>>,
    ) {
        let pretested = self.commit_cached(prepared, tested);
        for mut result in pretested.into_values() {
            if result.status.is_open() {
                result.dismissed = self.inputs.dismissals.get(&result.id).cloned();
            }
            self.mutants.push(result);
        }
    }

    /// Every changed file must be ignored by a rule or belong to a target.
    fn classify(&mut self) -> Result<Vec<Subject>> {
        let changes = self
            .inputs
            .repo
            .changes(&self.inputs.base, &self.inputs.head)?;
        let mut uncovered = Vec::new();
        let mut covered = Vec::new();
        let config = &self.inputs.config;
        for change in changes {
            if let Some(rule) = config.ignore.iter().find(|p| p.matches(&change.path)) {
                self.ignored.push(Ignored {
                    rule: rule.as_str().to_owned(),
                    path: change.path,
                });
                continue;
            }
            let covering = config
                .targets
                .iter()
                .enumerate()
                .find_map(|(i, t)| Some((i, t.covers(&change.path)?.to_owned())));
            match covering {
                None => uncovered.push(change.path),
                Some((target, local)) => covered.push((change, target, local)),
            }
        }
        if !uncovered.is_empty() {
            let message = format!("no target or ignore rule covers: {}", uncovered.join(", "));
            return Err(Failure::new(Stage::Uncovered, message).into());
        }
        let blobs = self.read_blobs(&covered)?;
        let mut subjects = Vec::new();
        for (change, target, local) in covered {
            subjects.extend(self.subject_or_beside(&change, target, local, &blobs)?);
        }
        self.forget_removed_targets()?;
        Ok(subjects)
    }

    fn read_blobs(
        &self,
        covered: &[(Change, usize, String)],
    ) -> Result<Blobs> {
        let targets = &self.inputs.config.targets;
        let mut ids = BTreeSet::new();
        for (change, target, _) in covered {
            let target = &targets[*target];
            if change.deleted() {
                if change.old_mode.starts_with("100")
                    && (target.is_rust() || target.normalize.is_some())
                {
                    ids.insert(change.old_blob.as_str());
                }
            } else if change.is_file() {
                ids.insert(change.new_blob.as_str());
                if !change.added() {
                    ids.insert(change.old_blob.as_str());
                }
            }
        }
        let ids: Vec<&str> = ids.into_iter().collect();
        self.inputs.repo.blobs(&ids)
    }

    /// A file without a line to mutate goes to `beside`, unless its change is harmless.
    fn subject_or_beside(
        &mut self,
        change: &Change,
        target: usize,
        local: String,
        blobs: &Blobs,
    ) -> Result<Option<Subject>> {
        if change.deleted() {
            self.deleted_subject(change, target, local, blobs)?;
            return Ok(None);
        }
        let (subject, same_code) = self.subject(change, target, local, blobs)?;
        if !same_code && !subject.touched.is_empty() {
            return Ok(Some(subject));
        }
        let rule = if same_code {
            "no runtime change"
        } else {
            "no production line left to mutate"
        };
        let harmless = same_code && !change.changes_mode();
        self.leave_out(change, rule, harmless);
        if !harmless {
            self.beside.push(subject);
        }
        Ok(None)
    }

    fn deleted_subject(
        &mut self,
        change: &Change,
        target: usize,
        local: String,
        blobs: &Blobs,
    ) -> Result<()> {
        let target_cfg = &self.inputs.config.targets[target];
        let (is_rust, has_normalize) = (target_cfg.is_rust(), target_cfg.normalize.is_some());
        let old_text = (change.old_mode.starts_with("100") && (is_rust || has_normalize))
            .then(|| blob_bytes(blobs, &change.old_blob))
            .transpose()?
            .and_then(|bytes| String::from_utf8(bytes).ok());
        let harmless = is_rust
            && old_text
                .as_deref()
                .is_some_and(|text| rust_lang::runtime_tokens(text).is_ok_and(|c| c.is_empty()));
        self.leave_out(change, "deleted file", harmless);
        if !harmless
            && !is_rust
            && has_normalize
            && let Some(base_text) = old_text
        {
            self.deleted_to_check.push(Subject {
                path: change.path.clone(),
                local,
                target,
                base_text: Some(base_text),
                ..Subject::default()
            });
        }
        // Also without code, because a `mod` line that still names the file breaks the build.
        self.beside.push(Subject::deleted(target));
        Ok(())
    }

    /// A target whose whole folder is gone has nothing that could be built or tested.
    fn forget_removed_targets(&mut self) -> Result<()> {
        if self.beside.is_empty() {
            return Ok(());
        }
        let files = self.inputs.repo.files(&self.inputs.head)?;
        let targets = &self.inputs.config.targets;
        let alive = |target: usize| files.iter().any(|f| targets[target].local(f).is_some());
        self.beside.retain(|s| alive(s.target));
        self.deleted_to_check.retain(|s| alive(s.target));
        Ok(())
    }

    fn leave_out(
        &mut self,
        change: &Change,
        rule: &str,
        harmless: bool,
    ) {
        self.ignored.push(Ignored {
            path: change.path.clone(),
            rule: rule.to_owned(),
        });
        if !harmless {
            self.unproved.insert(change.path.clone(), change.versions());
        }
    }

    fn subject(
        &self,
        change: &Change,
        target: usize,
        local: String,
        blobs: &Blobs,
    ) -> Result<(Subject, bool)> {
        let path = &change.path;
        if !change.is_file() {
            return Err(diff_failure(path, "a target file must be a regular file"));
        }
        let text = |blob: &str| -> Result<String> {
            String::from_utf8(blob_bytes(blobs, blob)?).map_err(|_| diff_failure(path, "not UTF-8"))
        };
        let head_text = text(&change.new_blob)?;
        let base_text = if change.added() {
            None
        } else {
            Some(text(&change.old_blob)?)
        };
        let code = self.analyze_code(path, target, base_text.as_deref(), &head_text)?;
        let subject = Subject {
            path: path.clone(),
            local,
            target,
            base_text,
            head_text,
            head_blob: change.new_blob.clone(),
            base_blob: change.old_blob.clone(),
            touched: code.touched,
            new_mode: change.changes_mode().then(|| change.versions()),
            hidden: code.hidden,
            head_key: code.head_key,
            normalized: code.normalized,
        };
        Ok((subject, code.same_code))
    }

    fn analyze_code(
        &self,
        path: &str,
        target: usize,
        base_text: Option<&str>,
        head_text: &str,
    ) -> Result<CodeCheck> {
        let target_cfg = &self.inputs.config.targets[target];
        let base = base_text.unwrap_or("");
        if !target_cfg.is_rust() {
            let empty = Lines::new();
            let touched = compute_touched(target_cfg, (base, &empty), (head_text, &empty), None);
            return Ok(CodeCheck {
                same_code: false,
                touched,
                hidden: empty,
                head_key: String::new(),
                normalized: false,
            });
        }
        let hidden = rust_lang::test_lines(head_text).map_err(|why| diff_failure(path, why))?;
        // A base that does not parse hides nothing, which can only ask for more.
        let base_hidden = if base.is_empty() {
            Lines::new()
        } else {
            rust_lang::test_lines(base).unwrap_or_default()
        };
        let head_tokens = rust_lang::runtime_tokens_without(head_text, &hidden);
        let base_tokens = if base.is_empty() {
            Ok(String::new())
        } else {
            rust_lang::runtime_tokens_without(base, &base_hidden)
        };
        if head_tokens.is_ok() && head_tokens == base_tokens {
            return Ok(CodeCheck {
                same_code: true,
                touched: Lines::new(),
                hidden,
                head_key: String::new(),
                normalized: false,
            });
        }
        let in_text = rust_lang::text_lines(base)
            .ok()
            .zip(rust_lang::text_lines(head_text).ok());
        let touched = compute_touched(
            target_cfg,
            (base, &base_hidden),
            (head_text, &hidden),
            in_text.as_ref(),
        );
        let (head_key, normalized) = match head_tokens {
            Ok(key) if target_cfg.normalize.is_none() => (key, true),
            _ => (String::new(), false),
        };
        Ok(CodeCheck {
            same_code: false,
            touched,
            hidden,
            head_key,
            normalized,
        })
    }

    fn used_targets(&self) -> Vec<(usize, &Target)> {
        let used: BTreeSet<usize> = self.subjects.iter().map(|s| s.target).collect();
        used.into_iter()
            .map(|index| (index, &self.inputs.config.targets[index]))
            .collect()
    }

    fn drop_unchanged_runtime(
        &mut self,
        worker: &Worker,
    ) -> Result<()> {
        self.drop_deleted_without_runtime(worker)?;
        let subjects = Arc::into_inner(std::mem::take(&mut self.subjects)).unwrap_or_default();
        let mut kept = Vec::new();
        for mut subject in subjects {
            if subject.normalized {
                kept.push(subject);
                continue;
            }
            let head = worker
                .normalize(&subject, &subject.head_text)?
                .map_err(|why| {
                    Failure::new(
                        Stage::Baseline,
                        format!("cannot normalize {}: {why}", subject.path),
                    )
                })?;
            let base = match &subject.base_text {
                Some(text) => worker.normalize(&subject, text)?.ok(),
                None => worker.normalize(&subject, "")?.ok(),
            };
            if worker.knows_syntax(&subject) && base.as_ref() == Some(&head) {
                self.ignored.push(Ignored {
                    path: subject.path.clone(),
                    rule: "no runtime change".to_owned(),
                });
                if let Some(versions) = subject.new_mode.clone() {
                    self.unproved.insert(subject.path.clone(), versions);
                    self.beside.push(subject);
                }
            } else {
                subject.head_key = head;
                subject.normalized = true;
                kept.push(subject);
            }
        }
        let used: BTreeSet<usize> = kept.iter().map(|s| s.target).collect();
        self.beside.retain(|s| !used.contains(&s.target));
        self.subjects = Arc::new(kept);
        Ok(())
    }

    fn drop_deleted_without_runtime(
        &mut self,
        worker: &Worker,
    ) -> Result<()> {
        for deleted in std::mem::take(&mut self.deleted_to_check) {
            if is_empty_runtime(worker, &deleted)? {
                self.mark_harmless_delete(&deleted.path);
            }
        }
        Ok(())
    }

    fn mark_harmless_delete(
        &mut self,
        path: &str,
    ) {
        self.unproved.remove(path);
        if let Some(ignored) = self.ignored.iter_mut().find(|i| i.path == path) {
            "no runtime change".clone_into(&mut ignored.rule);
        }
    }

    /// The test files at head, and the test code inside the changed files, per target.
    fn read_test_files(
        &mut self,
        root: &Path,
    ) -> Result<()> {
        let used: Vec<usize> = self.used_targets().into_iter().map(|(i, _)| i).collect();
        let config = &self.inputs.config;
        for subject in self.subjects.iter().filter(|s| !s.hidden.is_empty()) {
            let source = lines::split(&subject.head_text);
            let text = subject.hidden.iter().map(|line| source[line - 1]).collect();
            self.test_files
                .entry(subject.target)
                .or_default()
                .push(TestFile {
                    path: subject.path.clone(),
                    text,
                });
        }
        let changed: BTreeSet<&str> = self.subjects.iter().map(|s| s.path.as_str()).collect();
        for path in self.inputs.repo.files(&self.inputs.head)? {
            if changed.contains(path.as_str()) {
                continue;
            }
            let matching: Vec<usize> = used
                .iter()
                .copied()
                .filter(|&index| config.targets[index].may_show(&path))
                .collect();
            if matching.is_empty() {
                continue;
            }
            let bytes = std::fs::read(root.join(&path)).map_err(|e| diff_failure(&path, e))?;
            // A fixture can match the pattern too, and nobody can read tests in a binary file.
            if let Ok(text) = String::from_utf8(bytes) {
                for index in matching {
                    self.test_files.entry(index).or_default().push(TestFile {
                        path: path.clone(),
                        text: text.clone(),
                    });
                }
            }
        }
        Ok(())
    }

    fn plan_key(
        &self,
        subject: &Subject,
    ) -> String {
        let config = &self.inputs.config;
        let target = &config.targets[subject.target];
        let mut settings = format!(
            "{} {:?} {:?} {}",
            plan::PROMPT_VERSION,
            config.generator.command,
            target.prompt_hints,
            config.limits.mutants_per_call
        );
        if self.is_advice() {
            settings.push_str(" advise");
        }
        // Without the test code, so that a new test for a survivor keeps the other mutants. An empty line often comes
        // with a new test module. It can also be part of a string, and then only a parser sees the difference.
        let has_parser = target.normalize.is_some() || target.language.is_some();
        let mut code = String::new();
        for (line, text) in (1..).zip(lines::split(&subject.head_text)) {
            if !(subject.hidden.contains(&line) || has_parser && text.trim().is_empty()) {
                code.push(if subject.touched.contains(&line) {
                    '+'
                } else {
                    ' '
                });
                code.push_str(text);
            }
        }
        let runtime = if has_parser { &subject.head_key } else { "" };
        sha256(&[code.as_bytes(), runtime.as_bytes(), settings.as_bytes()])
    }

    /// Reuse what still fits. Returns the files that need new mutants, and the requests for them.
    fn open_requests(
        &mut self,
        worker: &Worker,
    ) -> Result<(Vec<usize>, Vec<Request>)> {
        let mut missing = Vec::new();
        let subjects = Arc::clone(&self.subjects);
        for (index, subject) in subjects.iter().enumerate() {
            let key = self.plan_key(subject);
            let applied =
                |m: &SavedMutant| plan::apply(&m.mutant, &subject.head_text, &subject.hidden).ok();
            let fits = |m: &SavedMutant| applied(m).is_some();
            let saved = self.plan.files.get(&subject.path);
            if saved.is_some_and(|s| s.key == key && s.mutants.iter().all(fits)) {
                continue;
            }
            let saved = self.plan.files.remove(&subject.path);
            let mut file = SavedFile::default();
            for mut saved in saved.into_iter().flat_map(|file| file.mutants) {
                let head = &subject.head_text;
                let can_test =
                    |(text, _): (String, _)| lines::edit_stays_on(&subject.touched, head, &text);
                if !saved.open {
                    continue;
                }
                if let Some(mutant) = respaced(worker, subject, &saved.mutant, false) {
                    saved.mutant = mutant;
                }
                // The code can have moved to another file. When the same text still stands here, nobody knows which of the
                // two is meant, so both keep the survivor.
                let moved = !applied(&saved).is_some_and(can_test)
                    && self.move_survivor(worker, &saved, true);
                if fits(&saved) {
                    file.mutants.push(saved);
                } else if !moved {
                    self.plan_info.outdated_survivors.push(saved.mutant);
                }
            }
            self.plan.files.insert(subject.path.clone(), file);
            missing.push(index);
        }
        // A file that is not part of this change can come back, and its survivors with it.
        let paths: BTreeSet<&String> = self.subjects.iter().map(|s| &s.path).collect();
        self.plan
            .files
            .retain(|path, file| paths.contains(path) || file.mutants.iter().any(|m| m.open));
        self.plan_info.plan_reused = missing.len() < self.subjects.len();
        self.may_ask(&missing)?;

        let mut requests = Vec::new();
        for (target, _) in self.used_targets() {
            let wanted = missing
                .iter()
                .copied()
                .filter(|&i| self.subjects[i].target == target);
            requests.extend(self.requests_for(wanted)?.into_iter().map(|batch| Request {
                target,
                batch,
                asks_for_gone: false,
            }));
        }
        self.choose_who_asks_for_gone(&mut requests);
        let limit = self.inputs.config.limits.max_generator_calls;
        if requests.len() > limit {
            let message = format!(
                "the diff needs {} generator calls and the limit is {limit}, split the change",
                requests.len()
            );
            return Err(Failure::new(Stage::TooLarge, message).into());
        }
        Ok((missing, requests))
    }

    fn may_ask(
        &self,
        missing: &[usize],
    ) -> Result<()> {
        if self.inputs.phase != Phase::Replay || missing.is_empty() {
            return Ok(());
        }
        let files: Vec<&str> = missing
            .iter()
            .map(|&index| self.subjects[index].path.as_str())
            .collect();
        let message = format!(
            "the plan has no mutants for this code and --replay-only writes none: {}",
            files.join(", ")
        );
        Err(Failure::new(Stage::Plan, message).into())
    }

    /// The code of a file that is gone most likely lives on in a new one. When no request has a new file, any can have it.
    fn choose_who_asks_for_gone(
        &self,
        requests: &mut [Request],
    ) {
        if self.gone.is_empty() {
            return;
        }
        let added = |part: &Segment| {
            let subject = self.subjects.iter().find(|s| s.path == part.file);
            subject.is_some_and(|s| s.base_text.is_none())
        };
        let any_added = requests.iter().any(|r| r.batch.iter().any(added));
        for request in requests {
            request.asks_for_gone = !any_added || request.batch.iter().any(added);
        }
    }

    /// The survivors of a renamed file move with its code. When it fits several new files, each of them gets a copy.
    fn follow_renames(
        &mut self,
        worker: &Worker,
    ) -> Result<()> {
        if self.plan.files.is_empty() {
            return Ok(());
        }
        let at_head = self.inputs.repo.files(&self.inputs.head)?;
        let at_head: BTreeSet<String> = at_head.into_iter().collect();
        let old = std::mem::take(&mut self.plan.files);
        let (kept, gone): (BTreeMap<_, _>, BTreeMap<_, _>) = old
            .into_iter()
            .partition(|(path, _)| at_head.contains(path));
        self.plan.files = kept;
        for (path, file) in gone {
            let mut waiting = file.mutants;
            // A file that was renamed before this change can hold it outside the changed lines.
            waiting.retain(|m| m.open && !self.move_survivor(worker, m, false));
            if !waiting.is_empty() {
                self.gone.insert(path.clone());
                let file = SavedFile {
                    key: file.key,
                    mutants: waiting,
                };
                self.plan.files.insert(path, file);
            }
        }
        self.follow_code_out_of_restored_files(worker);
        Ok(())
    }

    /// A file that is back to its old text is no longer part of the change, but its code can live on in one that is. When
    /// the text of a survivor still stands in the file, the same text elsewhere is other code.
    fn follow_code_out_of_restored_files(
        &mut self,
        worker: &Worker,
    ) {
        let subjects: BTreeSet<&String> = self.subjects.iter().map(|s| &s.path).collect();
        let restored: Vec<String> = self.plan.files.keys().cloned().collect();
        let restored: Vec<String> = restored
            .into_iter()
            .filter(|path| !subjects.contains(path))
            .collect();
        for path in restored {
            let Some(text) = self.inputs.repo.file_at(&self.inputs.head, &path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&text);
            let covering = self.inputs.config.targets.iter();
            let is_rust = covering
                .filter(|t| t.covers(&path).is_some())
                .any(Target::is_rust);
            let hidden = if is_rust {
                rust_lang::test_lines(&text).unwrap_or_default()
            } else {
                Lines::new()
            };
            let mut file = self.plan.files.remove(&path).unwrap_or_default();
            file.mutants.retain(|m| {
                !m.open
                    || plan::apply(&m.mutant, &text, &hidden).is_ok()
                    || !self.move_survivor(worker, m, true)
            });
            self.plan.files.insert(path, file);
        }
    }

    /// Give it to every changed file that it fits. The code can also have moved into a file that was there before.
    fn move_survivor(
        &mut self,
        worker: &Worker,
        saved: &SavedMutant,
        only_to_changed_lines: bool,
    ) -> bool {
        let exact = |subject: &Subject| {
            let head = &subject.head_text;
            let (text, _) = plan::apply(&saved.mutant, head, &subject.hidden).ok()?;
            // An edit of an unchanged line would prove nothing.
            (!only_to_changed_lines || lines::edit_stays_on(&subject.touched, head, &text)).then(
                || Mutant {
                    file: subject.path.clone(),
                    ..saved.mutant.clone()
                },
            )
        };
        let mut found: Vec<Mutant> = self.subjects.iter().filter_map(exact).collect();
        // While the exact text stands anywhere in the change, also on unchanged lines, a lookalike is other code.
        let is_gone =
            |subject: &Subject| plan::is_gone(&saved.mutant, &subject.head_text, &subject.hidden);
        if self.subjects.iter().all(is_gone) {
            let loose =
                |subject: &Subject| respaced(worker, subject, &saved.mutant, only_to_changed_lines);
            found = self.subjects.iter().filter_map(loose).collect();
        }
        let moved = !found.is_empty();
        for mutant in found {
            let mut copy = saved.clone();
            copy.mutant = mutant;
            let file = self.plan.files.entry(copy.mutant.file.clone()).or_default();
            file.add_open([copy]);
        }
        moved
    }

    fn ask(
        &mut self,
        requests: &[Request],
        missing: &[usize],
        terms: &Terms<'_>,
    ) -> Result<()> {
        let (mutants, answered, outcome) = self.generate(requests, terms)?;
        for mutant in mutants {
            self.remember(mutant);
        }
        // Without a new file the code can also have moved in an earlier commit, so its survivors wait for a wider run.
        let any_added = self.subjects.iter().any(|s| s.base_text.is_none());
        let asked = |number: &usize| requests[*number].asks_for_gone;
        if any_added && answered.iter().any(asked) {
            for path in std::mem::take(&mut self.gone) {
                let file = self.plan.files.remove(&path).unwrap_or_default();
                let asked = file.mutants.into_iter().map(|m| m.mutant);
                self.plan_info.outdated_survivors.extend(asked);
            }
        }
        // A file is done when every request with a part of it has an answer.
        let unanswered: BTreeSet<&str> = requests
            .iter()
            .enumerate()
            .filter(|(number, _)| !answered.contains(number))
            .flat_map(|(_, request)| request.batch.iter().map(|part| part.file.as_str()))
            .collect();
        for subject in missing.iter().map(|&index| &self.subjects[index]) {
            if unanswered.contains(subject.path.as_str()) {
                continue;
            }
            let key = self.plan_key(subject);
            if let Some(file) = self.plan.files.get_mut(&subject.path) {
                file.key = key;
            }
        }
        outcome
    }

    fn remember(
        &mut self,
        mutant: Mutant,
    ) {
        if let Some(file) = self.plan.files.get_mut(&mutant.file)
            && !file.mutants.iter().any(|m| m.mutant.is_same_edit(&mutant))
        {
            file.mutants.push(SavedMutant {
                mutant,
                open: false,
                killer_test: None,
                killer_command: None,
                killer_tests_hash: None,
                rejected_narrow: None,
            });
        }
    }

    fn requests_for(
        &self,
        subjects: impl Iterator<Item = usize>,
    ) -> Result<Vec<Vec<Segment>>> {
        let cap = self.inputs.config.limits.prompt_bytes;
        let mut all = Vec::new();
        for subject in subjects.map(|i| &self.subjects[i]) {
            let pieces = plan::segments(
                &subject.path,
                &subject.head_text,
                &subject.touched,
                &subject.hidden,
                cap,
            );
            all.extend(pieces.map_err(|line| {
                Failure::new(
                    Stage::TooLarge,
                    format!("{} line {line} does not fit in one request", subject.path),
                )
            })?);
        }
        Ok(plan::batches(all, cap))
    }

    /// The mutants, the numbers of the requests that got an answer, and the first failure.
    fn generate(
        &mut self,
        requests: &[Request],
        terms: &Terms<'_>,
    ) -> Result<(Vec<Mutant>, BTreeSet<usize>, Result<()>)> {
        if requests.is_empty() {
            return Ok((Vec::new(), BTreeSet::new(), Ok(())));
        }
        let started = Instant::now();
        let bodies = requests
            .iter()
            .map(|request| self.write_request(request))
            .collect::<Result<Vec<_>>>()?;
        let config = &self.inputs.config;
        say(&format!("asking for mutants, {} call(s)", bodies.len()));
        let answers = generator::call_all(
            &config.generator,
            &bodies,
            terms.deadline,
            terms.clean,
            terms.interrupt,
        );
        self.plan_info.calls += answers.calls;
        self.timing.generator += millis(started.elapsed());
        let mut mutants = Vec::new();
        let mut answered = BTreeSet::new();
        for (number, answer) in answers.responses {
            answered.insert(number);
            self.plan.generator = answer.generator;
            mutants.extend(
                answer
                    .mutants
                    .into_iter()
                    .take(config.limits.mutants_per_call),
            );
        }
        say(&format!("the generator wrote {} mutant(s)", mutants.len()));
        Ok((mutants, answered, answers.outcome))
    }

    fn write_request(
        &mut self,
        request: &Request,
    ) -> Result<Vec<u8>> {
        let limits = &self.inputs.config.limits;
        let tests = if self.is_advice() {
            let code: String = request.batch.iter().map(|s| s.text.as_str()).collect();
            let available = self
                .test_files
                .get(&request.target)
                .map_or(&[][..], Vec::as_slice);
            let (text, shown) = advice::pick(available, &code, limits.test_bytes);
            if text.is_empty() {
                let why = "no test code to show, check `tests` and limits.test_bytes in the config";
                return Err(Failure::new(Stage::NoTestFiles, why).into());
            }
            self.tests_shown.get_or_insert_default().merge(shown);
            Some(text)
        } else {
            None
        };
        let files: BTreeSet<&str> = request.batch.iter().map(|s| s.file.as_str()).collect();
        let tried: Vec<&Mutant> = files
            .iter()
            .filter_map(|path| self.plan.files.get(*path))
            .flat_map(|file| file.mutants.iter().map(|m| &m.mutant))
            .collect();
        // A file that is gone can live on in any of the new ones.
        let subject = |path: &str| self.subjects.iter().find(|s| s.path == path);
        let is_added = |path: &&str| subject(path).is_some_and(|s| s.base_text.is_none());
        let any_added = files.iter().any(is_added);
        let is_here = |file: &str| files.contains(file) || any_added && subject(file).is_none();
        let gone = self.gone.iter().filter(|_| request.asks_for_gone);
        let gone = gone.filter_map(|path| self.plan.files.get(path));
        let outdated: Vec<&Mutant> = self
            .plan_info
            .outdated_survivors
            .iter()
            .filter(|m| is_here(&m.file))
            .chain(gone.flat_map(|file| file.mutants.iter().map(|m| &m.mutant)))
            .collect();
        let body = plan::request(
            &request.batch,
            &self.inputs.config.targets[request.target].prompt_hints,
            &tried,
            &outdated,
            limits.mutants_per_call,
            tests.as_deref(),
        );
        serde_json::to_vec(&body).map_err(|e| internal("generator request", e))
    }

    /// Ask for replacements while a target has too few kills and nothing survived.
    fn top_up(
        &mut self,
        crew: &mut Crew,
    ) -> Result<()> {
        let targets: Vec<usize> = self
            .used_targets()
            .iter()
            .map(|(index, _)| *index)
            .collect();
        for target in targets {
            let mut turn = 0;
            while self.plan_info.calls < self.inputs.config.limits.max_generator_calls
                && self.is_short(target)
            {
                let own = (0..self.subjects.len()).filter(|&i| self.subjects[i].target == target);
                let mut requests = self.requests_for(own)?;
                let rounds = requests.len() * 2;
                let batch = requests.swap_remove(turn % requests.len());
                turn += 1;
                // Two full rounds without enough kills say more about the diff than about luck.
                if turn > rounds {
                    break;
                }
                let terms = Terms {
                    deadline: crew.workers[0].clock.deadline,
                    clean: &Gate::default(),
                    interrupt: &crew.interrupt,
                };
                let request = [Request {
                    target,
                    batch,
                    asks_for_gone: false,
                }];
                let (mutants, _, outcome) = self.generate(&request, &terms)?;
                outcome?;
                for mutant in &mutants {
                    self.remember(mutant.clone());
                }
                let saved: Vec<SavedMutant> = mutants
                    .into_iter()
                    .map(|mutant| SavedMutant {
                        mutant,
                        open: false,
                        killer_test: None,
                        killer_command: None,
                        killer_tests_hash: None,
                        rejected_narrow: None,
                    })
                    .collect();
                self.test_mutants(crew, &saved, &mut BTreeMap::new())?;
            }
        }
        Ok(())
    }

    fn is_short(
        &self,
        target: usize,
    ) -> bool {
        let result = self.target_result(target);
        if self.inputs.phase == Phase::Plan {
            return self.usable.get(&target).copied().unwrap_or(0) < result.needed;
        }
        result.killed < result.needed
            && !self
                .mutants
                .iter()
                .any(|m| m.dismissed.is_none() && m.status.is_open())
    }

    /// Screen all mutants, then test the ones that are left. The results keep the order of the mutants.
    fn test_mutants(
        &mut self,
        crew: &mut Crew,
        mutants: &[SavedMutant],
        pretested: &mut BTreeMap<String, MutantResult>,
    ) -> Result<()> {
        let mut results = Vec::new();
        let mut tasks = Vec::new();
        let mut screened = Ok(());
        for saved in mutants {
            let mutant = &saved.mutant;
            let mut result = MutantResult::new(mutant);
            let index = self.subjects.iter().position(|s| s.path == mutant.file);
            if let Some(index) = index {
                result.id = plan::mutant_id(mutant, &self.subjects[index].head_text);
                if let Some(done) = pretested.remove(&result.id) {
                    results.push(Some(done));
                    continue;
                }
                if !self.seen.insert(result.id.clone()) {
                    continue;
                }
            }
            let verdict = out_of_time(crew.workers[0].clock.deadline).and_then(|()| {
                screen(
                    &self.subjects,
                    &crew.workers[0],
                    index,
                    mutant,
                    &mut result,
                    &mut self.seen,
                )
            });
            match verdict {
                Err(stop) => {
                    // The mutants before this one can still show a survivor.
                    screened = Err(stop);
                    break;
                },
                Ok(Ok((subject, text))) => {
                    let (killer_test, killer_command) = self.remembered_killer(subject, saved);
                    results.push(None);
                    tasks.push(Task {
                        open: saved.open,
                        dismissed: self.inputs.dismissals.contains_key(&result.id),
                        subject,
                        text,
                        killer_test,
                        killer_command,
                        result,
                    });
                },
                Ok(Err(why)) => {
                    result.reject_reason = Some(why.to_owned());
                    results.push(Some(result));
                },
            }
        }
        if self.inputs.phase == Phase::Plan {
            self.keep_for_replay(&std::mem::take(&mut tasks));
        }
        let (tested, outcome) = if tasks.is_empty() {
            (Vec::new(), Ok(()))
        } else {
            crew.test(&self.subjects, &tasks)
        };
        let mut tested = tested.into_iter();
        for result in results {
            // A task without a result was stopped by an error.
            let Some(mut result) = result.or_else(|| tested.next().flatten()) else {
                continue;
            };
            if result.status.is_open() {
                result.dismissed = self.inputs.dismissals.get(&result.id).cloned();
            }
            self.mutants.push(result);
        }
        outcome.and(screened)
    }

    /// They stay in the plan and out of the report, because they have no result yet.
    fn keep_for_replay(
        &mut self,
        tasks: &[Task],
    ) {
        let open = tasks.iter().filter(|task| task.open);
        self.kept_open.extend(open.map(|task| task.result.clone()));
        for task in tasks.iter().filter(|task| !task.dismissed) {
            *self
                .usable
                .entry(self.subjects[task.subject].target)
                .or_default() += 1;
        }
    }

    /// Only a kill settles a survivor. A dismissal ends when the file changes, and a rejected mutant proves nothing.
    fn mark_open(&mut self) {
        // An answer that never fitted the code says nothing about it when the run is repeated.
        for subject in self.subjects.iter() {
            if let Some(file) = self.plan.files.get_mut(&subject.path) {
                let fits = |m: &Mutant| plan::apply(m, &subject.head_text, &subject.hidden).is_ok();
                file.mutants.retain(|m| fits(&m.mutant));
            }
        }
        let results: BTreeMap<(&str, &str, &str), MutantOutcome<'_>> = self
            .mutants
            .iter()
            .map(|m| {
                (
                    (m.file.as_str(), m.search.as_str(), m.replace.as_str()),
                    MutantOutcome {
                        status: m.status,
                        first_failed: m.failed_tests.first().map(String::as_str),
                        killer_command: m.killer_command,
                        killed_by_narrow: m.killed_by_narrow,
                    },
                )
            })
            .collect();
        let target_hashes: BTreeMap<&str, String> = self
            .subjects
            .iter()
            .map(|s| {
                let target = &self.inputs.config.targets[s.target];
                (s.path.as_str(), target_tests_hash(target))
            })
            .collect();
        for saved in self.plan.files.values_mut().flat_map(|f| &mut f.mutants) {
            let outcome = {
                let Mutant {
                    file,
                    search,
                    replace,
                    ..
                } = &saved.mutant;
                results
                    .get(&(file.as_str(), search.as_str(), replace.as_str()))
                    .copied()
            };
            if let Some(outcome) = outcome {
                let tests_hash = target_hashes
                    .get(saved.mutant.file.as_str())
                    .map(String::as_str);
                let confirm = if self.confirm_failed {
                    Confirm::Failed
                } else if self.kills_confirmed {
                    Confirm::Passed
                } else {
                    Confirm::Skipped
                };
                update_saved_mutant(saved, outcome, tests_hash, confirm);
            }
        }
    }

    fn remembered_killer(
        &self,
        subject: usize,
        saved: &SavedMutant,
    ) -> (Option<String>, Option<usize>) {
        let target = &self.inputs.config.targets[self.subjects[subject].target];
        if saved.killer_tests_hash.as_deref() == Some(target_tests_hash(target).as_str()) {
            (saved.killer_test.clone(), saved.killer_command)
        } else {
            (None, None)
        }
    }

    fn target_result(
        &self,
        index: usize,
    ) -> TargetResult {
        let own: Vec<&Subject> = self.subjects.iter().filter(|s| s.target == index).collect();
        let kills = |path: &str| {
            self.mutants
                .iter()
                .filter(|m| m.status == Status::Killed && m.file == path)
                .count()
        };
        let changed: usize = own.iter().map(|s| s.touched.len()).sum();
        TargetResult {
            name: self.inputs.config.targets[index].name.clone(),
            killed: own.iter().map(|s| kills(&s.path)).sum(),
            needed: self.inputs.config.limits.min_killed.min(changed),
            files_without_kill: own
                .iter()
                .filter(|s| kills(&s.path) == 0)
                .map(|s| s.path.clone())
                .collect(),
        }
    }

    /// Ties a dismissal of the whole change to the exact content of all its files.
    fn diff_id(&self) -> String {
        let mut identity: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
        for subject in self.subjects.iter() {
            identity.insert(&subject.path, (&subject.base_blob, &subject.head_blob));
        }
        for (path, (old, new)) in &self.unproved {
            identity.insert(path, (old, new));
        }
        sha256(&[b"diff", format!("{identity:?}").as_bytes()])
    }

    /// What a green result must not hide.
    fn notes(
        &self,
        verdict: Verdict,
    ) -> String {
        let mut notes = String::new();
        if !self.subjects.is_empty() && !self.unproved.is_empty() {
            let files: Vec<&str> = self.unproved.keys().map(String::as_str).collect();
            notes.push_str(&format!(". Nothing was tested in: {}", files.join(", ")));
        }
        let outdated = self.plan_info.outdated_survivors.len();
        if outdated > 0 {
            notes.push_str(&format!(
                ". Earlier survivors that no longer fit the code: {outdated}"
            ));
        }
        let unsettled = self.unsettled_survivors();
        if unsettled > 0 && verdict.exit_code() == 0 {
            notes.push_str(&format!(
                ". Earlier survivors that this run did not settle: {unsettled}"
            ));
        }
        notes
    }

    /// Open in the plan and not tested here, because a green run has closed what it killed: in another file, outside the changed lines, or not buildable now.
    fn unsettled_survivors(&self) -> usize {
        let tested = self.mutants.iter().filter(|m| m.status.is_open());
        let tested: Vec<&MutantResult> = tested.chain(&self.kept_open).collect();
        let settled = |saved: &Mutant| {
            tested.iter().any(|m| {
                m.file == saved.file && m.search == saved.search && m.replace == saved.replace
            })
        };
        let saved = self.plan.files.values().flat_map(|file| &file.mutants);
        saved.filter(|m| m.open && !settled(&m.mutant)).count()
    }

    fn count(&self) -> Counts {
        let mut counts = Counts::default();
        for mutant in &self.mutants {
            *match (mutant.status, &mutant.dismissed) {
                (_, Some(_)) => &mut counts.dismissed,
                (Status::Killed, None) => &mut counts.killed,
                (Status::Survived, None) => &mut counts.survived,
                (Status::NoTests, None) => &mut counts.no_tests,
                (Status::TimedOut, None) => &mut counts.timed_out,
                (Status::CheckFailed, None) => &mut counts.check_failed,
                (Status::Unclear, None) => &mut counts.unclear,
                (Status::Rejected, None) => &mut counts.rejected,
            } += 1;
        }
        counts
    }

    fn nothing_to_mutate(
        &self,
        dismissed: bool,
    ) -> (Verdict, String, Option<Failure>) {
        let files: Vec<&str> = self.unproved.keys().map(String::as_str).collect();
        let reason = format!(
            "nothing was tested, no line can be mutated in: {}",
            files.join(", ")
        );
        if dismissed || !matches!(self.inputs.plan, Some((Kind::Check, _))) {
            return (Verdict::NotApplicable, reason, None);
        }
        let failure = Failure::new(Stage::NothingToMutate, reason.clone());
        (Verdict::Blocked, reason, Some(failure))
    }

    fn report(
        mut self,
        failure: Option<Failure>,
    ) -> Report {
        let counts = self.count();
        let targets: Vec<TargetResult> = self
            .used_targets()
            .iter()
            .map(|(index, _)| self.target_result(*index))
            .collect();
        let diff_id = self.diff_id();
        let diff_dismissed = self.inputs.dismissals.get(&diff_id).cloned();
        let (verdict, reason, failure) = match failure {
            None if self.subjects.is_empty() && !self.unproved.is_empty() => {
                self.nothing_to_mutate(diff_dismissed.is_some())
            },
            None if self.subjects.is_empty() => {
                let reason = "no production code changed what runs".to_owned();
                (Verdict::NotApplicable, reason, None)
            },
            None if self.inputs.plan.is_none() => (
                Verdict::Ready,
                "the clean code builds and passes its tests".to_owned(),
                None,
            ),
            None if self.inputs.phase == Phase::Plan => {
                let usable: usize = self.usable.values().sum();
                let reason = format!("{usable} mutant(s) saved in the plan, none tested");
                (Verdict::Planned, reason, None)
            },
            failure if self.is_advice() => decide_advice(&counts, failure),
            failure => decide(Results {
                counts: &counts,
                targets: &targets,
                failure,
                diff_dismissed: diff_dismissed.is_some(),
            }),
        };
        let reason = reason + &self.notes(verdict);
        self.timing.total = millis(self.started.elapsed());
        self.plan_info.generator.clone_from(&self.plan.generator);
        Report {
            schema: 1,
            tool: concat!("saboteur ", env!("CARGO_PKG_VERSION")),
            changed_lines: self.subjects.iter().map(|s| s.touched.len()).sum(),
            base: self.inputs.base.clone(),
            head: self.inputs.head.clone(),
            commits: self.inputs.commits,
            config: crate::report::ConfigInfo::default(),
            plan: self.plan_info,
            jobs: self.inputs.jobs,
            tests: self.tests_shown,
            verdict,
            reason,
            next: None,
            failure,
            diff_id,
            diff_dismissed,
            ignored: self.ignored,
            targets,
            counts,
            kills_confirmed: self.kills_confirmed,
            mutants: self.mutants,
            timing_ms: self.timing,
        }
    }
}

#[derive(Clone, Copy)]
struct MutantOutcome<'a> {
    status: Status,
    first_failed: Option<&'a str>,
    killer_command: Option<usize>,
    killed_by_narrow: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    Skipped,
    Passed,
    Failed,
}

fn target_tests_hash(target: &Target) -> String {
    let bytes = serde_json::to_vec(&target.test).unwrap_or_default();
    sha256(&[b"tests", &bytes])
}

fn update_killed(
    saved: &mut SavedMutant,
    outcome: MutantOutcome<'_>,
    tests_hash: Option<&str>,
    confirm: Confirm,
) {
    if outcome.killed_by_narrow && confirm == Confirm::Failed {
        // The clean code failed it too, so skip this name for narrow_test next time.
        saved.rejected_narrow = saved
            .killer_test
            .take()
            .or_else(|| outcome.first_failed.map(str::to_owned));
    } else if outcome.killed_by_narrow {
        if let Some(name) = outcome.first_failed {
            saved.killer_test = Some(name.to_owned());
        }
    } else if outcome.first_failed.is_some()
        && outcome.first_failed == saved.rejected_narrow.as_deref()
    {
        saved.killer_test = None;
    } else {
        saved.killer_test = outcome.first_failed.map(str::to_owned);
        saved.rejected_narrow = None;
    }
    saved.killer_command = outcome.killer_command;
    saved.killer_tests_hash = tests_hash.map(str::to_owned);
    if confirm == Confirm::Passed {
        saved.open = false;
    }
}

fn update_saved_mutant(
    saved: &mut SavedMutant,
    outcome: MutantOutcome<'_>,
    tests_hash: Option<&str>,
    confirm: Confirm,
) {
    match outcome.status {
        Status::Killed => update_killed(saved, outcome, tests_hash, confirm),
        Status::CheckFailed => saved.clear_killer(),
        status if status.is_open() => {
            saved.clear_killer();
            saved.open = true;
        },
        _ => {},
    }
}

/// The old spelling of a survivor is still in the plan, and the next run adapts it again.
fn drop_respaced_copies(
    subjects: &[Subject],
    path: &str,
    old: &SavedFile,
    copies: &mut Vec<SavedMutant>,
) {
    let Some(subject) = subjects.iter().find(|s| s.path == path) else {
        return;
    };
    let adapted: Vec<Mutant> = old
        .mutants
        .iter()
        .filter(|m| m.open)
        .filter_map(|m| spacing::respace(&m.mutant, &subject.head_text, &subject.hidden))
        .collect();
    copies.retain(|copy| !adapted.iter().any(|m| m.is_same_edit(&copy.mutant)));
}

/// A survivor whose code only changed its spacing. Without a usable edit it stays outdated, and the generator is asked
/// to write it again.
fn respaced(
    worker: &Worker,
    subject: &Subject,
    mutant: &Mutant,
    only_on_changed_lines: bool,
) -> Option<Mutant> {
    let head = &subject.head_text;
    let mut mutant = spacing::respace(mutant, head, &subject.hidden)?;
    let (text, _) = plan::apply(&mutant, head, &subject.hidden).ok()?;
    if only_on_changed_lines && !lines::edit_stays_on(&subject.touched, head, &text) {
        return None;
    }
    mutant.file.clone_from(&subject.path);
    match worker.normalize(subject, &text) {
        Ok(key) => key
            .is_ok_and(|key| key != subject.head_key)
            .then_some(mutant),
        // The machine failed, and that says nothing about the survivor. `screen` reports the failure.
        Err(_) => Some(mutant),
    }
}

/// The subject and its mutated text, or the reason this mutant would prove nothing.
fn screen(
    subjects: &[Subject],
    worker: &Worker,
    index: Option<usize>,
    mutant: &Mutant,
    result: &mut MutantResult,
    seen: &mut BTreeSet<String>,
) -> Result<std::result::Result<(usize, String), &'static str>> {
    let Some(index) = index else {
        return Ok(Err("unknown_file"));
    };
    let subject = &subjects[index];
    let (text, line) = match plan::apply(mutant, &subject.head_text, &subject.hidden) {
        Ok(applied) => applied,
        Err(why) => return Ok(Err(why)),
    };
    result.line = Some(line);
    if !lines::edit_stays_on(&subject.touched, &subject.head_text, &text) {
        return Ok(Err("outside_changed_lines"));
    }
    Ok(match worker.normalize(subject, &text)? {
        Err(_) => Err("does_not_parse"),
        Ok(key) if key == subject.head_key => Err("no_runtime_change"),
        Ok(key) if !seen.insert(format!("{} {key}", subject.path)) => Err("duplicate"),
        Ok(_) => Ok((index, text)),
    })
}

fn blob_bytes(
    blobs: &Blobs,
    id: &str,
) -> Result<Vec<u8>> {
    blobs
        .get(id)
        .cloned()
        .ok_or_else(|| Failure::new(Stage::Diff, "cannot read git blobs").into())
}

fn compute_touched(
    target: &Target,
    base: (&str, &Lines),
    head: (&str, &Lines),
    in_text: Option<&(Lines, Lines)>,
) -> Lines {
    // Whether an empty line matters, `normalize` says only for the whole file. Beside another change nobody knows, and
    // the code around every new empty line would count as changed.
    let near_blanks = in_text.is_some() || target.normalize.is_none();
    lines::changed_lines(base, head, near_blanks, in_text)
}

fn is_empty_runtime(
    worker: &Worker,
    subject: &Subject,
) -> Result<bool> {
    let old = subject.base_text.as_deref().unwrap_or_default();
    let old_key = worker.normalize(subject, old)?;
    let empty_key = worker.normalize(subject, "")?;
    Ok(matches!((old_key, empty_key), (Ok(a), Ok(b)) if a == b))
}

/// The other files of a target follow when they get a mutant. The ones beside them never get one.
fn prove_one_of_each_target(
    subjects: &[Subject],
    beside: &[Subject],
    worker: &mut Worker,
) -> Result<()> {
    say("building and testing the clean code");
    let mut targets = BTreeSet::new();
    let first = subjects.iter().filter(|s| targets.insert(s.target));
    for subject in first {
        worker.prove_first(subject)?;
    }
    for subject in beside {
        worker.prove(subject)?;
    }
    say("the clean code passes its tests");
    Ok(())
}

/// Build the other clones, all at the same time. The first worker is already there.
fn hire(
    inputs: &Inputs,
    subjects: &[Subject],
    home: &Home,
    crew: &Crew,
    jobs: usize,
    warm_up: bool,
) -> Result<Vec<Worker>> {
    let numbers: Vec<usize> = (1..jobs).collect();
    let clock = crew.workers[0].clock;
    let first_build = crew.workers[0].build_dir();
    let deadline = Instant::now() + clock.baseline_left;
    let build = |number: &usize| {
        let workspace = inputs.repo.workspace(home, &inputs.head, *number)?;
        let mut worker = Worker::new(
            Arc::clone(&inputs.config),
            crew.interrupt.clone(),
            workspace,
            clock,
            true,
        )?;
        worker.set_up(subjects.iter(), deadline)?;
        seed_build(
            first_build,
            worker.build_dir(),
            left(deadline),
            &crew.interrupt,
        );
        worker.clock.baseline_left = left(deadline);
        if warm_up {
            // One file of each target compiles nearly everything. The clean runs that count come later, side by side.
            let mut targets = BTreeSet::new();
            for subject in subjects.iter().filter(|s| targets.insert(s.target)) {
                worker.prove(subject)?;
            }
        }
        Ok(worker)
    };
    let (workers, outcome) = spread(&numbers, jobs, &crew.interrupt, build);
    outcome.map_err(|stop| explain(stop, jobs))?;
    Ok(workers)
}

/// Seed a fresh worker's build folder from the first worker's warm build so dependencies are not compiled from scratch.
fn seed_build(
    from: &Path,
    to: &Path,
    limit: Duration,
    interrupt: &Interrupt,
) {
    if !from.exists() || to.exists() || limit.is_zero() || interrupt.is_set() {
        return;
    }
    let (from_arg, to_arg) = (from.display().to_string(), to.display().to_string());
    #[cfg(target_os = "macos")]
    let argv = ["cp".to_owned(), "-Rcp".to_owned(), from_arg, to_arg];
    #[cfg(not(target_os = "macos"))]
    let argv = [
        "cp".to_owned(),
        "-Rp".to_owned(),
        "--reflink=auto".to_owned(),
        from_arg,
        to_arg,
    ];
    let spec = Spec {
        argv: &argv,
        cwd: from,
        only_env: None,
        hide_env: &[],
        env: &[],
        stdin: None,
        limit,
    };
    let ok = exec::run(&spec, Stage::Baseline, interrupt).is_ok_and(|out| out.succeeded());
    if !ok {
        let _ = std::fs::remove_dir_all(to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeding_a_build_folder_copies_once_and_leaves_existing_folders_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("build"), dir.path().join("build-1"));
        let interrupt = Interrupt::default();
        seed_build(&from, &to, Duration::from_secs(5), &interrupt);
        assert!(!to.exists());

        std::fs::create_dir_all(from.join("deps")).unwrap();
        let src_file = from.join("deps/a.rlib");
        std::fs::write(&src_file, "compiled").unwrap();
        let old = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000);
        std::fs::File::options()
            .write(true)
            .open(&src_file)
            .unwrap()
            .set_modified(old)
            .unwrap();
        seed_build(&from, &to, Duration::from_secs(5), &interrupt);
        assert_eq!(
            std::fs::read_to_string(to.join("deps/a.rlib")).unwrap(),
            "compiled"
        );
        assert_eq!(
            std::fs::metadata(to.join("deps/a.rlib"))
                .unwrap()
                .modified()
                .unwrap(),
            old
        );

        std::fs::write(from.join("deps/a.rlib"), "changed").unwrap();
        seed_build(&from, &to, Duration::from_secs(5), &interrupt);
        assert_eq!(
            std::fs::read_to_string(to.join("deps/a.rlib")).unwrap(),
            "compiled"
        );
    }

    #[test]
    fn missing_blob_is_a_diff_error() {
        assert!(blob_bytes(&BTreeMap::new(), "missing").is_err());
        let blobs = BTreeMap::from([("a".to_owned(), b"ok".to_vec())]);
        assert_eq!(blob_bytes(&blobs, "a").ok().as_deref(), Some(&b"ok"[..]));
    }

    #[test]
    fn update_saved_mutant_preserves_and_clears_killer_fields() {
        let base_saved = || SavedMutant {
            mutant: Mutant {
                file: "f".into(),
                search: "a".into(),
                replace: "b".into(),
                rationale: String::new(),
            },
            open: true,
            killer_test: Some("t::old".into()),
            killer_command: Some(1),
            killer_tests_hash: Some("old-hash".into()),
            rejected_narrow: None,
        };

        // Exit-code narrow kill preserves existing killer_test when failed_tests is empty.
        let mut saved = base_saved();
        update_saved_mutant(
            &mut saved,
            MutantOutcome {
                status: Status::Killed,
                first_failed: None,
                killer_command: Some(0),
                killed_by_narrow: true,
            },
            Some("new-hash"),
            Confirm::Passed,
        );
        assert_eq!(saved.killer_test.as_deref(), Some("t::old"));
        assert_eq!(saved.killer_command, Some(0));
        assert_eq!(saved.killer_tests_hash.as_deref(), Some("new-hash"));
        assert!(!saved.open);

        // Skipped confirmation (e.g. another mutant survived) keeps narrow killer memory intact.
        let mut saved = base_saved();
        update_saved_mutant(
            &mut saved,
            MutantOutcome {
                status: Status::Killed,
                first_failed: Some("t::old"),
                killer_command: Some(1),
                killed_by_narrow: true,
            },
            Some("new-hash"),
            Confirm::Skipped,
        );
        assert_eq!(saved.killer_test.as_deref(), Some("t::old"));
        assert_eq!(saved.rejected_narrow, None);
        assert!(saved.open);

        // Full test kill with empty failed_tests clears stale killer_test.
        let mut saved = base_saved();
        update_saved_mutant(
            &mut saved,
            MutantOutcome {
                status: Status::Killed,
                first_failed: None,
                killer_command: Some(0),
                killed_by_narrow: false,
            },
            Some("new-hash"),
            Confirm::Passed,
        );
        assert_eq!(saved.killer_test, None);
        assert_eq!(saved.killer_command, Some(0));
        assert_eq!(saved.killer_tests_hash.as_deref(), Some("new-hash"));

        // Open survivor or CheckFailed clears killer fields.
        for status in [Status::Survived, Status::CheckFailed] {
            let mut saved = base_saved();
            update_saved_mutant(
                &mut saved,
                MutantOutcome {
                    status,
                    first_failed: None,
                    killer_command: None,
                    killed_by_narrow: false,
                },
                Some("new-hash"),
                Confirm::Passed,
            );
            assert_eq!(saved.killer_test, None);
            assert_eq!(saved.killer_command, None);
            assert_eq!(saved.killer_tests_hash, None);
            assert_eq!(saved.rejected_narrow, None);
            assert!(saved.open);
        }
    }

    #[test]
    fn update_saved_mutant_rejects_failed_narrow_name_until_renamed() {
        let mut saved = SavedMutant {
            mutant: Mutant {
                file: "f".into(),
                search: "a".into(),
                replace: "b".into(),
                rationale: String::new(),
            },
            open: true,
            killer_test: Some("t::old".into()),
            killer_command: Some(1),
            killer_tests_hash: Some("old-hash".into()),
            rejected_narrow: None,
        };

        // Failed confirmation on a narrow kill clears killer_test, records rejected_narrow, and keeps killer_command.
        update_saved_mutant(
            &mut saved,
            MutantOutcome {
                status: Status::Killed,
                first_failed: Some("t::old"),
                killer_command: Some(0),
                killed_by_narrow: true,
            },
            Some("new-hash"),
            Confirm::Failed,
        );
        assert_eq!(saved.killer_test, None);
        assert_eq!(saved.rejected_narrow.as_deref(), Some("t::old"));
        assert_eq!(saved.killer_command, Some(0));
        assert_eq!(saved.killer_tests_hash.as_deref(), Some("new-hash"));
        assert!(saved.open);

        // Next full-test kill with the same rejected name does not re-arm killer_test.
        update_saved_mutant(
            &mut saved,
            MutantOutcome {
                status: Status::Killed,
                first_failed: Some("t::old"),
                killer_command: Some(0),
                killed_by_narrow: false,
            },
            Some("new-hash"),
            Confirm::Passed,
        );
        assert_eq!(saved.killer_test, None);
        assert_eq!(saved.rejected_narrow.as_deref(), Some("t::old"));
        assert!(!saved.open);

        // A renamed test replaces the rejected name and re-enables narrow_test.
        update_saved_mutant(
            &mut saved,
            MutantOutcome {
                status: Status::Killed,
                first_failed: Some("t::renamed"),
                killer_command: Some(0),
                killed_by_narrow: false,
            },
            Some("new-hash"),
            Confirm::Passed,
        );
        assert_eq!(saved.killer_test.as_deref(), Some("t::renamed"));
        assert_eq!(saved.rejected_narrow, None);
    }
}
