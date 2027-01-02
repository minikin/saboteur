//! Mutation testing on a git diff. An external command writes the mutants, the project's own commands judge them.

mod advice;
mod config;
mod crew;
mod engine;
mod evidence;
mod exec;
mod generate;
mod generator;
mod init;
mod junit;
mod lines;
mod plan;
mod progress;
mod repo;
mod report;
mod rust_lang;
mod spacing;
mod stop;
mod summary;
mod verdict;
mod worker;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand};

use crate::config::{Config, FILE_NAME};
use crate::engine::{Inputs, Phase, Run};
use crate::exec::Interrupt;
use crate::plan::Kind;
use crate::progress::say;
use crate::repo::{Repo, sha256};
use crate::report::{ConfigInfo, Next, Report, prepare_out, read_dismissals, write_json};
use crate::stop::{Result, Stop};
use crate::verdict::Verdict;

const GUIDE: &str = include_str!("../docs/agent-guide.md");

// Exit codes: 0 pass, not applicable, ready, planned or finished advice. 1 survivors. 2 bad arguments or config. 3 out of time. 4 blocked.
#[derive(Parser)]
#[command(version, about, long_about = None, after_help = "Exit codes: 0 pass, not applicable, ready, planned or finished advice. 1 survivors. \
    2 bad arguments or config, no report. 3 out of time. 4 blocked.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Provider {
    Claude,
    Codex,
    Openai,
}

impl Provider {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Openai => "openai",
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Build and test the clean head without calling the generator
    Baseline(Common),
    /// Test the diff with mutants and give a verdict
    Check {
        #[command(flatten)]
        common: Common,
        /// Mutants to reuse. Created or updated by the run
        #[arg(long)]
        plan: PathBuf,
        /// What a reviewer marked as having nothing to test, by the id of a mutant or the `diff_id` from the report:
        /// {"schema": 1, "dismissals": {"<id>": {"reason": "...", "by": "..."}}}
        #[arg(long)]
        dismissals: Option<PathBuf>,
        #[command(flatten)]
        phase: PhaseArgs,
    },
    /// Show the tests to the generator and list the bugs they miss. It never fails a change
    Advise {
        #[command(flatten)]
        common: Common,
        /// Mutants to reuse, in a file of its own. Created or updated by the run. Delete it to get new ideas
        #[arg(long)]
        plan: PathBuf,
    },
    /// Call an LLM provider to generate mutants from stdin JSON
    Generate {
        /// LLM provider to call
        #[arg(long, value_enum)]
        provider: Provider,
        /// Model name override
        #[arg(long, env = "SABOTEUR_MODEL")]
        model: Option<String>,
    },
    /// Write saboteur.toml for this repository and check the baseline
    Init {
        /// Path to the repository
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Where to write the config [default: <repo>/saboteur.toml]
        #[arg(long)]
        out: Option<PathBuf>,
        /// Overwrite an existing config file
        #[arg(long)]
        force: bool,
        /// Generator provider to configure [default: auto-detected]
        #[arg(long, value_enum)]
        provider: Option<Provider>,
        /// Model name passed to `saboteur generate`
        #[arg(long)]
        model: Option<String>,
        /// Private clones and warm builds [default: the user's cache folder]
        #[arg(long, env = "SABOTEUR_CACHE")]
        cache_dir: Option<PathBuf>,
        /// The commit the baseline change starts from
        #[arg(long)]
        base: Option<String>,
        /// The commit to check in the baseline
        #[arg(long, default_value = "HEAD")]
        head: String,
        /// Where to write the baseline JSON report [default: inside --cache-dir]
        #[arg(long)]
        baseline_out: Option<PathBuf>,
        /// Write saboteur.toml without running `saboteur baseline`
        #[arg(long)]
        no_baseline: bool,
    },
    /// Print the guide for coding agents. It needs no network and matches this version
    Guide,
}

#[derive(Args)]
struct PhaseArgs {
    /// Only write the mutants to --plan. Runs no setup, check or tests of any kind
    #[arg(long, conflicts_with = "replay_only")]
    plan_only: bool,
    /// Only test the mutants in --plan. Never calls the generator, and blocks when the plan does not fit
    #[arg(long)]
    replay_only: bool,
}

impl PhaseArgs {
    fn phase(&self) -> Phase {
        match (self.plan_only, self.replay_only) {
            (true, _) => Phase::Plan,
            (_, true) => Phase::Replay,
            _ => Phase::Both,
        }
    }
}

#[derive(Args)]
pub(crate) struct Common {
    /// The commit the change starts from. It must be an ancestor of head [default: where head left the main branch]
    #[arg(long)]
    pub(crate) base: Option<String>,
    /// The commit to test
    #[arg(long, default_value = "HEAD")]
    pub(crate) head: String,
    /// Where to write the JSON report
    #[arg(long)]
    pub(crate) out: PathBuf,
    /// Path to the git repository to test
    #[arg(long, default_value = ".")]
    pub(crate) repo: PathBuf,
    /// Use this config instead of the one committed at base
    #[arg(long)]
    pub(crate) config: Option<PathBuf>,
    /// Private clones and warm builds [default: the user's cache folder]
    #[arg(long, env = "SABOTEUR_CACHE")]
    pub(crate) cache_dir: Option<PathBuf>,
    /// Mutants to test at the same time, each in its own clone. Only for tests that can run side by side
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=64))]
    pub(crate) jobs: u8,
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Baseline(common) => run_baseline(common),
        Command::Check {
            common,
            plan,
            dismissals,
            phase,
        } => run_report(
            common,
            Some((Kind::Check, plan)),
            dismissals.as_deref(),
            phase.phase(),
        ),
        Command::Advise { common, plan } => {
            run_report(common, Some((Kind::Advise, plan)), None, Phase::Both)
        },
        Command::Generate { provider, model } => {
            generate::run(provider, clean_opt(model).as_deref())
        },
        Command::Init {
            repo,
            out,
            force,
            provider,
            model,
            cache_dir,
            base,
            head,
            baseline_out,
            no_baseline,
        } => init::run(init::InitArgs {
            repo,
            out,
            force,
            provider,
            model: clean_opt(model),
            cache_dir,
            base,
            head,
            baseline_out,
            no_baseline,
        }),
        Command::Guide => print_guide(),
    }
}

pub(crate) fn clean_opt(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

pub(crate) fn run_baseline(common: Common) -> ExitCode {
    run_report(common, None, None, Phase::Both)
}

fn run_report(
    common: Common,
    plan: Option<(Kind, PathBuf)>,
    dismissals: Option<&Path>,
    phase: Phase,
) -> ExitCode {
    let out = common.out.clone();
    let plan_path = plan.as_ref().map(|(_, path)| path.as_path());
    let inputs = [plan_path, dismissals, common.config.as_deref()];
    if inputs.into_iter().flatten().any(|path| is_same(path, &out)) {
        eprintln!("error: --out names a file that saboteur reads, give the report its own file");
        return ExitCode::from(2);
    }
    if let Err(why) = prepare_out(&out) {
        eprintln!("error: {why}");
        return ExitCode::from(2);
    }
    // A crash must not leave an older verdict behind.
    if let Err(error) = std::fs::remove_file(&out)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("error: cannot replace {}: {error}", out.display());
        return ExitCode::from(Verdict::Blocked.exit_code());
    }
    let result = run(common, plan, dismissals, phase).and_then(|report| {
        // Before the file, because the mutants are paid for and the disk can be full. A reader that went away changes
        // nothing.
        let _ = print(&summary::write(&report, &out));
        write_json(&out, &report).map(|()| report.verdict)
    });
    match result {
        Ok(verdict) => ExitCode::from(verdict.exit_code()),
        Err(Stop::Usage(message)) => {
            eprintln!("error: {message}");
            ExitCode::from(2)
        },
        Err(Stop::Failed(failure)) => {
            eprintln!("error: {}", failure.message);
            ExitCode::from(Verdict::Blocked.exit_code())
        },
    }
}

fn is_same(
    one: &Path,
    other: &Path,
) -> bool {
    full(one) == full(other)
}

fn is_same_repo_file(
    repo_root: &Path,
    rel_path: &str,
    config: &Path,
) -> bool {
    repo_root.join(rel_path) == config
}

/// The real path, also of a file that does not exist yet.
fn full(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    match (path.canonicalize(), path.parent(), path.file_name()) {
        (Ok(real), ..) => real,
        (_, Some(folder), Some(name)) => full(folder).join(name),
        _ => path,
    }
}

/// A reader such as `head` closes the pipe when it has enough, and that is not an error.
fn print(text: &str) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => Err(error),
        _ => Ok(()),
    }
}

fn print_guide() -> ExitCode {
    if let Err(error) = print(GUIDE) {
        eprintln!("error: cannot print the guide: {error}");
        return ExitCode::from(Verdict::Blocked.exit_code());
    }
    ExitCode::SUCCESS
}

fn run(
    common: Common,
    plan: Option<(Kind, PathBuf)>,
    dismissals: Option<&Path>,
    phase: Phase,
) -> Result<Report> {
    let interrupt = Interrupt::install()?;
    let repo = Repo::open(&common.repo, interrupt.clone())?;
    let (base, head, commits) = find_commits(&repo, &common)?;
    let mut again = command_again(&common, plan.as_ref(), dismissals, &base, &head);
    again.extend(phase.flag().map(str::to_owned));
    let mut uncommitted = repo.uncommitted(&head);
    if let Some(config) = &common.config {
        // This one is used as it is.
        let repo_root = full(&common.repo);
        let config = full(config);
        uncommitted.retain(|path| !is_same_repo_file(&repo_root, path, &config));
    }
    if !uncommitted.is_empty() {
        let files = summary::list(uncommitted.iter().map(String::as_str));
        eprintln!("warning: uncommitted changes are not tested: {files}");
    }
    let (config, config_info) =
        read_config(&repo, &common.repo, &base, &head, common.config.as_deref())?;
    let cache = common.cache_dir.map_or_else(default_cache, Ok)?;
    let inputs = Inputs {
        config: Arc::new(config),
        dismissals: dismissals
            .map(read_dismissals)
            .transpose()?
            .unwrap_or_default(),
        repo,
        base,
        head,
        commits,
        cache: std::path::absolute(cache).map_err(|e| Stop::Usage(format!("--cache-dir: {e}")))?,
        interrupt,
        jobs: usize::from(common.jobs),
        plan,
        phase,
    };
    let mut report = Run::new(inputs).execute()?;
    report.config = config_info;
    if report.verdict == Verdict::Planned {
        // The next step of a finished plan is to test it.
        again.retain(|arg| arg != "--plan-only");
        again.push("--replay-only".to_owned());
    }
    report.next = summary::next_step(&report).map(|action| Next {
        action,
        open_mutants: open_mutants(&report),
        command: again,
    });
    Ok(report)
}

/// The base, the head and the number of commits between them.
fn find_commits(
    repo: &Repo,
    common: &Common,
) -> Result<(String, String, u64)> {
    let head = repo.commit(&common.head)?;
    let (base, start) = match &common.base {
        Some(name) => (repo.commit(name)?, name.clone()),
        None => repo.fork_point(&head)?,
    };
    if base == head {
        let why = "base and head are the same commit, so nothing would be tested. Commit the change first, or pass an \
                   earlier commit as --base, such as HEAD~1";
        return Err(Stop::Usage(why.to_owned()));
    }
    let commits = repo.distance(&base, &head)?;
    let short = |hash: &str, name: &str| {
        if hash.starts_with(name) {
            format!("{hash:.12}")
        } else {
            format!("{hash:.12} ({name})")
        }
    };
    say(&format!(
        "testing {commits} commit(s): {} to {}",
        short(&base, &start),
        short(&head, &common.head)
    ));
    Ok((base, head, commits))
}

fn open_mutants(report: &Report) -> Vec<String> {
    let open = report.mutants.iter().filter(|m| m.is_unsettled());
    open.map(|m| m.id.clone()).collect()
}

/// The same run after another commit. The base is a hash, because a name such as `HEAD~1` would move with it.
fn command_again(
    common: &Common,
    plan: Option<&(Kind, PathBuf)>,
    dismissals: Option<&Path>,
    base: &str,
    head: &str,
) -> Vec<String> {
    let name = match plan {
        None => "baseline",
        Some((Kind::Check, _)) => "check",
        Some((Kind::Advise, _)) => "advise",
    };
    // A hash would test the old commit again.
    let is_hash = head.starts_with(&common.head);
    let head = if is_hash { "HEAD" } else { &common.head };
    let mut command: Vec<String> = ["saboteur", name, "--base", base, "--head", head]
        .map(str::to_owned)
        .into();
    let paths = [
        ("--repo", Some(common.repo.as_path())),
        ("--config", common.config.as_deref()),
        ("--cache-dir", common.cache_dir.as_deref()),
        ("--dismissals", dismissals),
        ("--plan", plan.map(|(_, path)| path.as_path())),
        ("--out", Some(common.out.as_path())),
    ];
    for (option, path) in paths {
        if let Some(path) = path {
            command.extend([option.to_owned(), path.display().to_string()]);
        }
    }
    command.extend(["--jobs".to_owned(), common.jobs.to_string()]);
    command
}

fn read_config(
    repo: &Repo,
    repo_dir: &Path,
    base: &str,
    head: &str,
    path: Option<&Path>,
) -> Result<(Config, ConfigInfo)> {
    let (source, bytes) = if let Some(path) = path {
        let read = std::fs::read(path)
            .map_err(|e| Stop::Usage(format!("--config {}: {e}", path.display())))?;
        ("file", read)
    } else {
        let committed = repo.file_at(base, FILE_NAME);
        let bytes = committed.ok_or_else(|| missing_config(repo, repo_dir, base, head))?;
        ("base", bytes)
    };
    let info = ConfigInfo {
        source: source.to_owned(),
        sha256: sha256(&[&bytes]),
    };
    let text =
        String::from_utf8(bytes).map_err(|_| Stop::Usage("the config is not UTF-8".to_owned()))?;
    Ok((Config::parse(&text)?, info))
}

fn missing_config(
    repo: &Repo,
    repo_dir: &Path,
    base: &str,
    head: &str,
) -> Stop {
    let exists_now = repo.file_at(head, FILE_NAME).is_some() || repo_dir.join(FILE_NAME).is_file();
    let message = if exists_now {
        format!(
            "{FILE_NAME} is not in base commit {base:.12} (saboteur reads the config from base so \
             a change cannot weaken its own rules); pass --config {FILE_NAME} until it is on your \
             main branch"
        )
    } else {
        format!("{FILE_NAME} is not in {base}, pass --config")
    };
    Stop::Usage(message)
}

pub(crate) fn default_cache() -> Result<PathBuf> {
    let set = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    set("XDG_CACHE_HOME")
        .or_else(|| set("HOME").map(|home| home.join(".cache")))
        .map(|dir| dir.join("saboteur"))
        .ok_or_else(|| Stop::Usage("no HOME or XDG_CACHE_HOME, pass --cache-dir".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_config_inside_the_repository_matches_its_relative_path() {
        let repo = Path::new("/work/repo");
        assert!(is_same_repo_file(
            repo,
            "saboteur.toml",
            Path::new("/work/repo/saboteur.toml")
        ));
        assert!(is_same_repo_file(
            repo,
            "sub/custom.toml",
            Path::new("/work/repo/sub/custom.toml")
        ));
        assert!(!is_same_repo_file(
            repo,
            "saboteur.toml",
            Path::new("/tmp/other/saboteur.toml")
        ));
        assert!(!is_same_repo_file(
            repo,
            "other.toml",
            Path::new("/work/repo/saboteur.toml")
        ));
    }

    #[test]
    fn missing_base_config_explains_when_a_new_config_already_exists() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@example.com",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("a.txt"), "1\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-qm", "base"]);
        let base = git(&["rev-parse", "HEAD"]);
        std::fs::write(dir.path().join("a.txt"), "2\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-qm", "head"]);
        let head = git(&["rev-parse", "HEAD"]);
        let repo = Repo::open(dir.path(), Interrupt::default()).unwrap();

        let Err(Stop::Usage(absent)) = read_config(&repo, dir.path(), &base, &head, None) else {
            panic!("expected missing config error");
        };
        assert_eq!(
            absent,
            format!("{FILE_NAME} is not in {base}, pass --config")
        );

        let expected = format!(
            "{FILE_NAME} is not in base commit {base:.12} (saboteur reads the config from base so \
             a change cannot weaken its own rules); pass --config {FILE_NAME} until it is on your \
             main branch"
        );
        std::fs::write(dir.path().join(FILE_NAME), "schema = 1\n").unwrap();
        let Err(Stop::Usage(on_disk)) = read_config(&repo, dir.path(), &base, &head, None) else {
            panic!("expected uncommitted config hint");
        };
        assert_eq!(on_disk, expected);

        git(&["add", FILE_NAME]);
        git(&["commit", "-qm", "add config"]);
        let head_with_config = git(&["rev-parse", "HEAD"]);
        std::fs::remove_file(dir.path().join(FILE_NAME)).unwrap();
        let Err(Stop::Usage(at_head)) =
            read_config(&repo, dir.path(), &base, &head_with_config, None)
        else {
            panic!("expected head config hint");
        };
        assert_eq!(at_head, expected);
    }
}
