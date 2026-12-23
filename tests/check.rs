//! Whole runs against a small shell project, with a scripted generator.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

const BASE: &str = "allow() {\n  return 0\n}\n";
const HEAD: &str = "allow() {\n  # limit is 3\n  [ \"$1\" -lt 3 ]\n}\n";
const TEST: &str = ". ./src/limit.sh\nallow 2 || exit 1\nallow 3 && exit 1\nexit 0\n";

struct Lab {
    dir: TempDir,
}

fn git(
    dir: &Path,
    args: &[&str],
) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn mutant(
    search: &str,
    replace: &str,
) -> Value {
    json!({"file": "src/limit.sh", "search": search, "replace": replace, "rationale": "r"})
}

fn answer(mutants: &[Value]) -> String {
    json!({"schema": 1, "generator": "fake", "mutants": mutants}).to_string()
}

impl Lab {
    /// A repository with a base commit and a head commit that changes the guard.
    fn new() -> Self {
        let lab = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        fs::create_dir_all(lab.repo().join("src")).unwrap();
        git(&lab.repo(), &["init", "-q", "-b", "main"]);
        lab.write("src/limit.sh", BASE);
        lab.write("test.sh", TEST.lines().next().unwrap());
        lab.config("");
        lab.commit();
        lab.write("src/limit.sh", HEAD);
        lab.write("test.sh", TEST);
        lab.commit();
        lab.generator(&answer(&[
            mutant("-lt 3", "-le 3"),
            mutant("-lt 3", "-lt 2"),
        ]));
        lab
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn path(
        &self,
        name: &str,
    ) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(
        &self,
        name: &str,
        text: &str,
    ) {
        fs::write(self.repo().join(name), text).unwrap();
    }

    fn commit(&self) {
        git(&self.repo(), &["add", "-A"]);
        git(&self.repo(), &["commit", "-qm", "c"]);
    }

    fn config(
        &self,
        extra: &str,
    ) {
        let generator = self.path("generator");
        self.write(
            "saboteur.toml",
            &format!(
                r#"schema = 1
ignore = ["test.sh", "saboteur.toml", "*.md"]
[limits]
mutant_floor_secs = 2
max_generator_calls = 3
[generator]
command = ["{}"]
pass_env = ["PATH"]
[[target]]
name = "shell"
include = ["src/*.sh"]
check = ["sh", "-n", "{{file}}"]
check_rejects = "(?i)syntax error"
test = [["sh", "test.sh"]]
evidence = {{ format = "exit-code", killed = [1], no_tests = [4] }}
{extra}
"#,
                generator.display()
            ),
        );
    }

    /// Each call saves its request and its folder listing, then prints the answer.
    fn generator(
        &self,
        answer: &str,
    ) {
        fs::write(self.path("answer"), answer).unwrap();
        let root = self.dir.path().display();
        let script = format!(
            "#!/bin/sh\nls -A >> {root}/seen\ncat > {root}/request\necho call >> {root}/calls\ncat {root}/answer\n"
        );
        fs::write(self.path("generator"), script).unwrap();
        fs::set_permissions(self.path("generator"), fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn calls(&self) -> usize {
        fs::read_to_string(self.path("calls"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn command(
        &self,
        name: &str,
    ) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
        command
            .arg(name)
            .args(["--base", "main~1", "--head", "main", "--repo"])
            .arg(self.repo());
        command
            .arg("--out")
            .arg(self.path("report.json"))
            .arg("--cache-dir")
            .arg(self.path("cache"));
        if name == "check" {
            command.arg("--plan").arg(self.path("plan.json"));
        }
        command
    }

    fn finish(
        &self,
        mut command: Command,
    ) -> (i32, Value) {
        let out = command.output().unwrap();
        let report = fs::read(self.path("report.json")).unwrap_or_default();
        let report = serde_json::from_slice(&report)
            .unwrap_or_else(|_| json!(String::from_utf8_lossy(&out.stderr)));
        (out.status.code().unwrap(), report)
    }

    fn check(&self) -> (i32, Value) {
        self.finish(self.command("check"))
    }

    /// The committed config with one part replaced, as a file for `--config`.
    fn config_with(
        &self,
        from: &str,
        to: &str,
    ) -> PathBuf {
        let text = fs::read_to_string(self.repo().join("saboteur.toml")).unwrap();
        assert!(text.contains(from));
        fs::write(self.path("config.toml"), text.replace(from, to)).unwrap();
        self.path("config.toml")
    }

    fn check_with(
        &self,
        config: &Path,
    ) -> (i32, Value) {
        let mut command = self.command("check");
        command.arg("--config").arg(config);
        self.finish(command)
    }

    fn dismiss(
        &self,
        id: &Value,
    ) -> (i32, Value) {
        let file = json!({"schema": 1, "dismissals": {id.as_str().unwrap(): {"reason": "same", "by": "reviewer"}}});
        fs::write(self.path("d.json"), file.to_string()).unwrap();
        let mut command = self.command("check");
        command.arg("--dismissals").arg(self.path("d.json"));
        self.finish(command)
    }
}

#[test]
fn killed_mutants_pass_and_the_repository_stays_untouched() {
    let lab = Lab::new();
    let state = || {
        (
            git(&lab.repo(), &["for-each-ref"]),
            git(&lab.repo(), &["status", "--porcelain", "--ignored"]),
        )
    };
    let before = state();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("PASS")),
        "{report:#}"
    );
    assert_eq!(report["counts"]["killed"], 2);
    assert_eq!(report["mutants"][0]["line"], 3);
    assert_eq!(report["head"], git(&lab.repo(), &["rev-parse", "main"]));
    assert_eq!(report["commits"], 1);
    assert_eq!(before, state());
    assert_eq!(git(&lab.repo(), &["worktree", "list"]).lines().count(), 1);
}

#[test]
fn the_generator_sees_the_code_but_never_the_tests() {
    let lab = Lab::new();
    lab.check();
    let request = fs::read_to_string(lab.path("request")).unwrap();
    assert!(request.contains("-lt 3") && !request.contains("allow 2"));
    assert_eq!(fs::read_to_string(lab.path("seen")).unwrap(), "");
}

#[test]
fn a_survivor_is_replayed_without_a_call_until_a_test_kills_it() {
    let lab = Lab::new();
    lab.write(
        "test.sh",
        ". ./src/limit.sh\nallow 1 || exit 1\nallow 9 && exit 1\nexit 0\n",
    );
    lab.commit();
    let check = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
        let base = git(&lab.repo(), &["rev-list", "--max-parents=0", "main"]);
        command
            .args(["check", "--base", &base, "--head", "main", "--repo"])
            .arg(lab.repo());
        command
            .arg("--out")
            .arg(lab.path("report.json"))
            .arg("--cache-dir")
            .arg(lab.path("cache"));
        command.arg("--plan").arg(lab.path("plan.json"));
        lab.finish(command)
    };
    let (code, report) = check();
    assert_eq!(
        (code, &report["verdict"], lab.calls()),
        (1, &json!("SURVIVORS"), 1),
        "{report:#}"
    );

    // A comment in the mutated file asks for new mutants, but the survivors stay.
    lab.write("src/limit.sh", &HEAD.replace("limit is 3", "the limit"));
    lab.generator(&answer(&[mutant("\"$1\" -lt 3", "\"$1\" -gt 3")]));
    lab.commit();
    let (code, report) = check();
    assert_eq!((code, lab.calls()), (1, 2), "{report:#}");

    lab.write("test.sh", TEST);
    lab.commit();
    let (code, report) = check();
    assert_eq!((code, lab.calls()), (0, 2), "{report:#}");
    assert_eq!(report["plan"]["plan_reused"], true);
    assert_eq!(report["counts"]["killed"], 3);
}

#[test]
fn a_broken_baseline_blocks_before_the_generator_is_called() {
    let lab = Lab::new();
    lab.write("test.sh", "echo no database >&2; exit 1\n");
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    let (code, report) = lab.check();
    assert_eq!((code, lab.calls()), (4, 0));
    assert_eq!(report["failure"]["stage"], "baseline");
    assert_eq!(report["failure"]["output_tail"], "no database");
}

#[test]
fn an_environment_that_breaks_during_the_run_blocks() {
    let lab = Lab::new();
    let flag = lab.path("runs");
    // The first run is the baseline. Every later one fails, on mutants and on clean code alike.
    lab.write(
        "test.sh",
        &format!(
            "echo x >> {0}\n[ $(wc -l < {0}) -lt 2 ] || exit 1\n",
            flag.display()
        ),
    );
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("baseline")),
        "{report:#}"
    );
}

#[test]
fn an_unlisted_exit_code_is_never_a_kill() {
    let lab = Lab::new();
    lab.write(
        "test.sh",
        ". ./src/limit.sh\nallow 2 || exit 7\nallow 3 && exit 7\nexit 0\n",
    );
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    let (code, report) = lab.check();
    assert_eq!(
        (
            code,
            &report["failure"]["stage"],
            &report["failure"]["exit_code"]
        ),
        (4, &json!("test"), &json!(7))
    );
}

#[test]
fn mutants_that_prove_nothing_are_rejected_and_replaced() {
    let lab = Lab::new();
    lab.generator(&answer(&[
        mutant("allow() {", "deny() {"),
        mutant("nowhere", "x"),
        mutant("-lt 3 ]", "-lt 3 ]  "),
        mutant("-lt 3 ]", "-lt 3 ] )"),
        json!({"file": "../../etc/passwd", "search": "root", "replace": "x"}),
    ]));
    let (code, report) = lab.check();
    let reasons: Vec<_> = report["mutants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["reject_reason"].as_str())
        .collect();
    let wanted = [
        Some("outside_changed_lines"),
        Some("search_not_found"),
        Some("no_runtime_change"),
        None,
        Some("unknown_file"),
    ];
    assert_eq!(reasons[..5], wanted);
    assert_eq!(report["mutants"][3]["status"], "check_failed");
    assert_eq!(
        (code, &report["failure"]["stage"], lab.calls()),
        (4, &json!("too_few_kills"), 3),
        "{report:#}"
    );

    let (code, report) = lab.dismiss(&report["diff_id"]);
    assert_eq!((code, &report["verdict"]), (0, &json!("NOT_APPLICABLE")));
}

#[test]
fn a_dismissed_survivor_no_longer_blocks_but_is_not_a_kill() {
    let lab = Lab::new();
    let both = [
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 2"),
        mutant("\"$1\" -lt 3", "\"$1\" -lt 03"),
    ];
    lab.generator(&answer(&both));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
    let (code, report) = lab.dismiss(&report["mutants"][2]["id"]);
    assert_eq!(
        (
            code,
            &report["counts"]["dismissed"],
            &report["counts"]["killed"]
        ),
        (0, &json!(1), &json!(2))
    );
}

#[test]
fn a_mutant_that_hangs_is_a_timeout() {
    let lab = Lab::new();
    lab.generator(&answer(&[mutant(
        "[ \"$1\" -lt 3 ]",
        "while :; do sleep 1; done",
    )]));
    let started = Instant::now();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["verdict"]),
        (3, &json!("TIMEOUT")),
        "{report:#}"
    );
    assert!(started.elapsed().as_secs() < 15);
}

#[test]
fn code_without_tests_counts_as_open() {
    let lab = Lab::new();
    lab.write("test.sh", "exit 4\n");
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    let (code, report) = lab.check();
    assert_eq!((code, &report["counts"]["no_tests"]), (1, &json!(2)));
}

#[test]
fn a_file_without_a_rule_blocks_and_is_named() {
    let lab = Lab::new();
    lab.write("other.rb", "x\n");
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("uncovered"))
    );
    assert!(report["reason"].as_str().unwrap().contains("other.rb"));
}

#[test]
fn a_change_without_runtime_effect_is_not_applicable() {
    let lab = Lab::new();
    lab.write("notes.md", "x\n");
    lab.write("src/limit.sh", &format!("{HEAD}\n\n"));
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["verdict"], lab.calls()),
        (0, &json!("NOT_APPLICABLE"), 0),
        "{report:#}"
    );
    assert_eq!(report["ignored"].as_array().unwrap().len(), 2);
}

#[test]
fn a_removed_guard_is_tested() {
    let lab = Lab::new();
    lab.write(
        "src/limit.sh",
        "allow() {\n  [ \"$1\" -ge 0 ] || return 1\n  [ \"$1\" -lt 3 ]\n}\n",
    );
    lab.commit();
    lab.write("src/limit.sh", "allow() {\n  [ \"$1\" -lt 3 ]\n}\n");
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["killed"]),
        (0, &json!(2)),
        "{report:#}"
    );
}

#[test]
fn a_bad_generator_blocks() {
    for bad in ["not json", "{\"schema\": 1, \"mutants\": []}", ""] {
        let lab = Lab::new();
        lab.generator(bad);
        let (code, report) = lab.check();
        assert_eq!(
            (code, &report["failure"]["stage"]),
            (4, &json!("generator")),
            "{bad}"
        );
    }
}

#[test]
fn a_change_cannot_loosen_its_own_config() {
    let lab = Lab::new();
    lab.write("saboteur.toml", "schema = 1\n");
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["config"]["source"]),
        (0, &json!("base")),
        "{report:#}"
    );
}

#[test]
fn bad_input_exits_two_and_removes_the_old_report() {
    let lab = Lab::new();
    assert_eq!(lab.check().0, 0);
    let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
    command
        .args(["baseline", "--base", "nope", "--head", "main", "--repo"])
        .arg(lab.repo());
    command.arg("--out").arg(lab.path("report.json"));
    assert_eq!(command.output().unwrap().status.code(), Some(2));
    assert!(!lab.path("report.json").exists());
}

#[test]
fn an_empty_command_exits_two_before_anything_runs() {
    let lab = Lab::new();
    let config = lab.config_with("[\"sh\", \"-n\", \"{file}\"]", "[]");
    let (code, message) = lab.check_with(&config);
    assert_eq!(code, 2);
    assert!(
        message
            .as_str()
            .unwrap()
            .contains("check has an empty command")
    );
    assert_eq!(lab.calls(), 0);
}

#[test]
fn crlf_files_are_mutated_and_a_crashed_run_leaves_nothing_behind() {
    let lab = Lab::new();
    lab.write(".gitattributes", "*.sh -text\n");
    lab.write(
        "src/limit.sh",
        &HEAD
            .replace("\"$1\" -lt 3 ]", "\"$1\" -lt 3 ] #")
            .replace('\n', "\r\n"),
    );
    // `sh` cannot run CRLF, so the test strips it first.
    lab.write("test.sh", "tr -d '\\r' < src/limit.sh > x.sh; . ./x.sh\nallow 2 || exit 1\nallow 3 && exit 1\nexit 0\n");
    lab.config("");
    let config = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    lab.write(
        "saboteur.toml",
        &config.replace("ignore = [", "ignore = [\".gitattributes\", "),
    );
    fs::write(
        lab.path("c.toml"),
        config
            .replace("ignore = [", "ignore = [\".gitattributes\", ")
            .replace("[\"sh\", \"-n\", \"{file}\"]", "[\"true\"]"),
    )
    .unwrap();
    lab.commit();
    let run = || {
        let mut command = lab.command("check");
        command.arg("--config").arg(lab.path("c.toml"));
        lab.finish(command)
    };
    let (code, report) = run();
    assert_eq!(
        (code, &report["counts"]["killed"]),
        (0, &json!(2)),
        "{report:#}"
    );
    let clone = fs::read_dir(lab.path("cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("clone/src/limit.sh");
    fs::write(&clone, "broken (").unwrap();
    fs::write(clone.parent().unwrap().join("../.git/index.lock"), "").unwrap();
    assert_eq!(run().0, 0);
    assert_eq!(
        fs::read(&clone).unwrap(),
        fs::read(lab.repo().join("src/limit.sh")).unwrap()
    );
}

#[test]
fn setup_with_inputs_runs_once_and_baseline_needs_no_generator() {
    let lab = Lab::new();
    let log = lab.path("setups");
    let setup = format!(
        "setup = [{{ run = [\"sh\", \"-c\", \"echo x >> {}\"], inputs = [\"test.sh\"] }}]",
        log.display()
    );
    lab.config(&setup);
    fs::copy(lab.repo().join("saboteur.toml"), lab.path("c.toml")).unwrap();
    for _ in 0..2 {
        let mut command = lab.command("baseline");
        command.arg("--config").arg(lab.path("c.toml"));
        let (code, report) = lab.finish(command);
        assert_eq!(
            (code, &report["verdict"]),
            (0, &json!("READY")),
            "{report:#}"
        );
    }
    assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 1);
    assert_eq!(lab.calls(), 0);
}

#[test]
fn normalize_finds_mutants_and_changes_without_effect() {
    let lab = Lab::new();
    // Drops comments, and fails on text it cannot read.
    let script = "t=$(cat); case $t in *BROKEN*) exit 1;; esac; printf %s \\\"$t\\\" | grep -v '^ *#' || true";
    let config = lab.config_with(
        "name = \"shell\"",
        &format!("name = \"shell\"\nnormalize = [\"sh\", \"-c\", \"{script}\"]"),
    );
    lab.generator(&answer(&[
        mutant("limit is 3", "limit is 4"),
        mutant("-lt 3", "BROKEN"),
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 2"),
    ]));
    let (code, report) = lab.check_with(&config);
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(report["mutants"][0]["reject_reason"], "no_runtime_change");
    assert_eq!(report["mutants"][1]["reject_reason"], "does_not_parse");

    lab.write("src/limit.sh", &HEAD.replace("limit is 3", "the limit"));
    lab.commit();
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("NOT_APPLICABLE")),
        "{report:#}"
    );
}

#[test]
fn a_check_that_fails_for_another_reason_blocks() {
    let lab = Lab::new();
    lab.generator(&answer(&[mutant("-lt 3", "-le 3")]));
    // The check works on clean code and loses its disk when a mutant arrives.
    let check = "grep -q 'lt 3' src/limit.sh || { echo no space left on device; exit 1; }";
    let config = lab.config_with(
        "[\"sh\", \"-n\", \"{file}\"]",
        &format!("[\"sh\", \"-c\", \"{check}\"]"),
    );
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("check")),
        "{report:#}"
    );
    assert_eq!(report["failure"]["output_tail"], "no space left on device");
}

#[test]
fn a_failing_setup_blocks() {
    let lab = Lab::new();
    let config = lab.config_with(
        "name = \"shell\"",
        "name = \"shell\"\nsetup = [{ run = [\"false\"] }]",
    );
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["failure"]["stage"], lab.calls()),
        (4, &json!("baseline"), 0)
    );
    let config = lab.config_with(
        "name = \"shell\"",
        "name = \"shell\"\nsetup = [{ run = [\"true\"], inputs = [\"gone\"] }]",
    );
    assert_eq!(lab.check_with(&config).0, 4);
}

#[test]
fn an_interrupted_run_keeps_the_paid_mutants_and_can_be_repeated() {
    let lab = Lab::new();
    lab.generator(&answer(&[
        mutant("[ \"$1\" -lt 3 ]", "sleep 60"),
        mutant("-lt 3", "-le 3"),
    ]));
    let config = lab.config_with("mutant_floor_secs = 2", "mutant_floor_secs = 60");
    let mut child = lab
        .command("check")
        .arg("--config")
        .arg(&config)
        .spawn()
        .unwrap();
    while !lab.path("plan.json").exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(300));
    Command::new("kill")
        .arg(child.id().to_string())
        .status()
        .unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(4));
    let report: Value =
        serde_json::from_slice(&fs::read(lab.path("report.json")).unwrap()).unwrap();
    assert_eq!(report["failure"]["stage"], "interrupted");
    // The default limit turns the sleeping mutant into a timeout. No new call is needed.
    let (code, _) = lab.check();
    assert_eq!((code, lab.calls()), (3, 1));
}

#[test]
fn two_runs_at_once_take_turns() {
    let lab = Lab::new();
    let start = |n: u8| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
        command
            .args(["check", "--base", "main~1", "--head", "main", "--repo"])
            .arg(lab.repo());
        command
            .arg("--cache-dir")
            .arg(lab.path("cache"))
            .arg("--out")
            .arg(lab.path(&format!("r{n}")));
        command
            .arg("--plan")
            .arg(lab.path(&format!("p{n}")))
            .spawn()
            .unwrap()
    };
    let (mut one, mut two) = (start(1), start(2));
    assert_eq!(
        (one.wait().unwrap().code(), two.wait().unwrap().code()),
        (Some(0), Some(0))
    );
}

#[test]
fn a_blocked_run_remembers_its_survivors() {
    let lab = Lab::new();
    lab.write(
        "test.sh",
        ". ./src/limit.sh\nallow 2 || exit 7\nallow 9 && exit 1\nexit 0\n",
    );
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    let (code, report) = lab.check();
    assert_eq!((code, &report["failure"]["stage"]), (1, &json!("test")));
    let plan: Value = serde_json::from_slice(&fs::read(lab.path("plan.json")).unwrap()).unwrap();
    let mutants = &plan["files"]["src/limit.sh"]["mutants"];
    assert_eq!(
        (&mutants[0]["open"], &mutants[1]["open"]),
        (&json!(true), &json!(false))
    );
}

#[test]
fn changed_test_code_inside_a_rust_file_is_never_mutated() {
    let lab = Lab::new();
    fs::create_dir_all(lab.repo().join("rust")).unwrap();
    lab.write("rust/a.rs", "fn a() -> u8 { 1 }\n");
    let config = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let target = "\n[[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"rust/*.rs\"]\n\
        test = [[\"grep\", \"-q\", \"{ 2 }\", \"{file}\"]]\n\
        evidence = { format = \"exit-code\", killed = [1] }\n";
    lab.write("saboteur.toml", &(config + target));
    lab.commit();
    lab.write(
        "rust/a.rs",
        "fn a() -> u8 { 2 }\n#[cfg(test)]\nmod t { fn z() {} }\n",
    );
    lab.commit();
    let edit = |search: &str, replace: &str| json!({"file": "rust/a.rs", "search": search, "replace": replace});
    lab.generator(&answer(&[
        edit("fn z() {}", "fn y() {}"),
        edit("{ 2 }", "{ 3 }"),
    ]));
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(
        report["mutants"][0]["reject_reason"],
        "outside_changed_lines"
    );
    assert_eq!(report["counts"]["killed"], 1);
    let request = fs::read_to_string(lab.path("request")).unwrap();
    assert!(request.contains("{ 2 }") && !request.contains("fn z"));
}

#[test]
fn setup_runs_again_when_it_has_no_inputs_or_its_environment_changed() {
    let lab = Lab::new();
    let log = lab.path("setups");
    let count = |inputs: &str, env: &str| {
        let setup = format!(
            "name = \"shell\"\nenv = {{ MODE = \"{env}\" }}\n\
             setup = [{{ run = [\"sh\", \"-c\", \"echo x >> {}\"], inputs = [{inputs}] }}]",
            log.display()
        );
        let mut command = lab.command("baseline");
        command
            .arg("--config")
            .arg(lab.config_with("name = \"shell\"", &setup));
        assert_eq!(lab.finish(command).0, 0);
        fs::read_to_string(&log).unwrap().lines().count()
    };
    assert_eq!((count("", "a"), count("", "a")), (1, 2));
    let file = "\"test.sh\"";
    assert_eq!(
        (count(file, "a"), count(file, "a"), count(file, "b")),
        (3, 3, 4)
    );
}

#[test]
fn a_renamed_file_is_read_as_one_deleted_and_one_added() {
    let lab = Lab::new();
    lab.write("notes.md", "one\ntwo\nthree\n");
    lab.write("src/limit.sh", BASE);
    lab.commit();
    git(&lab.repo(), &["mv", "notes.md", "other.md"]);
    lab.write("src/limit.sh", HEAD);
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(report["ignored"].as_array().unwrap().len(), 2);
}

#[test]
fn the_callers_git_environment_and_old_files_do_not_reach_the_clone() {
    let lab = Lab::new();
    let index = lab.path("callers-index");
    let mut command = lab.command("check");
    command.env("GIT_INDEX_FILE", &index);
    assert_eq!(lab.finish(command).0, 0);
    assert!(!index.exists());

    let home = fs::read_dir(lab.path("cache")).unwrap().next().unwrap();
    let junk = home.unwrap().path().join("clone/junk");
    fs::write(&junk, "x").unwrap();
    assert_eq!(lab.check().0, 0);
    assert!(!junk.exists());
}

#[test]
fn the_cache_falls_back_to_home_and_the_report_names_the_config() {
    let lab = Lab::new();
    let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
    command
        .args(["baseline", "--base", "main~1", "--head", "main", "--repo"])
        .arg(lab.repo())
        .arg("--out")
        .arg(lab.path("report.json"))
        .current_dir(lab.dir.path())
        .env("XDG_CACHE_HOME", "")
        .env("HOME", lab.dir.path());
    let (code, report) = lab.finish(command);
    assert_eq!(code, 0, "{report:#}");
    assert!(lab.path(".cache/saboteur").is_dir());
    assert_eq!(report["config"]["sha256"].as_str().unwrap().len(), 64);
}

#[test]
fn only_files_with_mutants_need_a_clean_run_and_a_broken_one_blocks() {
    let lab = Lab::new();
    let log = lab.path("tested");
    for name in ["b", "c"] {
        lab.write(&format!("src/{name}.sh"), "echo 1\n");
    }
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    let script = format!(
        "echo {{file}} >> {}; [ {{file}} != src/c.sh ] || exit 1; sh test.sh",
        log.display()
    );
    let config = lab.config_with(
        "[[\"sh\", \"test.sh\"]]",
        &format!("[[\"sh\", \"-c\", \"{script}\"]]"),
    );
    // Files are tested in order of their path, so src/b.sh is proved first and src/c.sh would fail.
    let (code, report) = lab.check_with(&config);
    assert_eq!(code, 0, "{report:#}");
    assert!(!fs::read_to_string(&log).unwrap().contains("src/c.sh"));

    lab.generator(&answer(&[
        json!({"file": "src/c.sh", "search": "echo 1", "replace": "echo 2"}),
    ]));
    fs::remove_file(lab.path("plan.json")).unwrap();
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("baseline")),
        "{report:#}"
    );
    assert_eq!(report["mutants"], json!([]));

    let mut command = lab.command("baseline");
    command.arg("--config").arg(&config);
    assert_eq!(lab.finish(command).0, 4);
}

#[test]
fn clean_runs_have_their_own_limit_and_take_nothing_from_the_mutants() {
    let lab = Lab::new();
    lab.write("src/z.sh", "echo 1\n");
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    // Clean code is slow and mutants are fast.
    let test = "grep -q -e 'echo 1' -e 'lt 3' {file} && sleep 2 || exit 1";
    let slow = lab.config_with(
        "[[\"sh\", \"test.sh\"]]",
        &format!("[[\"sh\", \"-c\", \"{test}\"]]"),
    );
    let config = fs::read_to_string(&slow).unwrap();
    let with = |limits: &str| {
        fs::write(
            &slow,
            config.replace("[limits]", &format!("[limits]\n{limits}")),
        )
        .unwrap();
        let _ = fs::remove_file(lab.path("plan.json"));
        lab.check_with(&slow)
    };
    let edit = |to: &str| json!({"file": "src/z.sh", "search": "echo 1", "replace": to});
    lab.generator(&answer(&[edit("echo 2"), edit("echo 3")]));
    let (code, report) = with("total_secs = 2");
    assert_eq!((code, &report["counts"]["killed"]), (0, &json!(2)));

    // The second file does not fit in what the first one left.
    let (code, report) = with("baseline_secs = 3");
    assert_eq!(
        (code, &report["failure"]["stage"], &report["mutants"]),
        (4, &json!("baseline"), &json!([])),
        "{report:#}"
    );
}

#[test]
fn a_hanging_mutant_ends_with_the_total_time() {
    let lab = Lab::new();
    lab.generator(&answer(&[mutant("[ \"$1\" -lt 3 ]", "sleep 60")]));
    let config = lab.config_with(
        "mutant_floor_secs = 2",
        "mutant_floor_secs = 50\ntotal_secs = 2",
    );
    let started = Instant::now();
    assert_eq!(lab.check_with(&config).0, 3);
    assert!(started.elapsed().as_secs() < 30);
}

/// Cargo refuses `-p name` when a dependency has the same name as the package under test.
#[test]
fn a_dependency_with_the_same_name_does_not_hide_the_package() {
    let lab = Lab::new();
    for dir in ["krate/src", "old/src"] {
        fs::create_dir_all(lab.repo().join(dir)).unwrap();
    }
    lab.write(
        "krate/Cargo.toml",
        "[package]\nname = \"same\"\nversion = \"0.2.0\"\nedition = \"2021\"\n\
         [dev-dependencies]\nold = { package = \"same\", path = \"../old\" }\n[workspace]\n",
    );
    lab.write(
        "old/Cargo.toml",
        "[package]\nname = \"same\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    lab.write("old/src/lib.rs", "");
    lab.write("krate/src/lib.rs", "pub fn a() -> u8 { 1 }\n");
    lab.write(".gitignore", "target\nCargo.lock\n");
    let config = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let target = "\n[[target]]\nname = \"rust\"\nroot = \"krate\"\nlanguage = \"rust\"\ninclude = [\"src/*.rs\"]\n\
        test = [[\"cargo\", \"test\", \"--quiet\", \"--offline\", \"-p\", \"{package}\", \"--lib\"]]\n\
        evidence = { format = \"exit-code\", killed = [101] }\n";
    lab.write("saboteur.toml", &(config + target));
    lab.commit();
    lab.write(
        "krate/src/lib.rs",
        "pub fn a() -> u8 { 2 }\n#[cfg(test)]\nmod t { #[test] fn z() { assert_eq!(super::a(), 2) } }\n",
    );
    lab.commit();
    lab.generator(&answer(&[
        json!({"file": "krate/src/lib.rs", "search": "{ 2 }", "replace": "{ 3 }"}),
    ]));
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(report["counts"]["killed"], 1);
}
