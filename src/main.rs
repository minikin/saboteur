//! Mutation testing on a git diff. An external command writes the mutants, the project's own commands judge them.

mod config;
mod engine;
mod evidence;
mod exec;
mod lines;
mod plan;
mod repo;
mod report;
mod rust_lang;
mod stop;
mod verdict;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};

use crate::config::{Config, FILE_NAME};
use crate::engine::{Inputs, Run};
use crate::exec::Interrupt;
use crate::repo::{Repo, sha256};
use crate::report::{ConfigInfo, Report, read_dismissals, write_json};
use crate::stop::{Result, Stop};
use crate::verdict::Verdict;

const GUIDE: &str = include_str!("../docs/agent-guide.md");

/// Exit codes: 0 pass, not applicable or ready. 1 survivors. 2 bad arguments or config. 3 out of time. 4 blocked.
#[derive(Parser)]
#[command(version, about, long_about = None, after_help = "Exit codes: 0 pass, not applicable or ready. 1 survivors. \
    2 bad arguments or config, no report. 3 out of time. 4 blocked.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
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
        /// Mutants, or a whole diff, that a reviewer marked as having nothing to test
        #[arg(long)]
        dismissals: Option<PathBuf>,
    },
    /// Print the guide for coding agents. It needs no network and matches this version
    Guide,
}

#[derive(Args)]
struct Common {
    /// The commit the change starts from. It must be an ancestor of head
    #[arg(long)]
    base: String,
    /// The commit to test
    #[arg(long)]
    head: String,
    /// Where to write the JSON report
    #[arg(long)]
    out: PathBuf,
    #[arg(long, default_value = ".")]
    repo: PathBuf,
    /// Use this config instead of the one committed at base
    #[arg(long)]
    config: Option<PathBuf>,
    /// Private clones and warm builds [default: the user's cache folder]
    #[arg(long, env = "SABOTEUR_CACHE")]
    cache_dir: Option<PathBuf>,
}

fn main() -> ExitCode {
    let (common, plan, dismissals) = match Cli::parse().command {
        Command::Baseline(common) => (common, None, None),
        Command::Check {
            common,
            plan,
            dismissals,
        } => (common, Some(plan), dismissals),
        Command::Guide => return print_guide(),
    };
    let out = common.out.clone();
    // A crash must not leave an older verdict behind.
    if let Err(error) = std::fs::remove_file(&out)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("error: cannot replace {}: {error}", out.display());
        return ExitCode::from(Verdict::Blocked.exit_code());
    }
    match run(common, plan, dismissals.as_deref())
        .and_then(|report| write_json(&out, &report).map(|()| report))
    {
        Ok(report) => {
            println!("{:?}: {}", report.verdict, report.reason);
            ExitCode::from(report.verdict.exit_code())
        },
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

fn print_guide() -> ExitCode {
    let mut stdout = std::io::stdout().lock();
    match stdout
        .write_all(GUIDE.as_bytes())
        .and_then(|()| stdout.flush())
    {
        // A reader such as `head` closes the pipe when it has enough.
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => {
            eprintln!("error: cannot print the guide: {error}");
            ExitCode::from(Verdict::Blocked.exit_code())
        },
        _ => ExitCode::SUCCESS,
    }
}

fn run(
    common: Common,
    plan_path: Option<PathBuf>,
    dismissals: Option<&Path>,
) -> Result<Report> {
    let interrupt = Interrupt::install()?;
    let repo = Repo::open(&common.repo, interrupt.clone())?;
    let base = repo.commit(&common.base)?;
    let head = repo.commit(&common.head)?;
    let commits = repo.distance(&base, &head)?;
    let (config, config_info) = read_config(&repo, &base, common.config.as_deref())?;
    let cache = common.cache_dir.map_or_else(default_cache, Ok)?;
    let inputs = Inputs {
        config,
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
        plan_path,
    };
    let mut report = Run::new(inputs).execute()?;
    report.config = config_info;
    Ok(report)
}

fn read_config(
    repo: &Repo,
    base: &str,
    path: Option<&Path>,
) -> Result<(Config, ConfigInfo)> {
    let (source, bytes) = if let Some(path) = path {
        let read = std::fs::read(path)
            .map_err(|e| Stop::Usage(format!("--config {}: {e}", path.display())))?;
        ("file", read)
    } else {
        let committed = repo.file_at(base, FILE_NAME);
        let missing = || Stop::Usage(format!("{FILE_NAME} is not in {base}, pass --config"));
        ("base", committed.ok_or_else(missing)?)
    };
    let info = ConfigInfo {
        source: source.to_owned(),
        sha256: sha256(&[&bytes]),
    };
    let text =
        String::from_utf8(bytes).map_err(|_| Stop::Usage("the config is not UTF-8".to_owned()))?;
    Ok((Config::parse(&text)?, info))
}

fn default_cache() -> Result<PathBuf> {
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
