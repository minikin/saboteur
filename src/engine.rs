//! One run: classify the diff, prove the clean code, get mutants, test them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::advice::{self, TestFile};
use crate::config::{Config, Language, Target};
use crate::crew::{Crew, Task, both, explain, spread};
use crate::exec::Interrupt;
use crate::generator::{self, Gate};
use crate::lines::{self, Lines};
use crate::plan::{self, Kind, Mutant, Plan, SavedFile, SavedMutant, Segment};
use crate::progress::say;
use crate::repo::{Change, Home, Repo, sha256};
use crate::report::{
    Dismissals, Ignored, MutantResult, PlanInfo, Report, Status, TestsShown, Timing,
};
use crate::rust_lang;
use crate::stop::{Failure, Result, Stage, Stop, internal};
use crate::verdict::{Counts, Results, TargetResult, Verdict, advice as decide_advice, decide};
use crate::worker::{Clock, Subject, Worker, diff_failure, left, out_of_time};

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
}

pub struct Run {
    inputs: Arc<Inputs>,
    started: Instant,
    ignored: Vec<Ignored>,
    /// Changed production files without a line that can carry a mutant.
    unproved: BTreeMap<String, (String, String)>,
    /// Shared with the thread that builds the extra clones while the generator works.
    subjects: Arc<Vec<Subject>>,
    mutants: Vec<MutantResult>,
    /// IDs and normalized results already tested, so one bug is not counted twice.
    seen: BTreeSet<String>,
    plan: Plan,
    plan_info: PlanInfo,
    /// Test files `advise` may show. Read once, from the clean clone.
    test_files: Vec<TestFile>,
    tests_shown: Option<TestsShown>,
    timing: Timing,
    /// The clean tests still passed after the last kill, so every kill counts.
    kills_confirmed: bool,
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
            mutants: Vec::new(),
            seen: BTreeSet::new(),
            plan: Plan::default(),
            plan_info: PlanInfo::default(),
            test_files: Vec::new(),
            tests_shown: None,
            timing: Timing::default(),
            kills_confirmed: false,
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
        if self.subjects.is_empty() {
            return Ok(());
        }
        let config = &inputs.config;
        self.need_test_patterns()?;
        let limit = Duration::from_secs(config.limits.baseline_secs);
        let deadline = Instant::now() + limit;
        let home = inputs.repo.home(&inputs.cache, limit)?;
        // Another run may have changed the plan while this one waited for its turn.
        self.load_plan()?;
        let interrupt = inputs.interrupt.group();
        let clock = Clock {
            baseline_left: left(deadline),
            baseline_spent: Duration::ZERO,
            deadline,
        };
        let mut first = Worker::new(
            Arc::clone(config),
            interrupt.clone(),
            inputs.repo.workspace(&home, &inputs.head, 0)?,
            clock,
            inputs.jobs > 1,
        )?;
        first.set_up(&self.subjects, deadline)?;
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
        for subject in self.subjects.iter() {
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
        self.follow_renames()?;
        let result = self.mutate(crew, home, plan_path);
        // First, because it removes what does not fit the code of this run, and the old entries belong to other code.
        self.mark_open();
        if self.plan.files.values().any(|file| file.key.is_empty()) {
            // Files with an answer keep it, because it is paid for. For the others the old mutants are better than none.
            let new = std::mem::replace(&mut self.plan.files, before.files);
            let answered = new.into_iter().filter(|(_, file)| !file.key.is_empty());
            self.plan.files.extend(answered);
        }
        crate::report::write_json(plan_path, &self.plan)?;
        result
    }

    fn mutate(
        &mut self,
        crew: &mut Crew,
        home: &Home,
        plan_path: &Path,
    ) -> Result<()> {
        let (missing, requests) = self.open_requests()?;
        self.prove_and_ask(crew, home, plan_path, &missing, &requests)?;
        self.test_mutants(crew, &self.planned())?;
        if !self.is_advice() {
            self.top_up(crew)?;
        }
        self.need_clear_results()?;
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
        crew.confirm(&judged)?;
        self.kills_confirmed = self.mutants.iter().any(|m| m.status == Status::Killed);
        Ok(())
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

    fn planned(&self) -> Vec<Mutant> {
        self.subjects
            .iter()
            .filter_map(|s| self.plan.files.get(&s.path))
            .flat_map(|file| file.mutants.iter().map(|m| m.mutant.clone()))
            .collect()
    }

    /// The generator only waits for the network, so the clean code is built and tested in the meantime. When one side
    /// fails, the other one stops.
    fn prove_and_ask(
        &mut self,
        crew: &mut Crew,
        home: &Home,
        plan_path: &Path,
        missing: &[usize],
        requests: &[Request],
    ) -> Result<()> {
        let most =
            self.planned().len() + requests.len() * self.inputs.config.limits.mutants_per_call;
        let jobs = self.inputs.jobs.min(most);
        let deadline = crew.workers[0].clock.deadline;
        // Without a request there is no waiting time to use.
        let warm_up = !requests.is_empty();
        let (inputs, subjects) = (Arc::clone(&self.inputs), Arc::clone(&self.subjects));
        let interrupt = crew.interrupt.clone();
        let clean = Gate::default();
        let prove = || {
            prove_one_of_each_target(&subjects, &mut crew.workers[0])?;
            clean.open(crew.workers[0].clock.deadline);
            let started = Instant::now();
            let workers = hire(&inputs, &subjects, home, crew, jobs, warm_up)?;
            // Building is part of the baseline. It takes nothing from the time for the mutants.
            crew.workers[0].clock.spend(started.elapsed());
            crew.workers.extend(workers);
            Ok(())
        };
        both(&interrupt, prove, || {
            let terms = Terms {
                deadline,
                clean: &clean,
                interrupt: &interrupt,
            };
            self.ask(requests, missing, &terms)?;
            // The mutants are paid for. A crash from here on must not lose them.
            crate::report::write_json(plan_path, &self.plan)
        })
    }

    /// Every changed file must be ignored by a rule or belong to a target.
    fn classify(&mut self) -> Result<Vec<Subject>> {
        let changes = self
            .inputs
            .repo
            .changes(&self.inputs.base, &self.inputs.head)?;
        let mut uncovered = Vec::new();
        let mut subjects = Vec::new();
        for change in changes {
            let config = &self.inputs.config;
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
                .find_map(|(i, t)| Some((i, t.covers(&change.path)?)));
            match covering {
                None => uncovered.push(change.path),
                Some((target, _)) if change.deleted() => {
                    let harmless = self.has_no_code(target, &change)?;
                    self.leave_out(&change, "deleted file", harmless);
                },
                Some((target, local)) => {
                    let subject = self.subject(&change, target, local.to_owned())?;
                    let same_code = self.is_same_code(&subject);
                    let harmless = same_code && !change.changes_mode();
                    if same_code {
                        self.leave_out(&change, "no runtime change", harmless);
                    } else if subject.touched.is_empty() {
                        self.leave_out(&change, "no production line left to mutate", harmless);
                    } else {
                        subjects.push(subject);
                    }
                },
            }
        }
        if uncovered.is_empty() {
            return Ok(subjects);
        }
        let message = format!("no target or ignore rule covers: {}", uncovered.join(", "));
        Err(Failure::new(Stage::Uncovered, message).into())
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

    /// Only the built-in parser can tell before the clone exists. A file with nothing but tests has no code.
    fn has_no_code(
        &self,
        target: usize,
        deleted: &Change,
    ) -> Result<bool> {
        if self.inputs.config.targets[target].language != Some(Language::Rust) {
            return Ok(false);
        }
        let Ok(text) = String::from_utf8(self.inputs.repo.blob(&deleted.old_blob)?) else {
            return Ok(false);
        };
        Ok(rust_lang::runtime_tokens(&text).is_ok_and(|code| code.is_empty()))
    }

    fn is_same_code(
        &self,
        subject: &Subject,
    ) -> bool {
        let base = subject.base_text.as_deref().unwrap_or("");
        match self.inputs.config.targets[subject.target].language {
            Some(Language::Rust) => {
                let code = rust_lang::runtime_tokens(&subject.head_text);
                code.is_ok() && code == rust_lang::runtime_tokens(base)
            },
            None => false,
        }
    }

    fn subject(
        &self,
        change: &Change,
        target: usize,
        local: String,
    ) -> Result<Subject> {
        let path = &change.path;
        if !change.is_file() {
            return Err(diff_failure(path, "a target file must be a regular file"));
        }
        let text = |blob: &str| -> Result<String> {
            String::from_utf8(self.inputs.repo.blob(blob)?)
                .map_err(|_| diff_failure(path, "not UTF-8"))
        };
        let head_text = text(&change.new_blob)?;
        let base_text = if change.added() {
            None
        } else {
            Some(text(&change.old_blob)?)
        };
        let hidden = match self.inputs.config.targets[target].language {
            Some(Language::Rust) => {
                rust_lang::test_lines(&head_text).map_err(|why| diff_failure(path, why))?
            },
            None => Lines::new(),
        };
        let base = base_text.as_deref().unwrap_or("");
        // A base that does not parse hides nothing, which can only ask for more.
        let base_hidden = match self.inputs.config.targets[target].language {
            Some(Language::Rust) => rust_lang::test_lines(base).unwrap_or_default(),
            None => Lines::new(),
        };
        let mut touched = lines::touched((base, &base_hidden), (&head_text, &hidden));
        if touched.is_empty() {
            touched = lines::near_blank_changes(base, (&head_text, &hidden));
        }
        Ok(Subject {
            path: path.clone(),
            local,
            target,
            base_text,
            head_text,
            head_blob: change.new_blob.clone(),
            base_blob: change.old_blob.clone(),
            touched,
            new_mode: change.changes_mode().then(|| change.versions()),
            hidden,
            head_key: String::new(),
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
        let subjects = Arc::into_inner(std::mem::take(&mut self.subjects)).unwrap_or_default();
        let mut kept = Vec::new();
        for mut subject in subjects {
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
                if let Some(versions) = subject.new_mode {
                    self.unproved.insert(subject.path.clone(), versions);
                }
                self.ignored.push(Ignored {
                    path: subject.path,
                    rule: "no runtime change".to_owned(),
                });
            } else {
                subject.head_key = head;
                kept.push(subject);
            }
        }
        self.subjects = Arc::new(kept);
        Ok(())
    }

    /// The test files at head, and the test code inside the changed files.
    fn read_test_files(
        &mut self,
        root: &Path,
    ) -> Result<()> {
        let config = &self.inputs.config;
        for subject in self.subjects.iter().filter(|s| !s.hidden.is_empty()) {
            let source = lines::split(&subject.head_text);
            let text = subject.hidden.iter().map(|line| source[line - 1]).collect();
            self.test_files.push(TestFile {
                path: subject.path.clone(),
                text,
            });
        }
        let changed: BTreeSet<&str> = self.subjects.iter().map(|s| s.path.as_str()).collect();
        for path in self.inputs.repo.files(&self.inputs.head)? {
            if changed.contains(path.as_str()) || !config.targets.iter().any(|t| t.may_show(&path))
            {
                continue;
            }
            let bytes = std::fs::read(root.join(&path)).map_err(|e| diff_failure(&path, e))?;
            // A fixture can match the pattern too, and nobody can read tests in a binary file.
            if let Ok(text) = String::from_utf8(bytes) {
                self.test_files.push(TestFile { path, text });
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
        // with a new test module, and it carries no mutant.
        let mut code = String::new();
        for (line, text) in (1..).zip(lines::split(&subject.head_text)) {
            if !subject.hidden.contains(&line) && !text.trim().is_empty() {
                code.push(if subject.touched.contains(&line) {
                    '+'
                } else {
                    ' '
                });
                code.push_str(text);
            }
        }
        sha256(&[code.as_bytes(), settings.as_bytes()])
    }

    /// Reuse what still fits. Returns the files that need new mutants, and the requests for them.
    fn open_requests(&mut self) -> Result<(Vec<usize>, Vec<Request>)> {
        let mut missing = Vec::new();
        for (index, subject) in self.subjects.iter().enumerate() {
            let key = self.plan_key(subject);
            let fits = |m: &SavedMutant| {
                plan::apply(&m.mutant, &subject.head_text, &subject.hidden).is_ok()
            };
            let saved = self.plan.files.get(&subject.path);
            if saved.is_some_and(|s| s.key == key && s.mutants.iter().all(fits)) {
                continue;
            }
            let saved = self.plan.files.remove(&subject.path);
            let (mutants, outdated): (Vec<_>, Vec<_>) = saved
                .into_iter()
                .flat_map(|file| file.mutants)
                .filter(|m| m.open)
                .partition(fits);
            let outdated = outdated.into_iter().map(|m| m.mutant);
            self.plan_info.outdated_survivors.extend(outdated);
            let file = SavedFile {
                key: String::new(),
                mutants,
            };
            self.plan.files.insert(subject.path.clone(), file);
            missing.push(index);
        }
        // A file that is not part of this change can come back, and its survivors with it.
        let paths: BTreeSet<&String> = self.subjects.iter().map(|s| &s.path).collect();
        self.plan
            .files
            .retain(|path, file| paths.contains(path) || file.mutants.iter().any(|m| m.open));
        self.plan_info.plan_reused = missing.len() < self.subjects.len();

        let mut requests = Vec::new();
        for (target, _) in self.used_targets() {
            let wanted = missing
                .iter()
                .copied()
                .filter(|&i| self.subjects[i].target == target);
            requests.extend(
                self.requests_for(wanted)?
                    .into_iter()
                    .map(|batch| Request { target, batch }),
            );
        }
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

    /// The survivors of a renamed file move with its code. When it fits several new files, each of them gets a copy.
    fn follow_renames(&mut self) -> Result<()> {
        if self.plan.files.is_empty() {
            return Ok(());
        }
        let any_added = self.subjects.iter().any(|s| s.base_text.is_none());
        let at_head = self.inputs.repo.files(&self.inputs.head)?;
        let at_head: BTreeSet<String> = at_head.into_iter().collect();
        let old = std::mem::take(&mut self.plan.files);
        let (kept, gone): (BTreeMap<_, _>, BTreeMap<_, _>) = old
            .into_iter()
            .partition(|(path, _)| at_head.contains(path));
        self.plan.files = kept;
        for (path, file) in gone {
            let mut waiting = Vec::new();
            for saved in file.mutants.into_iter().filter(|m| m.open) {
                if self.move_survivor(&saved) {
                    continue;
                }
                if any_added {
                    self.plan_info.outdated_survivors.push(saved.mutant);
                } else {
                    waiting.push(saved);
                }
            }
            if !waiting.is_empty() {
                let file = SavedFile {
                    key: file.key,
                    mutants: waiting,
                };
                self.plan.files.insert(path, file);
            }
        }
        Ok(())
    }

    /// Give it to every changed file that it fits. The code can also have moved into a file that was there before.
    fn move_survivor(
        &mut self,
        saved: &SavedMutant,
    ) -> bool {
        let mut moved = false;
        for subject in self.subjects.iter() {
            if plan::apply(&saved.mutant, &subject.head_text, &subject.hidden).is_err() {
                continue;
            }
            moved = true;
            let file = self.plan.files.entry(subject.path.clone()).or_default();
            let known = file
                .mutants
                .iter_mut()
                .find(|m| m.mutant.is_same_edit(&saved.mutant));
            if let Some(known) = known {
                known.open = true;
            } else {
                let mut copy = saved.clone();
                copy.mutant.file.clone_from(&subject.path);
                file.mutants.push(copy);
            }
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
            let (text, shown) = advice::pick(&self.test_files, &code, limits.test_bytes);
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
        let outdated: Vec<&Mutant> = self
            .plan_info
            .outdated_survivors
            .iter()
            .filter(|m| is_here(&m.file))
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
                let request = [Request { target, batch }];
                let (mutants, _, outcome) = self.generate(&request, &terms)?;
                outcome?;
                for mutant in &mutants {
                    self.remember(mutant.clone());
                }
                self.test_mutants(crew, &mutants)?;
            }
        }
        Ok(())
    }

    fn is_short(
        &self,
        target: usize,
    ) -> bool {
        let result = self.target_result(target);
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
        mutants: &[Mutant],
    ) -> Result<()> {
        let mut results = Vec::new();
        let mut tasks = Vec::new();
        let mut screened = Ok(());
        for mutant in mutants {
            let mut result = MutantResult::new(mutant);
            let index = self.subjects.iter().position(|s| s.path == mutant.file);
            if let Some(index) = index {
                result.id = plan::mutant_id(mutant, &self.subjects[index].head_text);
                if !self.seen.insert(result.id.clone()) {
                    continue;
                }
            }
            let verdict = out_of_time(crew.workers[0].clock.deadline)
                .and_then(|()| self.screen(&crew.workers[0], index, mutant, &mut result));
            match verdict {
                Err(stop) => {
                    // The mutants before this one can still show a survivor.
                    screened = Err(stop);
                    break;
                },
                Ok(Ok((subject, text))) => {
                    results.push(None);
                    tasks.push(Task {
                        dismissed: self.inputs.dismissals.contains_key(&result.id),
                        subject,
                        text,
                        result,
                    });
                },
                Ok(Err(why)) => {
                    result.reject_reason = Some(why.to_owned());
                    results.push(Some(result));
                },
            }
        }
        let (tested, outcome) = crew.test(&self.subjects, &tasks);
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

    /// The subject and its mutated text, or the reason this mutant would prove nothing.
    fn screen(
        &mut self,
        worker: &Worker,
        index: Option<usize>,
        mutant: &Mutant,
        result: &mut MutantResult,
    ) -> Result<std::result::Result<(usize, String), &'static str>> {
        let Some(index) = index else {
            return Ok(Err("unknown_file"));
        };
        let subject = &self.subjects[index];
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
            Ok(key) if !self.seen.insert(format!("{} {key}", subject.path)) => Err("duplicate"),
            Ok(_) => Ok((index, text)),
        })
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
        let results: BTreeMap<(&str, &str, &str), Status> = self
            .mutants
            .iter()
            .map(|m| {
                (
                    (m.file.as_str(), m.search.as_str(), m.replace.as_str()),
                    m.status,
                )
            })
            .collect();
        for saved in self.plan.files.values_mut().flat_map(|f| &mut f.mutants) {
            let Mutant {
                file,
                search,
                replace,
                ..
            } = &saved.mutant;
            match results.get(&(file.as_str(), search.as_str(), replace.as_str())) {
                Some(Status::Killed) if self.kills_confirmed => saved.open = false,
                Some(status) if status.is_open() => saved.open = true,
                _ => {},
            }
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
        let settled = |saved: &Mutant| {
            self.mutants.iter().any(|m| {
                m.status.is_open()
                    && m.file == saved.file
                    && m.search == saved.search
                    && m.replace == saved.replace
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

/// The other files of a target follow when they get a mutant.
fn prove_one_of_each_target(
    subjects: &[Subject],
    worker: &mut Worker,
) -> Result<()> {
    say("building and testing the clean code");
    let mut targets = BTreeSet::new();
    for subject in subjects.iter().filter(|s| targets.insert(s.target)) {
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
        worker.set_up(subjects, deadline)?;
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
