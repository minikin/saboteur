//! One private clone, and every command that runs in it.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

use tempfile::TempDir;

use crate::config::{Config, Language, Setup, Target};
use crate::evidence::{self, Outcome};
use crate::exec::{self, Interrupt, Output, Spec};
use crate::junit;
use crate::lines::Lines;
use crate::progress::say;
use crate::repo::{Workspace, sha256};
use crate::report::{MutantResult, Status};
use crate::rust_lang;
use crate::stop::{Failure, Result, Stage, Stop, internal};

/// A changed production file.
#[derive(Default)]
pub struct Subject {
    pub path: String,
    pub local: String,
    pub target: usize,
    pub base_text: Option<String>,
    pub head_text: String,
    pub head_blob: String,
    pub base_blob: String,
    pub touched: Lines,
    /// Set when the file started or stopped being a program: the versions before and after.
    pub new_mode: Option<(String, String)>,
    pub hidden: Lines,
    pub head_key: String,
    pub normalized: bool,
}

impl Subject {
    /// Stands for a file that is gone. A command that needs a file has no value for it, and is left out.
    pub fn deleted(target: usize) -> Self {
        Self {
            target,
            ..Self::default()
        }
    }

    fn is_deleted(&self) -> bool {
        self.path.is_empty()
    }
}

/// Clean runs and mutants have separate limits, so a slow clean run takes nothing from the mutants.
#[derive(Clone, Copy)]
pub struct Clock {
    pub baseline_left: Duration,
    pub baseline_spent: Duration,
    /// The end of the time for everything after the baseline.
    pub deadline: Instant,
}

impl Clock {
    pub fn spend(
        &mut self,
        time: Duration,
    ) {
        self.baseline_left = self.baseline_left.saturating_sub(time);
        self.baseline_spent += time;
        self.deadline += time;
    }
}

pub type Key = (usize, Vec<String>);

/// What a test command said, its output, and the command itself.
type TestRun = (Outcome, Output, Vec<String>);

pub struct Worker {
    config: Arc<Config>,
    hidden_env: Vec<String>,
    interrupt: Interrupt,
    workspace: Workspace,
    /// Its own folder for temporary files, when other workers run at the same time.
    alone: Option<TempDir>,
    pub clock: Clock,
    /// Check commands that accept the clean code.
    checked: BTreeSet<Key>,
    /// Test commands that pass on the clean code, and how long they took.
    tests: BTreeMap<Key, Duration>,
    /// Those of them that found no test.
    empty: BTreeSet<Key>,
    /// Test commands that killed or crashed on at least one mutant.
    pub killer_tests: BTreeSet<Key>,
    /// Narrow killer tests `(subject.path, killer_test)` that killed or crashed on at least one mutant.
    pub killer_narrows: BTreeSet<(String, String)>,
    /// Targets with a test that ran and passed on the clean code.
    tested: BTreeSet<usize>,
    /// Package and module of each Rust file, read once per clone.
    cargo_facts: Mutex<BTreeMap<String, rust_lang::CargoFacts>>,
    /// The file that holds a mutant now, and what belongs into it.
    mutated: Option<Mutated>,
}

struct Mutated {
    path: String,
    target: usize,
    clean_text: String,
}

pub fn left(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

pub fn out_of_time(deadline: Instant) -> Result<()> {
    if left(deadline).is_zero() {
        return Err(Failure::new(Stage::Budget, "the total time ran out").into());
    }
    Ok(())
}

pub fn diff_failure(
    path: &str,
    why: impl std::fmt::Display,
) -> Stop {
    Failure::new(Stage::Diff, format!("{path}: {why}")).into()
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl Worker {
    pub fn new(
        config: Arc<Config>,
        interrupt: Interrupt,
        workspace: Workspace,
        clock: Clock,
        has_neighbours: bool,
    ) -> Result<Self> {
        let alone = has_neighbours
            .then(tempfile::tempdir)
            .transpose()
            .map_err(|e| internal("temporary folder", e))?;
        Ok(Self {
            hidden_env: config.generator.hidden_env(),
            config,
            interrupt,
            workspace,
            alone,
            clock,
            checked: BTreeSet::new(),
            tests: BTreeMap::new(),
            empty: BTreeSet::new(),
            killer_tests: BTreeSet::new(),
            killer_narrows: BTreeSet::new(),
            tested: BTreeSet::new(),
            cargo_facts: Mutex::new(BTreeMap::new()),
            mutated: None,
        })
    }

    /// Run the setup commands, then make sure the clone holds the text we are going to mutate.
    pub fn set_up<'a>(
        &self,
        subjects: impl Iterator<Item = &'a Subject> + Clone,
        deadline: Instant,
    ) -> Result<()> {
        let used: BTreeSet<usize> = subjects.clone().map(|s| s.target).collect();
        for index in used {
            let target = &self.config.targets[index];
            let root = self.workspace.root.join(&target.root);
            for (step, setup) in target.setup.iter().enumerate() {
                let marker = self.workspace.state.join(format!("{index}-{step}"));
                self.run_setup(target, setup, &root, &marker, deadline)?;
            }
        }
        self.workspace.keep(&self.interrupt)?;
        // A smudge filter or a line-ending rule would make our copy differ from the text we mutate.
        for subject in subjects.filter(|s| !s.is_deleted()) {
            let on_disk = fs::read(self.workspace.root.join(&subject.path))
                .map_err(|e| diff_failure(&subject.path, e))?;
            if on_disk != subject.head_text.as_bytes() {
                return Err(diff_failure(
                    &subject.path,
                    "the checked-out file differs from the committed one",
                ));
            }
        }
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.workspace.root
    }

    pub fn build_dir(&self) -> &Path {
        &self.workspace.build
    }

    /// Forget the clean runs, so that `prove` repeats them under the conditions the mutants will meet.
    pub fn forget(&mut self) {
        self.checked.clear();
        self.tests.clear();
        self.empty.clear();
    }

    /// Build and test the clean code with every command a mutant in this file will need.
    pub fn prove(
        &mut self,
        subject: &Subject,
    ) -> Result<()> {
        self.prove_with(subject, false)
    }

    /// Like `prove`, but with `lazy_baseline` it stops at the first test command that runs a test. Workers side by side
    /// prove everything together, so that clashes show before the first mutant.
    pub fn prove_first(
        &mut self,
        subject: &Subject,
    ) -> Result<()> {
        let lazy = self.config.targets[subject.target].lazy_baseline && self.alone.is_none();
        self.prove_with(subject, lazy)
    }

    fn prove_with(
        &mut self,
        subject: &Subject,
        only_first: bool,
    ) -> Result<()> {
        let started = Instant::now();
        let deadline = started + self.clock.baseline_left;
        let config = Arc::clone(&self.config);
        let target = &config.targets[subject.target];
        if let Some(template) = &target.check
            && let Some(argv) = self.render(subject, template, None, None)?
            && !self.checked.contains(&(subject.target, argv.clone()))
        {
            self.clean()?;
            self.clean_check(
                subject,
                left(deadline),
                Stage::Baseline,
                "the clean code fails its check",
            )?;
            self.checked.insert((subject.target, argv));
        }
        for template in &target.test {
            let Some(argv) = self.render(subject, template, None, None)? else {
                continue;
            };
            let key = (subject.target, argv);
            let ran = self.prove_test(subject, template, &key, deadline)?;
            if only_first && ran {
                break;
            }
        }
        self.clock.spend(started.elapsed());
        Ok(())
    }

    /// Whether the command runs a test on the clean code.
    fn prove_test(
        &mut self,
        subject: &Subject,
        template: &[String],
        key: &Key,
        deadline: Instant,
    ) -> Result<bool> {
        if !self.tests.contains_key(key) {
            self.clean()?;
            let (elapsed, ran) = self.clean_test(subject, template, left(deadline))?;
            if ran {
                self.tested.insert(subject.target);
            } else {
                self.empty.insert(key.clone());
            }
            self.tests.insert(key.clone(), elapsed);
        }
        Ok(!self.empty.contains(key))
    }

    /// A command that `prove_first` left out meets the clean code before its first mutant.
    fn prove_late(
        &mut self,
        subject: &Subject,
        template: &[String],
        text: &str,
    ) -> Result<()> {
        let Some(argv) = self.render(subject, template, None, None)? else {
            return Ok(());
        };
        let key = (subject.target, argv);
        if self.tests.contains_key(&key) {
            return Ok(());
        }
        let started = Instant::now();
        self.prove_test(subject, template, &key, started + self.clock.baseline_left)?;
        self.clock.spend(started.elapsed());
        self.put(subject, text)?;
        out_of_time(self.clock.deadline)
    }

    fn put(
        &mut self,
        subject: &Subject,
        text: &str,
    ) -> Result<()> {
        self.write(&subject.path, subject.target, text)?;
        self.mutated = Some(Mutated {
            path: subject.path.clone(),
            target: subject.target,
            clean_text: subject.head_text.clone(),
        });
        Ok(())
    }

    pub fn has_tested(
        &self,
        target: usize,
    ) -> bool {
        self.tested.contains(&target)
    }

    fn must_confirm(
        &self,
        key: &Key,
        used_tests: &BTreeSet<Key>,
    ) -> bool {
        // In parallel runs, confirm every `test` command so lasting clashes between jobs surface.
        self.alone.is_some() || used_tests.contains(key)
    }

    /// How long the clean tests that need confirmation took together.
    pub fn clean_time(
        &self,
        used_tests: &BTreeSet<Key>,
    ) -> Duration {
        self.tests
            .iter()
            .filter(|(key, _)| self.must_confirm(key, used_tests))
            .map(|(_, elapsed)| *elapsed)
            .sum()
    }

    /// Wait without holding up a run that was stopped.
    pub fn pause(
        &self,
        time: Duration,
    ) {
        let end = Instant::now() + time;
        while !left(end).is_zero() && !self.interrupt.is_set() {
            sleep(left(end).min(Duration::from_millis(50)));
        }
    }

    /// Tests that fail on clean code after the last mutant would have "killed" anything.
    pub fn confirm<'a>(
        &self,
        killed: impl Iterator<Item = &'a Subject>,
        used_tests: &BTreeSet<Key>,
        used_narrows: &BTreeSet<(String, String)>,
    ) -> Result<()> {
        // It repeats part of the baseline, so it gets the baseline's time and not what the mutants left over.
        let limit = Duration::from_secs(self.config.limits.baseline_secs);
        let mut done = BTreeSet::new();
        for subject in killed {
            self.confirm_check(subject, limit, &mut done)?;
            self.confirm_tests(subject, limit, used_tests, &mut done)?;
            self.confirm_narrows(subject, limit, used_narrows, &mut done)?;
        }
        Ok(())
    }

    fn confirm_tests(
        &self,
        subject: &Subject,
        limit: Duration,
        used_tests: &BTreeSet<Key>,
        done: &mut BTreeSet<Key>,
    ) -> Result<()> {
        for template in &self.config.targets[subject.target].test {
            let Some(argv) = self.render(subject, template, None, None)? else {
                continue;
            };
            let key = (subject.target, argv);
            if self.must_confirm(&key, used_tests) && done.insert(key) {
                self.clean_test_with(subject, template, None, limit)?;
            }
        }
        Ok(())
    }

    fn confirm_narrows(
        &self,
        subject: &Subject,
        limit: Duration,
        used_narrows: &BTreeSet<(String, String)>,
        done: &mut BTreeSet<Key>,
    ) -> Result<()> {
        let Some(narrow_tpl) = &self.config.targets[subject.target].narrow_test else {
            return Ok(());
        };
        for (path, killer) in used_narrows {
            if path != &subject.path {
                continue;
            }
            let Some(argv) = self.render(subject, narrow_tpl, None, Some(killer))? else {
                continue;
            };
            let key = (subject.target, argv);
            if done.insert(key) {
                let (_, ran) = self.clean_test_with(subject, narrow_tpl, Some(killer), limit)?;
                if !ran {
                    return Err(Failure::new(
                        Stage::Baseline,
                        "the clean narrow test ran no tests",
                    )
                    .into());
                }
            }
        }
        Ok(())
    }

    fn confirm_check(
        &self,
        subject: &Subject,
        limit: Duration,
        done: &mut BTreeSet<Key>,
    ) -> Result<()> {
        let Some(template) = &self.config.targets[subject.target].check else {
            return Ok(());
        };
        if let Some(argv) = self.render(subject, template, None, None)?
            && done.insert((subject.target, argv))
        {
            let why = "the clean check fails after the run";
            self.clean_check(subject, limit, Stage::Check, why)?;
        }
        Ok(())
    }

    fn clean_check(
        &self,
        subject: &Subject,
        limit: Duration,
        stage: Stage,
        why: &str,
    ) -> Result<()> {
        match self.check(subject, limit, stage)? {
            Some((mut out, argv)) if !out.succeeded() => {
                Err(out.failure(stage, why, &argv)?.into())
            },
            _ => Ok(()),
        }
    }

    /// Put the mutated text in place and judge it. The next mutant of the same file replaces it, because each version of a
    /// file can cost a build. An error ends the run, and the next one starts with fresh files.
    pub fn test(
        &mut self,
        subject: &Subject,
        text: &str,
        killer_test: Option<&str>,
        killer_command: Option<usize>,
        twice: bool,
        result: &mut MutantResult,
    ) -> Result<()> {
        self.prove_first(subject)?;
        out_of_time(self.clock.deadline)?;
        if self
            .mutated
            .as_ref()
            .is_some_and(|m| m.path != subject.path)
        {
            self.clean()?;
        }
        self.put(subject, text)?;
        match self.judge(subject, text, killer_test, killer_command, twice, result) {
            Ok(status) => {
                result.status = status;
                Ok(())
            },
            Err(Stop::Failed(failure)) if matches!(failure.stage, Stage::Check | Stage::Test) => {
                result.status = Status::Unclear;
                result.unclear = Some(*failure);
                // The mutant or the environment can be the cause, and only clean code can tell them apart.
                self.forget();
                self.prove(subject)
            },
            Err(stop) => Err(stop),
        }
    }

    /// Put the clean text back, if a file holds a mutant.
    pub fn clean(&mut self) -> Result<()> {
        match self.mutated.take() {
            Some(file) => self.write(&file.path, file.target, &file.clean_text),
            None => Ok(()),
        }
    }

    fn write(
        &self,
        path: &str,
        target: usize,
        text: &str,
    ) -> Result<()> {
        let file = self.workspace.root.join(path);
        let is_rust = self.config.targets[target].is_rust();
        let step = if is_rust {
            Duration::from_nanos(1)
        } else {
            Duration::from_secs(1)
        };
        let changed = write_as_new(&file, text, step).map_err(|e| internal("write a mutant", e))?;
        if is_rust {
            // Cargo builds a file twice when it is newer than the first build. A test can set any time, so there is a limit.
            let ahead = changed.duration_since(SystemTime::now());
            self.pause(ahead.unwrap_or_default().min(Duration::from_secs(1)));
        }
        self.workspace.keep_file(path, &self.interrupt)
    }

    /// What keeps this worker's commands away from the files of other workers and of the user. It wins over the config.
    fn own_env(
        &self,
        target: &Target,
    ) -> Vec<(String, OsString)> {
        let mut env = self.build_folders(target);
        if let Some(temporary) = &self.alone {
            env.push(("TMPDIR".to_owned(), temporary.path().into()));
        }
        env
    }

    /// Cargo gives the test programs of every copy of a repository the same name. In a folder that the user shares, a
    /// build from an editor could replace the mutant, and its failure would look like a kill. Without such a folder and
    /// without other workers, Cargo builds where the tests of a command line tool look for the program.
    fn build_folders(
        &self,
        target: &Target,
    ) -> Vec<(String, OsString)> {
        if !target.is_rust() {
            return Vec::new();
        }
        let shared = |key: &str| {
            self.alone.is_some() || rust_lang::is_shared_in_clone(&self.workspace.root, key)
        };
        ["target-dir", "build-dir"]
            .into_iter()
            .zip(["CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"])
            .filter(|(key, _)| shared(key))
            .map(|(_, name)| (name.to_owned(), self.workspace.build.clone().into()))
            .collect()
    }

    fn run_setup(
        &self,
        target: &Target,
        setup: &Setup,
        root: &Path,
        marker: &Path,
        deadline: Instant,
    ) -> Result<()> {
        let mut parts = vec![format!("{:?} {:?}", setup.run, target.env).into_bytes()];
        if !self.hidden_env.is_empty() {
            parts.push(format!("hidden {:?}", self.hidden_env).into_bytes());
        }
        // The setup may have filled another build folder.
        for (_, folder) in self.build_folders(target) {
            parts.push(folder.into_encoded_bytes());
        }
        for input in &setup.inputs {
            let bytes = fs::read(root.join(input)).map_err(|e| {
                let message = format!("setup input {input} of target {}: {e}", target.name);
                Failure::new(Stage::Baseline, message)
            })?;
            parts.push(bytes);
        }
        let digest = sha256(&parts.iter().map(Vec::as_slice).collect::<Vec<_>>());
        if !setup.inputs.is_empty() && fs::read_to_string(marker).is_ok_and(|done| done == digest) {
            return Ok(());
        }
        say(&format!("running setup for target {}", target.name));
        let _ = fs::remove_file(marker);
        let limit = left(deadline);
        let mut out = self.command(target, &setup.run, root, None, limit, Stage::Baseline)?;
        if !out.succeeded() {
            let failure = out.failure(Stage::Baseline, "setup failed", &setup.run)?;
            return Err(failure.into());
        }
        fs::write(marker, digest).map_err(|e| internal("setup marker", e))
    }

    fn command(
        &self,
        target: &Target,
        argv: &[String],
        cwd: &Path,
        stdin: Option<&[u8]>,
        limit: Duration,
        stage: Stage,
    ) -> Result<Output> {
        let env: Vec<_> = target
            .env
            .iter()
            .map(|(k, v)| (k.clone(), OsString::from(v)))
            .chain(self.own_env(target))
            .collect();
        self.workspace.mark_dirty();
        exec::run(
            &Spec {
                argv,
                cwd,
                only_env: None,
                hide_env: &self.hidden_env,
                env: &env,
                stdin,
                limit,
            },
            stage,
            &self.interrupt,
        )
    }

    /// Without a parser, a blank line or a trailing space can still be part of a string.
    pub fn knows_syntax(
        &self,
        subject: &Subject,
    ) -> bool {
        let target = &self.config.targets[subject.target];
        target.normalize.is_some() || target.language.is_some()
    }

    /// The code reduced to what runs. `Ok(Err(_))` means the text does not parse.
    pub fn normalize(
        &self,
        subject: &Subject,
        text: &str,
    ) -> Result<std::result::Result<String, String>> {
        let target = &self.config.targets[subject.target];
        let Some(template) = &target.normalize else {
            return Ok(match target.language {
                Some(Language::Rust) => rust_lang::runtime_tokens(text),
                // A mutant should do more than move blank lines and trailing spaces.
                None => Ok(text
                    .lines()
                    .map(str::trim_end)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")),
            });
        };
        let root = self.workspace.root.join(&target.root);
        let argv = self.render(subject, template, None, None)?.ok_or_else(|| {
            Failure::new(
                Stage::Baseline,
                "normalize uses a placeholder that has no value here",
            )
        })?;
        let limit = Duration::from_secs(self.config.limits.mutant_floor_secs);
        let mut out = self.command(
            target,
            &argv,
            &root,
            Some(text.as_bytes()),
            limit,
            Stage::Baseline,
        )?;
        if out.timed_out || out.code.is_none() {
            return Err(out
                .failure(Stage::Baseline, "normalize failed", &argv)?
                .into());
        }
        if !out.succeeded() {
            return Ok(Err(out
                .failure(Stage::Baseline, "normalize failed", &argv)?
                .output_tail));
        }
        Ok(Ok(sha256(&[&out.stdout()?])))
    }

    fn cargo_facts(
        &self,
        path: &str,
    ) -> Result<rust_lang::CargoFacts> {
        let mut cache = self
            .cargo_facts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(facts) = cache.get(path) {
            return Ok(facts.clone());
        }
        let facts = rust_lang::cargo_facts(&self.workspace.root, path)
            .map_err(|why| Failure::new(Stage::Baseline, why))?;
        cache.insert(path.to_owned(), facts.clone());
        Ok(facts)
    }

    /// Fill in placeholders. `None` when one of them has no value for this file.
    fn render(
        &self,
        subject: &Subject,
        template: &[String],
        report: Option<&Path>,
        killer_test: Option<&str>,
    ) -> Result<Option<Vec<String>>> {
        let target = &self.config.targets[subject.target];
        let uses = |name: &str| template.iter().any(|arg| arg.contains(name));
        let facts = ["{package}", "{cargo_target}", "{module}"];
        let file_parts = ["{file}", "{dir}", "{stem}", "{loader}"];
        if subject.is_deleted() && file_parts.into_iter().chain(facts).any(uses) {
            return Ok(None);
        }
        let mut values: Vec<(&str, Option<String>)> = vec![
            ("{file}", Some(subject.local.clone())),
            ("{dir}", Some(file_dir(&subject.local))),
            ("{stem}", file_stem(&subject.local)),
            ("{loader}", Some(loader(&subject.path).to_owned())),
        ];
        if let Some(report) = report {
            values.push(("{report}", Some(report.display().to_string())));
        }
        if target.is_rust() && facts.into_iter().any(uses) {
            let facts = self.cargo_facts(&subject.path)?;
            values.push(("{package}", Some(facts.package)));
            values.push(("{cargo_target}", Some(facts.target_flag.to_owned())));
            values.push(("{module}", facts.module));
        }
        // Expand `{test}` last so a killer test name cannot inject other placeholders.
        values.push(("{test}", narrow_test_value(target, killer_test)));
        let mut argv = template.to_vec();
        for (name, value) in values {
            match value {
                Some(value) => argv
                    .iter_mut()
                    .for_each(|arg| *arg = arg.replace(name, &value)),
                None if uses(name) => return Ok(None),
                None => {},
            }
        }
        Ok(Some(argv))
    }

    fn run_test_with(
        &self,
        subject: &Subject,
        template: &[String],
        killer_test: Option<&str>,
        limit: Duration,
        stage: Stage,
    ) -> Result<Option<TestRun>> {
        let target = &self.config.targets[subject.target];
        let dir = tempfile::tempdir().map_err(|e| internal("temporary folder", e))?;
        let report = dir.path().join("report.json");
        let Some(argv) = self.render(subject, template, Some(&report), killer_test)? else {
            return Ok(None);
        };
        self.workspace.restore(&self.interrupt)?;
        let mut out = self.command(
            target,
            &argv,
            &self.workspace.root.join(&target.root),
            None,
            limit,
            stage,
        )?;
        let report = fs::read(&report).unwrap_or_default();
        let mut outcome = evidence::read(&target.evidence, out.code, &report);
        if let Outcome::Failed(names) = &mut outcome
            && names.is_empty()
        {
            *names = junit::failed_tests(&report);
            if names.is_empty() && target.is_rust() {
                *names = rust_lang::failed_tests(&crate::summary::plain(&out.text()?));
            }
        }
        if let Outcome::Failed(names) | Outcome::Crashed(names) = &mut outcome {
            // Runners print absolute paths, and the clone's location means nothing to the reader of a report.
            let clone = format!("{}/", self.workspace.root.display());
            for name in names {
                *name = name.replace(&clone, "");
            }
        }
        Ok(Some((outcome, out, argv)))
    }

    fn check(
        &self,
        subject: &Subject,
        limit: Duration,
        stage: Stage,
    ) -> Result<Option<(Output, Vec<String>)>> {
        let target = &self.config.targets[subject.target];
        let Some(template) = &target.check else {
            return Ok(None);
        };
        let argv = self.render(subject, template, None, None)?.ok_or_else(|| {
            Failure::new(
                Stage::Baseline,
                "check uses a placeholder that has no value here",
            )
        })?;
        self.workspace.restore(&self.interrupt)?;
        let out = self.command(
            target,
            &argv,
            &self.workspace.root.join(&target.root),
            None,
            limit,
            stage,
        )?;
        Ok(Some((out, argv)))
    }

    /// How long it took, and whether a test ran.
    fn clean_test(
        &self,
        subject: &Subject,
        template: &[String],
        limit: Duration,
    ) -> Result<(Duration, bool)> {
        self.clean_test_with(subject, template, None, limit)
    }

    fn clean_test_with(
        &self,
        subject: &Subject,
        template: &[String],
        killer_test: Option<&str>,
        limit: Duration,
    ) -> Result<(Duration, bool)> {
        let Some((outcome, mut out, argv)) =
            self.run_test_with(subject, template, killer_test, limit, Stage::Baseline)?
        else {
            return Ok((Duration::ZERO, false));
        };
        let why = match outcome {
            _ if out.timed_out => "the clean tests did not finish".to_owned(),
            Outcome::Passed => return Ok((out.elapsed, true)),
            Outcome::NoTests => return Ok((out.elapsed, false)),
            Outcome::Failed(names) | Outcome::Crashed(names) => {
                format!("the clean code fails its tests {}", names.join(", "))
            },
            Outcome::Unclear(why) => format!("the clean tests gave no clear result, {why}"),
        };
        Err(out.failure(Stage::Baseline, why.trim_end(), &argv)?.into())
    }

    fn test_limit(
        &self,
        clean: Duration,
    ) -> Duration {
        (clean * 3).max(Duration::from_secs(self.config.limits.mutant_floor_secs))
    }

    /// With `twice`, a failure counts only when the same command fails again. One can be a flaky test, and then the second
    /// run decides: a mutant that passes the tests once got past them. Two failures of different tests can be two flaky
    /// tests, or a runner that stops at the first of many failures. A third run decides, and a test must have failed twice.
    fn test_mutant_with(
        &self,
        subject: &Subject,
        template: &[String],
        killer_test: Option<&str>,
        twice: bool,
        result: &mut MutantResult,
    ) -> Result<Option<(TestRun, Key)>> {
        let Some(argv) = self.render(subject, template, None, killer_test)? else {
            return Ok(None);
        };
        let key = (subject.target, argv);
        let clean = self.tests.get(&key).copied().unwrap_or_default();
        let mut run = || {
            let limit = self.test_limit(clean).min(left(self.clock.deadline));
            let run = self.run_test_with(subject, template, killer_test, limit, Stage::Test)?;
            result.test_ms += run.as_ref().map_or(0, |(_, out, _)| millis(out.elapsed));
            Ok::<_, Stop>(run)
        };
        let mut last = run()?;
        let first = verdict_on_mutant(last.as_ref());
        if !twice || first.is_none() {
            return Ok(last.map(|run| (run, key)));
        }
        let mut names = failed_names(last.as_ref());
        for is_last in [false, true] {
            last = run()?;
            let again = verdict_on_mutant(last.as_ref());
            result.flaky |= again != first;
            let Some((outcome, ..)) = &mut last else {
                break;
            };
            if again.is_some() && again != first {
                *outcome = Outcome::Unclear("the tests failed in one run and broke in the other");
            }
            let (Outcome::Failed(now) | Outcome::Crashed(now)) = outcome else {
                break;
            };
            if again.is_none() || is_same_failure(&names, now) {
                break;
            }
            names.append(now);
            if is_last {
                result.flaky = true;
                *outcome = Outcome::Passed;
            }
        }
        Ok(last.map(|run| (run, key)))
    }

    fn judge(
        &mut self,
        subject: &Subject,
        text: &str,
        killer_test: Option<&str>,
        killer_command: Option<usize>,
        twice: bool,
        result: &mut MutantResult,
    ) -> Result<Status> {
        if self.fails_check(subject, twice, result)? {
            return Ok(Status::CheckFailed);
        }
        if let Some(status) =
            self.try_narrow_test(subject, killer_test, killer_command, twice, result)?
        {
            return Ok(status);
        }
        self.run_full_tests(subject, text, killer_command, twice, result)
    }

    fn try_narrow_test(
        &mut self,
        subject: &Subject,
        killer_test: Option<&str>,
        killer_command: Option<usize>,
        twice: bool,
        result: &mut MutantResult,
    ) -> Result<Option<Status>> {
        let config = Arc::clone(&self.config);
        let target = &config.targets[subject.target];
        let (Some(narrow_tpl), Some(killer)) = (&target.narrow_test, killer_test) else {
            return Ok(None);
        };
        let Some(((outcome, out, _argv), _key)) =
            self.test_mutant_with(subject, narrow_tpl, Some(killer), twice, result)?
        else {
            return Ok(None);
        };
        if out.timed_out {
            out_of_time(self.clock.deadline)?;
            return Ok(None);
        }
        match outcome {
            Outcome::Failed(names) => {
                self.killer_narrows
                    .insert((subject.path.clone(), killer.to_owned()));
                result.failed_tests = names;
                result.killed_by_narrow = true;
                result.killer_command = killer_command.filter(|&i| i < target.test.len());
                Ok(Some(Status::Killed))
            },
            Outcome::Crashed(names) => {
                self.killer_narrows
                    .insert((subject.path.clone(), killer.to_owned()));
                result.failed_tests = names;
                Ok(Some(Status::CheckFailed))
            },
            Outcome::Passed | Outcome::NoTests | Outcome::Unclear(_) => Ok(None),
        }
    }

    fn run_full_tests(
        &mut self,
        subject: &Subject,
        text: &str,
        killer_command: Option<usize>,
        twice: bool,
        result: &mut MutantResult,
    ) -> Result<Status> {
        let config = Arc::clone(&self.config);
        let target = &config.targets[subject.target];
        let order = test_command_order(target.test.len(), killer_command);
        let mut status = Status::NoTests;
        for cmd_idx in order {
            self.prove_late(subject, &target.test[cmd_idx], text)?;
            let Some(((outcome, mut out, argv), key)) =
                self.test_mutant_with(subject, &target.test[cmd_idx], None, twice, result)?
            else {
                continue;
            };
            if out.timed_out {
                out_of_time(self.clock.deadline)?;
                return Ok(Status::TimedOut);
            }
            match outcome {
                Outcome::Failed(names) => {
                    self.killer_tests.insert(key);
                    result.failed_tests = names;
                    result.killed_by_narrow = false;
                    result.killer_command = Some(cmd_idx);
                    return Ok(Status::Killed);
                },
                // It never got as far as a test, like code that does not compile.
                Outcome::Crashed(names) => {
                    self.killer_tests.insert(key);
                    result.failed_tests = names;
                    return Ok(Status::CheckFailed);
                },
                Outcome::Passed => status = Status::Survived,
                Outcome::NoTests => {},
                Outcome::Unclear(why) => return Err(out.failure(Stage::Test, why, &argv)?.into()),
            }
        }
        Ok(status)
    }

    fn fails_check(
        &self,
        subject: &Subject,
        twice: bool,
        result: &mut MutantResult,
    ) -> Result<bool> {
        if !self.is_rejected_by_check(subject, result)? {
            return Ok(false);
        }
        let again = !twice || self.is_rejected_by_check(subject, result)?;
        result.flaky |= !again;
        Ok(again)
    }

    fn is_rejected_by_check(
        &self,
        subject: &Subject,
        result: &mut MutantResult,
    ) -> Result<bool> {
        let checked = self.check(subject, left(self.clock.deadline), Stage::Check)?;
        let Some((mut out, argv)) = checked else {
            return Ok(false);
        };
        result.check_ms += millis(out.elapsed);
        if out.timed_out {
            let why = "the total time ran out in a check";
            return Err(out.failure(Stage::Budget, why, &argv)?.into());
        }
        if out.succeeded() {
            return Ok(false);
        }
        let text = out.text()?;
        let rejects = &self.config.targets[subject.target].check_rejects;
        if out.code.is_some() && rejects.as_ref().is_some_and(|r| r.0.is_match(&text)) {
            return Ok(true);
        }
        let why = "the check failed for a reason other than the mutant";
        Err(out.failure(Stage::Check, why, &argv)?.into())
    }
}

fn narrow_test_value(
    target: &Target,
    killer_test: Option<&str>,
) -> Option<String> {
    let killer = killer_test?;
    let value = if target.is_rust() {
        rust_lang::narrow_test_name(killer)?
    } else {
        killer
    };
    (!value.is_empty() && !value.starts_with('-')).then(|| value.to_owned())
}

fn test_command_order(
    count: usize,
    remembered: Option<usize>,
) -> Vec<usize> {
    let Some(first) = remembered.filter(|&i| i < count) else {
        return (0..count).collect();
    };
    std::iter::once(first)
        .chain((0..count).filter(|&i| i != first))
        .collect()
}

/// What a run says against the mutant: `Killed`, `CheckFailed` or nothing. Both need a second run, because either can
/// take a survivor out of sight.
fn verdict_on_mutant(run: Option<&TestRun>) -> Option<Status> {
    match run {
        Some((_, out, _)) if out.timed_out => None,
        Some((Outcome::Failed(_), ..)) => Some(Status::Killed),
        Some((Outcome::Crashed(_), ..)) => Some(Status::CheckFailed),
        _ => None,
    }
}

/// Without any name nothing tells two failures apart. A name in only one of them is a difference.
fn is_same_failure(
    before: &[String],
    now: &[String],
) -> bool {
    before.is_empty() && now.is_empty() || now.iter().any(|name| before.contains(name))
}

fn failed_names(run: Option<&TestRun>) -> Vec<String> {
    match run {
        Some((Outcome::Failed(names) | Outcome::Crashed(names), ..)) => names.clone(),
        _ => Vec::new(),
    }
}

/// Caches such as Python's bytecode compare the size and the full second of the last change. Cargo compares nanoseconds,
/// so Rust files advance by `step` without moving into the future. Returns the new time.
fn write_as_new(
    path: &Path,
    text: &str,
    step: Duration,
) -> std::io::Result<SystemTime> {
    if step >= Duration::from_secs(1) {
        return write_whole_second(path, text);
    }
    let changed = || fs::metadata(path)?.modified();
    let last = changed().unwrap_or_else(|_| SystemTime::now());
    fs::write(path, text)?;
    let floor = last.max(changed()?);
    let file = fs::File::options().write(true).open(path)?;
    file.set_modified(floor + step)?;
    if changed()? <= last {
        file.set_modified(floor + Duration::from_secs(1))?;
    }
    changed()
}

fn write_whole_second(
    path: &Path,
    text: &str,
) -> std::io::Result<SystemTime> {
    let seconds = |time: SystemTime| {
        let since = time.duration_since(SystemTime::UNIX_EPOCH);
        since.unwrap_or_default().as_secs()
    };
    let changed = || fs::metadata(path)?.modified();
    // A test can delete the file.
    let last = seconds(changed().unwrap_or_else(|_| SystemTime::now()));
    fs::write(path, text)?;
    if seconds(changed()?) <= last {
        let file = fs::File::options().write(true).open(path)?;
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(last + 1))?;
    }
    changed()
}

fn file_dir(local: &str) -> String {
    Path::new(local)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| ".".to_owned(), |p| p.to_string_lossy().into_owned())
}

fn file_stem(local: &str) -> Option<String> {
    Path::new(local)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_owned)
}

/// What esbuild calls the language of a file.
fn loader(path: &str) -> &str {
    let extension = Path::new(path).extension().and_then(|e| e.to_str());
    match extension.unwrap_or_default() {
        "mts" | "cts" => "ts",
        "mjs" | "cjs" => "js",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{file_dir, file_stem, loader, narrow_test_value, test_command_order, write_as_new};
    use crate::config::Config;

    #[test]
    fn module_files_use_the_loader_of_their_language() {
        for (path, wanted) in [
            ("a/b.ts", "ts"),
            ("b.mts", "ts"),
            ("b.cts", "ts"),
            ("b.mjs", "js"),
            ("b.cjs", "js"),
            ("b.tsx", "tsx"),
            ("Makefile", ""),
        ] {
            assert_eq!(loader(path), wanted, "{path}");
        }
    }

    #[test]
    fn directory_and_stem_come_from_the_target_relative_path() {
        for (local, dir, stem) in [
            ("pkg/auth/login.go", "pkg/auth", Some("login")),
            ("main.go", ".", Some("main")),
            ("src/a.test.ts", "src", Some("a.test")),
            ("Makefile", ".", Some("Makefile")),
            ("", ".", None),
        ] {
            assert_eq!(file_dir(local), dir, "{local}");
            assert_eq!(file_stem(local).as_deref(), stem, "{local}");
        }
    }

    #[test]
    fn each_write_gets_a_strictly_newer_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        for (name, step) in [
            ("rust.rs", Duration::from_nanos(1)),
            ("script.py", Duration::from_secs(1)),
        ] {
            let path = dir.path().join(name);
            let first = write_as_new(&path, "a", step).unwrap();
            let second = write_as_new(&path, "b", step).unwrap();
            let third = write_as_new(&path, "c", step).unwrap();
            assert!(first < second && second < third, "{name}");
        }
    }

    #[test]
    fn test_command_order_puts_valid_remembered_command_first() {
        assert_eq!(test_command_order(3, Some(1)), [1, 0, 2]);
        assert_eq!(test_command_order(3, Some(0)), [0, 1, 2]);
        assert_eq!(test_command_order(3, Some(3)), [0, 1, 2]);
        assert_eq!(test_command_order(3, None), [0, 1, 2]);
    }

    #[test]
    fn narrow_test_value_respects_rust_and_non_rust_targets() {
        let cfg = Config::parse(
            "schema = 1\n[generator]\ncommand = [\"/bin/gen\"]\n\
             [[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"src/*.rs\"]\n\
             test = [[\"t\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n\
             [[target]]\nname = \"js\"\ninclude = [\"src/*.js\"]\n\
             test = [[\"t\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
        )
        .unwrap();
        let (rust, js) = (&cfg.targets[0], &cfg.targets[1]);
        assert_eq!(
            narrow_test_value(rust, Some("pkg::bin tests::a")).as_deref(),
            Some("tests::a")
        );
        assert_eq!(
            narrow_test_value(rust, Some("src/lib.rs - doc (line 1)")),
            None
        );
        assert_eq!(narrow_test_value(js, Some("--exec")), None);
        assert_eq!(
            narrow_test_value(js, Some("suite name::test name")).as_deref(),
            Some("suite name::test name")
        );
        assert_eq!(narrow_test_value(js, Some("")), None);
        assert_eq!(narrow_test_value(js, None), None);
    }

    #[test]
    fn clean_time_sums_all_tests_in_parallel_mode_and_only_used_when_alone() {
        use std::collections::BTreeSet;
        use std::sync::Arc;
        use std::time::Instant;

        use super::{Clock, Worker};
        use crate::exec::Interrupt;
        use crate::repo::Workspace;

        let dir = tempfile::tempdir().unwrap();
        let cfg = Arc::new(
            Config::parse(
                "schema = 1\n[generator]\ncommand = [\"/bin/gen\"]\n\
                 [[target]]\nname = \"sh\"\ninclude = [\"src/*.sh\"]\n\
                 test = [[\"a\"], [\"b\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
            )
            .unwrap(),
        );
        let k1 = (0, vec!["a".to_owned()]);
        let k2 = (0, vec!["b".to_owned()]);
        let used = BTreeSet::from([k1.clone()]);
        let clock = Clock {
            baseline_left: Duration::from_secs(10),
            baseline_spent: Duration::ZERO,
            deadline: Instant::now() + Duration::from_secs(60),
        };
        for (has_neighbours, expected) in [
            (false, Duration::from_secs(2)),
            (true, Duration::from_secs(7)),
        ] {
            let mut worker = Worker::new(
                Arc::clone(&cfg),
                Interrupt::default(),
                Workspace::dummy(dir.path().to_owned()),
                clock,
                has_neighbours,
            )
            .unwrap();
            worker.tests.insert(k1.clone(), Duration::from_secs(2));
            worker.tests.insert(k2.clone(), Duration::from_secs(5));
            assert_eq!(worker.clean_time(&used), expected);
        }
    }
}
