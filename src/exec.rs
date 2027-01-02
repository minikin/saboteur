//! Child processes with a deadline. Output goes to files, so a detached child that keeps a stream open cannot hang us.

use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::thread::sleep;
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

use crate::stop::{Failure, Result, Stage, internal};

const FIRST_POLL: Duration = Duration::from_micros(250);
const POLL: Duration = Duration::from_millis(15);
const GRACE: Duration = Duration::from_millis(1500);
const TAIL_BYTES: u64 = 4000;

static INHERITED_GIT_ENV: LazyLock<Vec<OsString>> = LazyLock::new(|| {
    std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| name.to_string_lossy().starts_with("GIT_"))
        .collect()
});

/// Set by SIGINT or SIGTERM. Every wait checks it, so no command outlives a cancelled run.
#[derive(Clone, Default)]
pub struct Interrupt {
    own: Arc<AtomicBool>,
    above: Vec<Arc<AtomicBool>>,
}

impl Interrupt {
    pub fn install() -> Result<Self> {
        let flag = Self::default();
        for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
            signal_hook::flag::register(signal, Arc::clone(&flag.own))
                .map_err(|e| internal("signal handler", e))?;
        }
        Ok(flag)
    }

    pub fn is_set(&self) -> bool {
        self.above
            .iter()
            .chain([&self.own])
            .any(|flag| flag.load(Ordering::Relaxed))
    }

    /// Stops with everything above it, and can also be cancelled without stopping anything else.
    pub fn group(&self) -> Self {
        let mut above = self.above.clone();
        above.push(Arc::clone(&self.own));
        Self {
            own: Arc::default(),
            above,
        }
    }

    pub fn cancel(&self) {
        self.own.store(true, Ordering::Relaxed);
    }
}

pub struct Spec<'a> {
    pub argv: &'a [String],
    pub cwd: &'a Path,
    /// `Some` starts from an empty environment.
    pub only_env: Option<&'a [String]>,
    /// Inherited variables that the child does not get.
    pub hide_env: &'a [String],
    pub env: &'a [(String, OsString)],
    pub stdin: Option<&'a [u8]>,
    pub limit: Duration,
}

pub struct Output {
    /// `None` when the process was killed by a signal.
    pub code: Option<i32>,
    pub timed_out: bool,
    pub elapsed: Duration,
    stdout: File,
    stderr: File,
}

impl Output {
    pub fn succeeded(&self) -> bool {
        self.code == Some(0) && !self.timed_out
    }

    pub fn stdout(&mut self) -> Result<Vec<u8>> {
        read_from(&mut self.stdout, 0)
    }

    pub fn text(&mut self) -> Result<String> {
        let mut bytes = read_from(&mut self.stdout, 0)?;
        bytes.push(b'\n');
        bytes.extend(read_from(&mut self.stderr, 0)?);
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn tail(&mut self) -> Result<String> {
        let mut parts = Vec::new();
        for file in [&mut self.stdout, &mut self.stderr] {
            let len = file
                .metadata()
                .map_err(|e| internal("read output", e))?
                .len();
            let bytes = read_from(file, len.saturating_sub(TAIL_BYTES))?;
            let text = String::from_utf8_lossy(&bytes).trim().to_owned();
            if !text.is_empty() {
                parts.push(text);
            }
        }
        Ok(parts.join("\n"))
    }

    pub fn failure(
        &mut self,
        stage: Stage,
        message: &str,
        argv: &[String],
    ) -> Result<Failure> {
        let ending = match (self.timed_out, self.code) {
            (true, _) => format!("timed out after {:.0} s", self.elapsed.as_secs_f64()),
            (_, Some(code)) => format!("exited {code}"),
            (_, None) => "was killed by a signal".to_owned(),
        };
        Ok(Failure {
            stage,
            message: format!("{message}: the command {ending}"),
            command: argv.to_vec(),
            exit_code: self.code,
            output_tail: self.tail()?,
        })
    }
}

fn read_from(
    file: &mut File,
    start: u64,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(start))
        .and_then(|_| file.read_to_end(&mut bytes))
        .map_err(|e| internal("read output", e))?;
    Ok(bytes)
}

fn temp_file() -> Result<File> {
    tempfile::tempfile().map_err(|e| internal("temporary file", e))
}

fn prepare(
    spec: &Spec<'_>,
    program: &str,
    args: &[String],
    stdout: &File,
    stderr: &File,
) -> Result<Command> {
    let share = |file: &File| file.try_clone().map_err(|e| internal("temporary file", e));

    let mut command = Command::new(program);
    command.args(args).current_dir(spec.cwd).process_group(0);
    command.stdout(share(stdout)?).stderr(share(stderr)?);
    match spec.stdin {
        None => command.stdin(Stdio::null()),
        Some(bytes) => {
            let mut file = temp_file()?;
            file.write_all(bytes)
                .and_then(|()| file.seek(SeekFrom::Start(0)))
                .map_err(|e| internal("temporary file", e))?;
            command.stdin(file)
        },
    };
    if let Some(names) = spec.only_env {
        command.env_clear();
        command.envs(
            names
                .iter()
                .filter_map(|n| std::env::var_os(n).map(|v| (n, v))),
        );
    } else {
        // Git exports these inside hooks, and they would point the child at the caller's repository.
        for name in &*INHERITED_GIT_ENV {
            command.env_remove(name);
        }
        for name in spec.hide_env {
            command.env_remove(name);
        }
    }
    command.envs(spec.env.iter().map(|(k, v)| (k, v)));
    Ok(command)
}

pub fn run(
    spec: &Spec<'_>,
    stage: Stage,
    interrupt: &Interrupt,
) -> Result<Output> {
    let Some((program, args)) = spec.argv.split_first() else {
        return Err(Failure::new(stage, "empty command").into());
    };
    let (stdout, stderr) = (temp_file()?, temp_file()?);
    let mut command = prepare(spec, program, args, &stdout, &stderr)?;
    let started = Instant::now();
    let mut child = command.spawn().map_err(|error| {
        let mut failure = Failure::new(stage, format!("cannot start {program:?}: {error}"));
        failure.command = spec.argv.to_vec();
        failure
    })?;
    let mut timed_out = false;
    let mut poll = FIRST_POLL;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| internal("wait", e))? {
            break status;
        }
        if interrupt.is_set() {
            end_group(&mut child)?;
            return Err(Failure::new(Stage::Interrupted, "stopped by a signal").into());
        }
        if started.elapsed() >= spec.limit {
            timed_out = true;
            break end_group(&mut child)?;
        }
        sleep(poll);
        poll = (poll * 2).min(POLL);
    };
    // Helpers the command left behind, such as a dev server, must not reach the next mutant.
    let _ = killpg(group(&child), Signal::SIGKILL);
    Ok(Output {
        code: if status.signal().is_some() {
            None
        } else {
            status.code()
        },
        timed_out,
        elapsed: started.elapsed(),
        stdout,
        stderr,
    })
}

fn group(child: &Child) -> Pid {
    Pid::from_raw(i32::try_from(child.id()).unwrap_or(i32::MAX))
}

fn end_group(child: &mut Child) -> Result<std::process::ExitStatus> {
    let _ = killpg(group(child), Signal::SIGTERM);
    let started = Instant::now();
    while started.elapsed() < GRACE {
        if let Some(status) = child.try_wait().map_err(|e| internal("wait", e))? {
            return Ok(status);
        }
        sleep(POLL);
    }
    let _ = killpg(group(child), Signal::SIGKILL);
    child.wait().map_err(|e| internal("wait", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(
        script: &str,
        limit: Duration,
    ) -> Output {
        let argv = ["sh", "-c", script].map(str::to_owned);
        let spec = Spec {
            argv: &argv,
            cwd: Path::new("/"),
            only_env: None,
            hide_env: &[],
            env: &[],
            stdin: Some(b"in"),
            limit,
        };
        run(&spec, Stage::Test, &Interrupt::default()).unwrap()
    }

    #[test]
    fn a_cancelled_group_does_not_stop_the_run() {
        let run = Interrupt::default();
        let (group, other) = (run.group(), run.group().group());
        group.cancel();
        assert!(group.is_set() && !run.is_set() && !other.is_set());
        run.cancel();
        assert!(other.is_set());
    }

    #[test]
    fn output_and_exit_code_are_captured() {
        let mut out = sh("cat; echo err >&2; exit 7", Duration::from_secs(5));
        assert_eq!((out.code, out.timed_out), (Some(7), false));
        assert_eq!(out.stdout().unwrap(), b"in");
        assert!(out.text().unwrap().contains("err"));
    }

    #[test]
    fn explicit_git_env_is_applied_after_inherited_vars_are_cleared() {
        let script = "printf '%s' \"$GIT_INDEX_FILE\"";
        let argv = ["sh", "-c", script].map(str::to_owned);
        let env = [("GIT_INDEX_FILE".to_owned(), OsString::from("/tmp/idx"))];
        let spec = Spec {
            argv: &argv,
            cwd: Path::new("/"),
            only_env: None,
            hide_env: &[],
            env: &env,
            stdin: None,
            limit: Duration::from_secs(5),
        };
        let mut out = run(&spec, Stage::Test, &Interrupt::default()).unwrap();
        assert_eq!(out.stdout().unwrap(), b"/tmp/idx");
    }

    #[test]
    fn a_detached_child_that_keeps_the_streams_cannot_hang_the_run() {
        let started = Instant::now();
        // macOS has no `setsid` command, and Perl is on both systems.
        let script =
            "perl -MPOSIX -e '$| = 1; setsid() > 0 or die; print q(detached); sleep 20' & sleep 1";
        let mut out = sh(script, Duration::from_secs(10));
        assert!(out.succeeded());
        assert_eq!(out.stdout().unwrap(), b"detached");
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn a_deadline_ends_the_whole_group_even_when_term_is_ignored() {
        let started = Instant::now();
        let out = sh(
            "trap '' TERM; sleep 30 & wait; sleep 30",
            Duration::from_millis(200),
        );
        assert!(out.timed_out);
        assert!(started.elapsed() < Duration::from_secs(25));
    }

    #[test]
    fn a_command_that_exits_cleanly_at_its_deadline_has_not_succeeded() {
        // A slow machine needs more time before the trap is set. Without it the signal ends the shell, and there is no code.
        let out = [300, 3_000, 15_000]
            .map(Duration::from_millis)
            .into_iter()
            .map(|limit| sh("trap 'exit 0' TERM; sleep 30 & wait", limit))
            .find(|out| out.code.is_some())
            .unwrap();
        assert_eq!((out.code, out.timed_out), (Some(0), true));
        assert!(!out.succeeded());
    }

    #[test]
    fn helpers_left_behind_end_with_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("alive");
        let script = format!("(sleep 1; echo > '{}') &", marker.display());
        assert!(sh(&script, Duration::from_secs(10)).succeeded());
        sleep(Duration::from_millis(1500));
        assert!(!marker.exists());
    }
}
