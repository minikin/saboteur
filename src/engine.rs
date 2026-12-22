//! One run: classify the diff, prove the clean code, get mutants, test them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config::{Config, Language, Setup, Target};
use crate::evidence::{self, Outcome};
use crate::exec::{self, Interrupt, Output, Spec};
use crate::lines::{self, Lines};
use crate::plan::{self, Mutant, Plan, Response, SavedFile, SavedMutant, Segment};
use crate::repo::{Change, Repo, Workspace, sha256};
use crate::report::{Dismissals, Ignored, MutantResult, PlanInfo, Report, Status, Timing};
use crate::rust_lang;
use crate::stop::{Failure, Result, Stage, Stop, internal};
use crate::verdict::{Counts, Results, TargetResult, Verdict, decide};

pub struct Inputs {
    pub repo: Repo,
    pub base: String,
    pub head: String,
    pub commits: u64,
    pub config: Config,
    pub cache: PathBuf,
    pub interrupt: Interrupt,
    pub dismissals: Dismissals,
    /// `None` stops after the baseline.
    pub plan_path: Option<PathBuf>,
}

/// A changed production file.
struct Subject {
    path: String,
    local: String,
    target: usize,
    base_text: Option<String>,
    head_text: String,
    head_blob: String,
    base_blob: String,
    touched: Lines,
    hidden: Lines,
    head_key: String,
}

/// What was already proved on clean code.
#[derive(Default)]
struct Baseline {
    checked: BTreeSet<(usize, Vec<String>)>,
    /// Test commands and how long they took.
    clean: HashMap<(usize, Vec<String>), Duration>,
    time_left: Duration,
}

pub struct Run {
    inputs: Inputs,
    started: Instant,
    ignored: Vec<Ignored>,
    subjects: Vec<Subject>,
    mutants: Vec<MutantResult>,
    /// Normalized results already tested, so one bug is not counted twice.
    seen: BTreeSet<String>,
    plan: Plan,
    plan_info: PlanInfo,
    timing: Timing,
    baseline: Baseline,
    /// The end of the time for everything after the baseline.
    deadline: Instant,
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn diff_failure(
    path: &str,
    why: impl std::fmt::Display,
) -> Stop {
    Failure::new(Stage::Diff, format!("{path}: {why}")).into()
}

impl Run {
    pub fn new(inputs: Inputs) -> Self {
        Self {
            inputs,
            started: Instant::now(),
            ignored: Vec::new(),
            subjects: Vec::new(),
            mutants: Vec::new(),
            seen: BTreeSet::new(),
            plan: Plan::default(),
            plan_info: PlanInfo::default(),
            timing: Timing::default(),
            baseline: Baseline::default(),
            deadline: Instant::now(),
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
        self.classify()?;
        if self.subjects.is_empty() {
            return Ok(());
        }
        let limit = Duration::from_secs(self.inputs.config.limits.baseline_secs);
        let deadline = Instant::now() + limit;
        let workspace = self
            .inputs
            .repo
            .workspace(&self.inputs.cache, &self.inputs.head, limit)?;
        self.set_up(&workspace, deadline)?;
        self.drop_unchanged_runtime(&workspace)?;
        if self.subjects.is_empty() {
            return Ok(());
        }
        self.timing.baseline = millis(self.started.elapsed());
        self.baseline.time_left = left(deadline);
        self.prove_baseline(&workspace)?;
        let Some(plan_path) = self.inputs.plan_path.clone() else {
            return Ok(());
        };

        self.deadline = Instant::now() + Duration::from_secs(self.inputs.config.limits.total_secs);
        self.plan = Plan::load(&plan_path);
        let result = self.mutate(&workspace, &plan_path);
        self.mark_open();
        crate::report::write_json(&plan_path, &self.plan)?;
        result
    }

    fn mutate(
        &mut self,
        workspace: &Workspace,
        plan_path: &Path,
    ) -> Result<()> {
        self.complete_plan()?;
        // The mutants are paid for. A crash from here on must not lose them.
        crate::report::write_json(plan_path, &self.plan)?;
        let planned: Vec<Mutant> = self
            .subjects
            .iter()
            .filter_map(|s| self.plan.files.get(&s.path))
            .flat_map(|file| file.mutants.iter().map(|m| m.mutant.clone()))
            .collect();
        for mutant in planned {
            self.test_mutant(workspace, &mutant)?;
        }
        self.top_up(workspace)?;
        self.confirm_clean(workspace)
    }

    /// Every changed file must be ignored by a rule or belong to a target.
    fn classify(&mut self) -> Result<()> {
        let changes = self
            .inputs
            .repo
            .changes(&self.inputs.base, &self.inputs.head)?;
        let mut uncovered = Vec::new();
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
                Some(_) if change.deleted() => {
                    self.ignored.push(Ignored {
                        path: change.path,
                        rule: "deleted file".to_owned(),
                    });
                },
                Some((target, local)) => {
                    let subject = self.subject(&change, target, local.to_owned())?;
                    if subject.touched.is_empty() {
                        self.ignored.push(Ignored {
                            path: change.path,
                            rule: "no production line left to mutate".to_owned(),
                        });
                    } else {
                        self.subjects.push(subject);
                    }
                },
            }
        }
        if uncovered.is_empty() {
            return Ok(());
        }
        let message = format!("no target or ignore rule covers: {}", uncovered.join(", "));
        Err(Failure::new(Stage::Uncovered, message).into())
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
        let touched = lines::touched(base_text.as_deref().unwrap_or(""), &head_text);
        let source = lines::split(&head_text);
        let touched: Lines = touched
            .into_iter()
            .filter(|l| !hidden.contains(l) && !source[l - 1].trim().is_empty())
            .collect();
        Ok(Subject {
            path: path.clone(),
            local,
            target,
            base_text,
            head_text,
            head_blob: change.new_blob.clone(),
            base_blob: change.old_blob.clone(),
            touched,
            hidden,
            head_key: String::new(),
        })
    }

    fn set_up(
        &self,
        workspace: &Workspace,
        deadline: Instant,
    ) -> Result<()> {
        for (index, target) in self.used_targets() {
            let root = workspace.root.join(&target.root);
            for (step, setup) in target.setup.iter().enumerate() {
                let marker = workspace.state.join(format!("{index}-{step}"));
                self.run_setup(target, setup, &root, &marker, deadline)?;
            }
        }
        // A smudge filter or a line-ending rule would make our copy differ from the text we mutate.
        for subject in &self.subjects {
            let on_disk = fs::read(workspace.root.join(&subject.path))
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

    fn run_setup(
        &self,
        target: &Target,
        setup: &Setup,
        root: &Path,
        marker: &Path,
        deadline: Instant,
    ) -> Result<()> {
        let mut parts = vec![format!("{:?} {:?}", setup.run, target.env).into_bytes()];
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
        let _ = fs::remove_file(marker);
        let limit = left(deadline);
        let mut out = self.command(target, &setup.run, root, None, limit, Stage::Baseline)?;
        if !out.succeeded() {
            let failure = out.failure(Stage::Baseline, "setup failed", &setup.run)?;
            return Err(failure.into());
        }
        fs::write(marker, digest).map_err(|e| internal("setup marker", e))
    }

    fn used_targets(&self) -> Vec<(usize, &Target)> {
        let used: BTreeSet<usize> = self.subjects.iter().map(|s| s.target).collect();
        used.into_iter()
            .map(|index| (index, &self.inputs.config.targets[index]))
            .collect()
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
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        exec::run(
            &Spec {
                argv,
                cwd,
                only_env: None,
                env: &env,
                stdin,
                limit,
            },
            stage,
            &self.inputs.interrupt,
        )
    }

    /// The code reduced to what runs. `Ok(Err(_))` means the text does not parse.
    fn normalize(
        &self,
        workspace: &Workspace,
        subject: &Subject,
        text: &str,
    ) -> Result<std::result::Result<String, String>> {
        let target = &self.inputs.config.targets[subject.target];
        let Some(template) = &target.normalize else {
            return Ok(match target.language {
                Some(Language::Rust) => rust_lang::runtime_tokens(text),
                // Without a parser only blank lines and trailing spaces are known to be harmless.
                None => Ok(text
                    .lines()
                    .map(str::trim_end)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")),
            });
        };
        let root = workspace.root.join(&target.root);
        let argv = self
            .render(workspace, subject, template, None)?
            .ok_or_else(|| {
                Failure::new(
                    Stage::Baseline,
                    "normalize uses a placeholder that has no value here",
                )
            })?;
        let limit = Duration::from_secs(self.inputs.config.limits.mutant_floor_secs);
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

    fn drop_unchanged_runtime(
        &mut self,
        workspace: &Workspace,
    ) -> Result<()> {
        let mut kept = Vec::new();
        for mut subject in std::mem::take(&mut self.subjects) {
            let head = self
                .normalize(workspace, &subject, &subject.head_text)?
                .map_err(|why| {
                    Failure::new(
                        Stage::Baseline,
                        format!("cannot normalize {}: {why}", subject.path),
                    )
                })?;
            let base = match &subject.base_text {
                Some(text) => self.normalize(workspace, &subject, text)?.ok(),
                None => self.normalize(workspace, &subject, "")?.ok(),
            };
            if base.as_ref() == Some(&head) {
                self.ignored.push(Ignored {
                    path: subject.path,
                    rule: "no runtime change".to_owned(),
                });
            } else {
                subject.head_key = head;
                kept.push(subject);
            }
        }
        self.subjects = kept;
        Ok(())
    }

    /// Fill in placeholders. `None` when one of them has no value for this file.
    fn render(
        &self,
        workspace: &Workspace,
        subject: &Subject,
        template: &[String],
        report: Option<&Path>,
    ) -> Result<Option<Vec<String>>> {
        let target = &self.inputs.config.targets[subject.target];
        let uses = |name: &str| template.iter().any(|arg| arg.contains(name));
        let extension = Path::new(&subject.path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        let loader = match extension {
            "mts" | "cts" => "ts",
            "mjs" | "cjs" => "js",
            other => other,
        };
        let mut values: Vec<(&str, Option<String>)> = vec![
            ("{file}", Some(subject.local.clone())),
            ("{loader}", Some(loader.to_owned())),
        ];
        if let Some(report) = report {
            values.push(("{report}", Some(report.display().to_string())));
        }
        if target.language == Some(Language::Rust)
            && ["{package}", "{cargo_target}", "{module}"]
                .into_iter()
                .any(uses)
        {
            let facts = rust_lang::cargo_facts(&workspace.root, &subject.path)
                .map_err(|why| Failure::new(Stage::Baseline, why))?;
            values.push(("{package}", Some(facts.package)));
            values.push(("{cargo_target}", Some(facts.target_flag.to_owned())));
            values.push(("{module}", facts.module));
        }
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

    fn run_test(
        &self,
        workspace: &Workspace,
        subject: &Subject,
        template: &[String],
        limit: Duration,
        stage: Stage,
    ) -> Result<Option<(Outcome, Output, Vec<String>)>> {
        let target = &self.inputs.config.targets[subject.target];
        let dir = tempfile::tempdir().map_err(|e| internal("temporary folder", e))?;
        let report = dir.path().join("report.json");
        let Some(argv) = self.render(workspace, subject, template, Some(&report))? else {
            return Ok(None);
        };
        let out = self.command(
            target,
            &argv,
            &workspace.root.join(&target.root),
            None,
            limit,
            stage,
        )?;
        let mut outcome = evidence::read(
            &target.evidence,
            out.code,
            &fs::read(&report).unwrap_or_default(),
        );
        if let Outcome::Failed(names) = &mut outcome {
            // Runners print absolute paths, and the clone's location means nothing to the reader of a report.
            let clone = format!("{}/", workspace.root.display());
            for name in names {
                *name = name.replace(&clone, "");
            }
        }
        Ok(Some((outcome, out, argv)))
    }

    fn check(
        &self,
        workspace: &Workspace,
        subject: &Subject,
        limit: Duration,
        stage: Stage,
    ) -> Result<Option<(Output, Vec<String>)>> {
        let target = &self.inputs.config.targets[subject.target];
        let Some(template) = &target.check else {
            return Ok(None);
        };
        let argv = self
            .render(workspace, subject, template, None)?
            .ok_or_else(|| {
                Failure::new(
                    Stage::Baseline,
                    "check uses a placeholder that has no value here",
                )
            })?;
        let out = self.command(
            target,
            &argv,
            &workspace.root.join(&target.root),
            None,
            limit,
            stage,
        )?;
        Ok(Some((out, argv)))
    }

    /// Prove one file of each target before the generator is paid. The others follow when they get a mutant.
    fn prove_baseline(
        &mut self,
        workspace: &Workspace,
    ) -> Result<()> {
        let all = self.inputs.plan_path.is_none();
        let mut targets = BTreeSet::new();
        for index in 0..self.subjects.len() {
            if targets.insert(self.subjects[index].target) || all {
                self.prove_clean(workspace, index)?;
            }
        }
        Ok(())
    }

    /// Build and test the clean code with every command a mutant in this file will need.
    fn prove_clean(
        &mut self,
        workspace: &Workspace,
        index: usize,
    ) -> Result<()> {
        let started = Instant::now();
        let deadline = started + self.baseline.time_left;
        let subject = &self.subjects[index];
        let target = &self.inputs.config.targets[subject.target];
        if let Some(template) = &target.check
            && let Some(argv) = self.render(workspace, subject, template, None)?
            && !self
                .baseline
                .checked
                .contains(&(subject.target, argv.clone()))
        {
            if let Some((mut out, argv)) =
                self.check(workspace, subject, left(deadline), Stage::Baseline)?
                && !out.succeeded()
            {
                return Err(out
                    .failure(Stage::Baseline, "the clean code fails its check", &argv)?
                    .into());
            }
            self.baseline.checked.insert((subject.target, argv));
        }
        for template in &target.test {
            let Some(argv) = self.render(workspace, subject, template, None)? else {
                continue;
            };
            let key = (subject.target, argv);
            if !self.baseline.clean.contains_key(&key) {
                let elapsed = self.clean_test(workspace, subject, template, left(deadline))?;
                self.baseline.clean.insert(key, elapsed);
            }
        }
        // It has its own limit, so it takes nothing from the time for mutants.
        let spent = started.elapsed();
        self.baseline.time_left = self.baseline.time_left.saturating_sub(spent);
        self.deadline += spent;
        self.timing.baseline += millis(spent);
        Ok(())
    }

    fn clean_test(
        &self,
        workspace: &Workspace,
        subject: &Subject,
        template: &[String],
        limit: Duration,
    ) -> Result<Duration> {
        let Some((outcome, mut out, argv)) =
            self.run_test(workspace, subject, template, limit, Stage::Baseline)?
        else {
            return Ok(Duration::ZERO);
        };
        let why = match outcome {
            _ if out.timed_out => "the clean tests did not finish".to_owned(),
            Outcome::Passed | Outcome::NoTests => return Ok(out.elapsed),
            Outcome::Failed(names) => {
                format!("the clean code fails its tests {}", names.join(", "))
            },
            Outcome::Unclear(why) => format!("the clean tests gave no clear result, {why}"),
        };
        Err(out.failure(Stage::Baseline, why.trim_end(), &argv)?.into())
    }

    /// Tests that fail on clean code after the last mutant would have "killed" anything.
    fn confirm_clean(
        &self,
        workspace: &Workspace,
    ) -> Result<()> {
        // It repeats part of the baseline, so it gets the baseline's time and not what the mutants left over.
        let limit = Duration::from_secs(self.inputs.config.limits.baseline_secs);
        let mut done = BTreeSet::new();
        let killed: BTreeSet<&str> = self
            .mutants
            .iter()
            .filter(|m| m.status == Status::Killed)
            .map(|m| m.file.as_str())
            .collect();
        for subject in self
            .subjects
            .iter()
            .filter(|s| killed.contains(s.path.as_str()))
        {
            for template in &self.inputs.config.targets[subject.target].test {
                let Some(key) = self.render(workspace, subject, template, None)? else {
                    continue;
                };
                if done.insert((subject.target, key)) {
                    if let Some((mut out, argv)) =
                        self.check(workspace, subject, limit, Stage::Check)?
                        && !out.succeeded()
                    {
                        return Err(out
                            .failure(Stage::Check, "the clean check fails after the run", &argv)?
                            .into());
                    }
                    self.clean_test(workspace, subject, template, limit)?;
                }
            }
        }
        Ok(())
    }

    fn test_limit(
        &self,
        clean: Duration,
    ) -> Duration {
        (clean * 3).max(Duration::from_secs(
            self.inputs.config.limits.mutant_floor_secs,
        ))
    }

    fn plan_key(
        &self,
        subject: &Subject,
    ) -> String {
        let config = &self.inputs.config;
        let target = &config.targets[subject.target];
        let settings = format!(
            "{} {:?} {:?} {:?} {}",
            plan::PROMPT_VERSION,
            subject.touched,
            config.generator.command,
            target.prompt_hints,
            config.limits.mutants_per_call
        );
        sha256(&[subject.head_blob.as_bytes(), settings.as_bytes()])
    }

    /// Reuse what still fits, then ask for the rest.
    fn complete_plan(&mut self) -> Result<()> {
        let mut missing = Vec::new();
        for (index, subject) in self.subjects.iter().enumerate() {
            let key = self.plan_key(subject);
            match self.plan.files.get_mut(&subject.path) {
                Some(saved) if saved.key == key => {},
                saved => {
                    let mut mutants = saved
                        .map(|s| std::mem::take(&mut s.mutants))
                        .unwrap_or_default();
                    mutants
                        .retain(|m| m.open && plan::apply(&m.mutant, &subject.head_text).is_ok());
                    self.plan.files.insert(
                        subject.path.clone(),
                        SavedFile {
                            key: String::new(),
                            mutants,
                        },
                    );
                    missing.push(index);
                },
            }
        }
        let paths: BTreeSet<&String> = self.subjects.iter().map(|s| &s.path).collect();
        self.plan.files.retain(|path, _| paths.contains(path));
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
                    .map(|batch| (target, batch)),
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
        for (target, batch) in requests {
            for mutant in self.generate(target, &batch)? {
                self.remember(mutant);
            }
        }
        for index in missing {
            let key = self.plan_key(&self.subjects[index]);
            if let Some(file) = self.plan.files.get_mut(&self.subjects[index].path) {
                file.key = key;
            }
        }
        Ok(())
    }

    fn remember(
        &mut self,
        mutant: Mutant,
    ) {
        if let Some(file) = self.plan.files.get_mut(&mutant.file)
            && !file
                .mutants
                .iter()
                .any(|m| m.mutant.search == mutant.search && m.mutant.replace == mutant.replace)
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

    fn generate(
        &mut self,
        target: usize,
        batch: &[Segment],
    ) -> Result<Vec<Mutant>> {
        let config = &self.inputs.config;
        let files: BTreeSet<&str> = batch.iter().map(|s| s.file.as_str()).collect();
        let tried: Vec<&Mutant> = files
            .iter()
            .filter_map(|path| self.plan.files.get(*path))
            .flat_map(|file| file.mutants.iter().map(|m| &m.mutant))
            .collect();
        let max = config.limits.mutants_per_call;
        let request = plan::request(batch, &config.targets[target].prompt_hints, &tried, max);
        let stdin = serde_json::to_vec(&request).map_err(|e| internal("generator request", e))?;
        let limit = left(self.deadline).min(Duration::from_secs(config.generator.timeout_secs));
        out_of_time(self.deadline)?;
        // An empty folder, so a generator that looks around finds no tests.
        let blind = tempfile::tempdir().map_err(|e| internal("temporary folder", e))?;
        let argv = &config.generator.command;
        let spec = Spec {
            argv,
            cwd: blind.path(),
            only_env: Some(&config.generator.pass_env),
            env: &[],
            stdin: Some(&stdin),
            limit,
        };
        self.plan_info.calls += 1;
        let mut out = exec::run(&spec, Stage::Generator, &self.inputs.interrupt)?;
        self.timing.generator += millis(out.elapsed);
        if !out.succeeded() {
            return Err(out
                .failure(Stage::Generator, "the generator failed", argv)?
                .into());
        }
        let response = serde_json::from_slice::<Response>(&out.stdout()?);
        let response = match response {
            Ok(response) if response.schema == 1 && !response.mutants.is_empty() => response,
            Ok(_) => {
                return Err(out
                    .failure(Stage::Generator, "the answer has no mutants", argv)?
                    .into());
            },
            Err(e) => {
                return Err(out
                    .failure(
                        Stage::Generator,
                        &format!("the answer is not valid ({e})"),
                        argv,
                    )?
                    .into());
            },
        };
        self.plan.generator.clone_from(&response.generator);
        Ok(response.mutants.into_iter().take(max).collect())
    }

    /// Ask for replacements while a target has too few kills and nothing survived.
    fn top_up(
        &mut self,
        workspace: &Workspace,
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
                let requests = self.requests_for(own)?;
                let batch = &requests[turn % requests.len()];
                turn += 1;
                // Two full rounds without enough kills say more about the diff than about luck.
                if turn > requests.len() * 2 {
                    break;
                }
                for mutant in self.generate(target, batch)? {
                    self.remember(mutant.clone());
                    self.test_mutant(workspace, &mutant)?;
                }
            }
        }
        Ok(())
    }

    fn is_short(
        &self,
        target: usize,
    ) -> bool {
        let open = [Status::Survived, Status::NoTests, Status::TimedOut];
        let result = self.target_result(target);
        result.killed < result.needed
            && !self
                .mutants
                .iter()
                .any(|m| m.dismissed.is_none() && open.contains(&m.status))
    }

    fn test_mutant(
        &mut self,
        workspace: &Workspace,
        mutant: &Mutant,
    ) -> Result<()> {
        let mut result = MutantResult {
            id: String::new(),
            file: mutant.file.clone(),
            line: None,
            status: Status::Rejected,
            reject_reason: None,
            dismissed: None,
            search: mutant.search.clone(),
            replace: mutant.replace.clone(),
            rationale: mutant.rationale.clone(),
            failed_tests: Vec::new(),
            check_ms: 0,
            test_ms: 0,
        };
        let index = self.subjects.iter().position(|s| s.path == mutant.file);
        if let Some(index) = index {
            result.id = plan::mutant_id(mutant, &self.subjects[index].head_text);
            if self.mutants.iter().any(|m| m.id == result.id) {
                return Ok(());
            }
        }
        let (index, text) = match self.screen(workspace, index, mutant, &mut result)? {
            Ok(accepted) => accepted,
            Err(why) => {
                result.reject_reason = Some(why.to_owned());
                self.mutants.push(result);
                return Ok(());
            },
        };
        self.prove_clean(workspace, index)?;
        out_of_time(self.deadline)?;

        let subject = &self.subjects[index];
        let file = workspace.root.join(&subject.path);
        let write = |text: &str| fs::write(&file, text).map_err(|e| internal("write a mutant", e));
        write(&text)?;
        let tested = self.judge(workspace, subject, &mut result);
        write(&subject.head_text)?;
        result.status = tested?;
        if matches!(
            result.status,
            Status::Survived | Status::NoTests | Status::TimedOut
        ) {
            result.dismissed = self.inputs.dismissals.get(&result.id).cloned();
        }
        self.mutants.push(result);
        Ok(())
    }

    /// The subject and its mutated text, or the reason this mutant would prove nothing.
    fn screen(
        &mut self,
        workspace: &Workspace,
        index: Option<usize>,
        mutant: &Mutant,
        result: &mut MutantResult,
    ) -> Result<std::result::Result<(usize, String), &'static str>> {
        let Some(index) = index else {
            return Ok(Err("unknown_file"));
        };
        let subject = &self.subjects[index];
        let (text, line) = match plan::apply(mutant, &subject.head_text) {
            Ok(applied) => applied,
            Err(why) => return Ok(Err(why)),
        };
        result.line = Some(line);
        if !lines::edit_stays_on(&subject.touched, &subject.head_text, &text) {
            return Ok(Err("outside_changed_lines"));
        }
        Ok(match self.normalize(workspace, subject, &text)? {
            Err(_) => Err("does_not_parse"),
            Ok(key) if key == subject.head_key => Err("no_runtime_change"),
            Ok(key) if !self.seen.insert(format!("{} {key}", subject.path)) => Err("duplicate"),
            Ok(_) => Ok((index, text)),
        })
    }

    fn judge(
        &self,
        workspace: &Workspace,
        subject: &Subject,
        result: &mut MutantResult,
    ) -> Result<Status> {
        let target = &self.inputs.config.targets[subject.target];
        if self.is_rejected_by_check(workspace, subject, result)? {
            return Ok(Status::CheckFailed);
        }
        let mut status = Status::NoTests;
        for template in &target.test {
            let Some(key) = self.render(workspace, subject, template, None)? else {
                continue;
            };
            let clean = self
                .baseline
                .clean
                .get(&(subject.target, key))
                .copied()
                .unwrap_or_default();
            let limit = self.test_limit(clean).min(left(self.deadline));
            let Some((outcome, mut out, argv)) =
                self.run_test(workspace, subject, template, limit, Stage::Test)?
            else {
                continue;
            };
            result.test_ms += millis(out.elapsed);
            if out.timed_out {
                out_of_time(self.deadline)?;
                return Ok(Status::TimedOut);
            }
            match outcome {
                Outcome::Failed(names) => {
                    result.failed_tests = names;
                    return Ok(Status::Killed);
                },
                Outcome::Passed => status = Status::Survived,
                Outcome::NoTests => {},
                Outcome::Unclear(why) => return Err(out.failure(Stage::Test, why, &argv)?.into()),
            }
        }
        Ok(status)
    }

    fn is_rejected_by_check(
        &self,
        workspace: &Workspace,
        subject: &Subject,
        result: &mut MutantResult,
    ) -> Result<bool> {
        let checked = self.check(workspace, subject, left(self.deadline), Stage::Check)?;
        let Some((mut out, argv)) = checked else {
            return Ok(false);
        };
        result.check_ms = millis(out.elapsed);
        if out.timed_out {
            let why = "the total time ran out in a check";
            return Err(out.failure(Stage::Budget, why, &argv)?.into());
        }
        if out.succeeded() {
            return Ok(false);
        }
        let text = out.text()?;
        let rejects = &self.inputs.config.targets[subject.target].check_rejects;
        if out.code.is_some() && rejects.as_ref().is_some_and(|r| r.0.is_match(&text)) {
            return Ok(true);
        }
        let why = "the check failed for a reason other than the mutant";
        Err(out.failure(Stage::Check, why, &argv)?.into())
    }

    fn mark_open(&mut self) {
        let open: BTreeSet<(&str, &str, &str)> = self
            .mutants
            .iter()
            .filter(|m| {
                m.dismissed.is_none()
                    && matches!(
                        m.status,
                        Status::Survived | Status::NoTests | Status::TimedOut
                    )
            })
            .map(|m| (m.file.as_str(), m.search.as_str(), m.replace.as_str()))
            .collect();
        let tested: BTreeSet<(&str, &str, &str)> = self
            .mutants
            .iter()
            .map(|m| (m.file.as_str(), m.search.as_str(), m.replace.as_str()))
            .collect();
        for saved in self.plan.files.values_mut().flat_map(|f| &mut f.mutants) {
            let key = (
                saved.mutant.file.as_str(),
                saved.mutant.search.as_str(),
                saved.mutant.replace.as_str(),
            );
            if tested.contains(&key) {
                saved.open = open.contains(&key);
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

    fn report(
        mut self,
        failure: Option<Failure>,
    ) -> Report {
        let mut counts = Counts::default();
        for mutant in &self.mutants {
            *match (mutant.status, &mutant.dismissed) {
                (_, Some(_)) => &mut counts.dismissed,
                (Status::Killed, None) => &mut counts.killed,
                (Status::Survived, None) => &mut counts.survived,
                (Status::NoTests, None) => &mut counts.no_tests,
                (Status::TimedOut, None) => &mut counts.timed_out,
                (Status::CheckFailed, None) => &mut counts.check_failed,
                (Status::Rejected, None) => &mut counts.rejected,
            } += 1;
        }
        let targets: Vec<TargetResult> = self
            .used_targets()
            .iter()
            .map(|(index, _)| self.target_result(*index))
            .collect();
        let mut identity: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
        for subject in &self.subjects {
            identity.insert(&subject.path, (&subject.base_blob, &subject.head_blob));
        }
        let diff_id = sha256(&[b"diff", format!("{identity:?}").as_bytes()]);
        let diff_dismissed = self.inputs.dismissals.get(&diff_id).cloned();
        let (verdict, reason, failure) = match failure {
            None if self.subjects.is_empty() => (
                Verdict::NotApplicable,
                "no production code changed what runs".to_owned(),
                None,
            ),
            None if self.inputs.plan_path.is_none() => (
                Verdict::Ready,
                "the clean code builds and passes its tests".to_owned(),
                None,
            ),
            failure => decide(Results {
                counts: &counts,
                targets: &targets,
                failure,
                diff_dismissed: diff_dismissed.is_some(),
            }),
        };
        self.timing.total = millis(self.started.elapsed());
        self.plan_info.generator.clone_from(&self.plan.generator);
        Report {
            schema: 1,
            tool: concat!("saboteur ", env!("CARGO_PKG_VERSION")),
            changed_lines: self.subjects.iter().map(|s| s.touched.len()).sum(),
            base: self.inputs.base,
            head: self.inputs.head,
            commits: self.inputs.commits,
            config: crate::report::ConfigInfo::default(),
            plan: self.plan_info,
            verdict,
            reason,
            failure,
            diff_id,
            diff_dismissed,
            ignored: self.ignored,
            targets,
            counts,
            mutants: self.mutants,
            timing_ms: self.timing,
        }
    }
}

fn left(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

fn out_of_time(deadline: Instant) -> Result<()> {
    if left(deadline).is_zero() {
        return Err(Failure::new(Stage::Budget, "the total time ran out").into());
    }
    Ok(())
}
