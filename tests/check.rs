//! Whole runs against a small shell project, with a scripted generator.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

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
            "-c",
            "tag.gpgsign=false",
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

    /// Make the files part of the head commit.
    fn change(
        &self,
        files: &[(&str, &str)],
    ) {
        for (name, text) in files {
            self.write(name, text);
        }
        git(&self.repo(), &["add", "-A"]);
        git(&self.repo(), &["commit", "-q", "--amend", "-m", "c"]);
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
        if name != "baseline" {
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

/// A command that hangs, and leaves a file if anyone waits for its end. A clock would depend on the speed of the machine.
fn hang(lab: &Lab) -> String {
    format!("sleep 60; : > {}", lab.path("waited").display())
}

fn nobody_waited(lab: &Lab) -> bool {
    !lab.path("waited").exists()
}

/// For a time limit in which the mutants must fit. A slow machine needs a longer one, so it grows until the run succeeds.
/// The caller makes the clean code slower than any of these limits, so a fault fails with all of them.
fn succeeds_with_a_limit(run: impl Fn(u64) -> (i32, Value)) -> Value {
    let (mut code, mut report) = run(2);
    for seconds in [10, 40] {
        if code != 0 {
            (code, report) = run(seconds);
        }
    }
    assert_eq!(code, 0, "{report:#}");
    report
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
    assert_eq!(report["plan"]["plan_reused"], false);

    lab.write("test.sh", TEST);
    lab.commit();
    let (code, report) = check();
    assert_eq!((code, lab.calls()), (0, 2), "{report:#}");
    assert_eq!(report["plan"]["plan_reused"], true);
    assert_eq!(report["counts"]["killed"], 3);
}

#[test]
fn a_broken_baseline_stops_the_generator() {
    let lab = Lab::new();
    lab.write("test.sh", "echo no database >&2; exit 1\n");
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    fs::write(
        lab.path("generator"),
        format!("#!/bin/sh\n{}\n", hang(&lab)),
    )
    .unwrap();
    let (code, report) = lab.check();
    assert_eq!(code, 4);
    assert_eq!(report["failure"]["stage"], "baseline", "{report:#}");
    assert_eq!(report["failure"]["output_tail"], "no database");
    assert!(nobody_waited(&lab));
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
    // The dismissal ends when the file changes, and the survivor comes back.
    lab.change(&[("src/limit.sh", &HEAD.replace("limit is 3", "the limit"))]);
    lab.generator(&answer(&both[..2]));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

#[test]
fn a_mutant_that_hangs_is_a_timeout() {
    let lab = Lab::new();
    lab.generator(&answer(&[mutant("[ \"$1\" -lt 3 ]", &hang(&lab))]));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["verdict"]),
        (3, &json!("TIMEOUT")),
        "{report:#}"
    );
    assert!(nobody_waited(&lab));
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
    let text = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let command = "test = [[\"sh\", \"test.sh\"]]";
    let normalize = format!("{command}\nnormalize = [\"sed\", \"/^$/d\"]");
    lab.write("saboteur.toml", &text.replace(command, &normalize));
    lab.commit();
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
    let newer = answer(&[mutant("-lt 3", "-le 3")]).replace("\"schema\":1", "\"schema\":2");
    for bad in ["not json", "{\"schema\": 1, \"mutants\": []}", "", &newer] {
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

/// Run `check` with three variables in the environment, and return what the commands of the target saw.
fn env_seen_by_target(
    lab: &Lab,
    generator: &str,
) -> BTreeSet<String> {
    let seen = lab.path("env");
    let note = format!(
        "echo [$MY_API_KEY][$MY_LOGIN][$OTHER_TOKEN] >> {}",
        seen.display()
    );
    let text = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let text = text
        .replace("pass_env = [\"PATH\"]", generator)
        .replace(
            "check = [\"sh\", \"-n\", \"{file}\"]",
            &format!(
                "setup = [{{ run = [\"sh\", \"-c\", \"{note}\"] }}]\nnormalize = [\"sh\", \"-c\", \"{note}; cat\"]\n\
                 check = [\"sh\", \"-c\", \"{note}\"]"
            ),
        )
        .replace(
            "test = [[\"sh\", \"test.sh\"]]",
            &format!("test = [[\"sh\", \"-c\", \"{note}; sh test.sh\"]]"),
        );
    fs::write(lab.path("config.toml"), text).unwrap();
    let mut command = lab.command("check");
    command.arg("--config").arg(lab.path("config.toml"));
    for name in ["MY_API_KEY", "MY_LOGIN", "OTHER_TOKEN"] {
        command.env(name, "1");
    }
    let (code, report) = lab.finish(command);
    assert_eq!(code, 0, "{report:#}");
    let seen = fs::read_to_string(seen).unwrap();
    seen.lines().map(str::to_owned).collect()
}

#[test]
fn the_commands_of_a_target_do_not_see_the_key_of_the_generator() {
    let lab = Lab::new();
    let script = fs::read_to_string(lab.path("generator")).unwrap();
    let needs_key = "#!/bin/sh\n[ \"$MY_API_KEY\" = 1 ] || exit 1\n";
    fs::write(
        lab.path("generator"),
        script.replace("#!/bin/sh\n", needs_key),
    )
    .unwrap();
    let seen = env_seen_by_target(&lab, "pass_env = [\"PATH\", \"MY_API_KEY\", \"MY_LOGIN\"]");
    assert_eq!(seen, BTreeSet::from(["[][1][1]".to_owned()]));
}

#[test]
fn hide_env_names_every_variable_that_the_target_does_not_see() {
    let lab = Lab::new();
    let generator =
        "pass_env = [\"PATH\", \"MY_API_KEY\"]\nhide_env = [\"MY_LOGIN\", \"OTHER_TOKEN\"]";
    let seen = env_seen_by_target(&lab, generator);
    assert_eq!(seen, BTreeSet::from(["[1][][]".to_owned()]));
}

#[test]
fn setup_runs_again_when_other_variables_are_hidden() {
    let lab = Lab::new();
    let runs = lab.path("runs");
    let text = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let text = format!(
        "{text}setup = [{{ run = [\"sh\", \"-c\", \"echo run >> {}\"], inputs = [\"test.sh\"] }}]\n",
        runs.display()
    );
    let count = |hide: &str| {
        let config = text.replace("[generator]", &format!("[generator]\nhide_env = {hide}"));
        fs::write(lab.path("config.toml"), config).unwrap();
        let mut command = lab.command("baseline");
        command.arg("--config").arg(lab.path("config.toml"));
        let (code, report) = lab.finish(command);
        assert_eq!(code, 0, "{report:#}");
        fs::read_to_string(&runs).unwrap().lines().count()
    };
    assert_eq!(count("[]"), 1);
    assert_eq!(count("[]"), 1);
    assert_eq!(count("[\"MY_API_KEY\"]"), 2);
    assert_eq!(count("[\"MY_API_KEY\"]"), 2);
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
    assert_eq!(report["counts"]["unclear"], 1);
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
        (&json!(true), &json!(true))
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
        .env_remove("SABOTEUR_CACHE")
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
    let with = |limits: &str, seconds: u64| {
        let command =
            format!("grep -q -e 'echo 1' -e 'lt 3' {{file}} && sleep {seconds} || exit 1");
        let config = lab.config_with(
            "[[\"sh\", \"test.sh\"]]",
            &format!("[[\"sh\", \"-c\", \"{command}\"]]"),
        );
        let text = fs::read_to_string(&config).unwrap();
        let limits = format!("[limits]\n{limits}");
        fs::write(&config, text.replace("[limits]", &limits)).unwrap();
        let _ = fs::remove_file(lab.path("plan.json"));
        lab.check_with(&config)
    };
    let edit = |to: &str| json!({"file": "src/z.sh", "search": "echo 1", "replace": to});
    lab.generator(&answer(&[edit("echo 2"), edit("echo 3")]));
    let report = succeeds_with_a_limit(|limit| with(&format!("total_secs = {limit}"), limit));
    assert_eq!(report["counts"]["killed"], 2);

    // The second file does not fit in what the first one left.
    let (code, report) = with("baseline_secs = 3", 2);
    assert_eq!(
        (code, &report["failure"]["stage"], &report["mutants"]),
        (4, &json!("baseline"), &json!([])),
        "{report:#}"
    );
}

#[test]
fn a_hanging_mutant_ends_with_the_total_time() {
    let lab = Lab::new();
    lab.generator(&answer(&[mutant("[ \"$1\" -lt 3 ]", &hang(&lab))]));
    let config = lab.config_with(
        "mutant_floor_secs = 2",
        "mutant_floor_secs = 120\ntotal_secs = 2",
    );
    let (code, report) = lab.check_with(&config);
    assert_eq!(code, 3, "{report:#}");
    assert_eq!(report["failure"]["stage"], "budget", "{report:#}");
    assert!(nobody_waited(&lab));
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
        test = [[\"cargo\", \"test\", \"--quiet\", \"--offline\", \"-p\", \"{package}\", \"--lib\"], \
        [\"sh\", \"-c\", \"case '{module}' in *odule*) exit 101;; esac\"]]\n\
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

/// The committed config with `tests`, which `advise` needs.
fn with_tests(
    lab: &Lab,
    tests: &str,
) -> PathBuf {
    lab.config_with(
        "name = \"shell\"",
        &format!("name = \"shell\"\ntests = [{tests}]"),
    )
}

fn advise(
    lab: &Lab,
    config: &Path,
) -> (i32, Value) {
    let mut command = lab.command("advise");
    command.arg("--config").arg(config);
    lab.finish(command)
}

#[test]
fn advice_is_written_with_the_tests_and_closed_gaps_are_replayed() {
    let lab = Lab::new();
    let config = with_tests(&lab, "\"*.sh\"]\nprompt_hints = [\"Mind the limit\"");
    let full = fs::read_to_string(lab.repo().join("test.sh")).unwrap();
    lab.write("test.sh", ". ./src/limit.sh\nallow 9 && exit 1\nexit 0\n");
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);

    let mut command = lab.command("advise");
    let out = command.arg("--config").arg(&config).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.starts_with("GAPS: the tests missed 2 of 2 mutant(s)"));
    assert!(text.contains("src/limit.sh:3: survived\n  r\n  - -lt 3\n  + -le 3\n"));
    let report: Value =
        serde_json::from_slice(&fs::read(lab.path("report.json")).unwrap()).unwrap();
    assert_eq!(report["verdict"], "GAPS");
    assert_eq!(report["tests"]["shown"], json!(["test.sh"]));
    let request = fs::read_to_string(lab.path("request")).unwrap();
    assert!(request.contains("allow 9") && !request.contains("hidden from you"));
    assert!(request.contains("Mind the limit"));
    // The generator still cannot look around on its own.
    assert_eq!(fs::read_to_string(lab.path("seen")).unwrap(), "");

    lab.write("test.sh", &full);
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    let (code, report) = advise(&lab, &config);
    assert_eq!(
        (code, &report["verdict"], lab.calls()),
        (0, &json!("NO_GAPS_FOUND"), 1),
        "{report:#}"
    );
}

#[test]
fn advice_never_counts_in_a_check() {
    let lab = Lab::new();
    // The name of the generator is optional, so the plan must be told apart without it.
    let nameless = answer(&[mutant("-lt 3", "-le 3"), mutant("-lt 3", "-lt 2")]);
    lab.generator(&nameless.replace("\"generator\":\"fake\",", ""));
    let config = with_tests(&lab, "\"*.sh\"");
    for (first, second) in [("advise", "check"), ("check", "advise")] {
        let _ = fs::remove_file(lab.path("plan.json"));
        let run = |name: &str| {
            let mut command = lab.command(name);
            command.arg("--config").arg(&config);
            lab.finish(command)
        };
        assert_eq!(run(first).0, 0);
        let plan = fs::read(lab.path("plan.json")).unwrap();
        let (code, message) = run(second);
        assert_eq!(code, 2, "{message}");
        assert!(
            message
                .as_str()
                .unwrap()
                .contains("made by the other command")
        );
        assert_eq!(fs::read(lab.path("plan.json")).unwrap(), plan);
        assert!(!lab.path("report.json").exists());
    }
}

#[test]
fn advise_needs_test_files_to_show() {
    let lab = Lab::new();
    let (code, message) = lab.finish(lab.command("advise"));
    assert_eq!(code, 2);
    assert!(
        message
            .as_str()
            .unwrap()
            .contains("needs `tests` in target \"shell\"")
    );

    let (code, report) = advise(&lab, &with_tests(&lab, "\"spec/**\""));
    assert_eq!(
        (code, &report["failure"]["stage"], lab.calls()),
        (4, &json!("no_test_files"), 0),
        "{report:#}"
    );
}

#[test]
fn advice_from_a_run_that_proves_nothing_is_blocked() {
    let lab = Lab::new();
    let config = with_tests(&lab, "\"*.sh\"");
    lab.generator(&answer(&[mutant("nowhere", "x")]));
    let (code, report) = advise(&lab, &config);
    assert_eq!(
        (code, &report["failure"]["stage"], lab.calls()),
        (4, &json!("too_few_kills"), 1)
    );

    lab.write("test.sh", "exit 1\n");
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    let (code, report) = advise(&lab, &config);
    assert_eq!((code, &report["failure"]["stage"]), (4, &json!("baseline")));
}

#[test]
fn advise_shows_the_tests_inside_a_changed_rust_file() {
    let lab = Lab::new();
    lab.write("src/a.rs", "fn a() -> u8 { 1 }\n");
    lab.commit();
    lab.write(
        "src/a.rs",
        "fn a() -> u8 { 2 }\n#[cfg(test)]\nmod t { fn inner() {} }\n",
    );
    lab.commit();
    lab.generator(&answer(&[
        json!({"file": "src/a.rs", "search": "{ 2 }", "replace": "{ 3 }"}),
    ]));
    let config = lab.config_with(
        "name = \"shell\"\ninclude = [\"src/*.sh\"]",
        "name = \"rust\"\nlanguage = \"rust\"\ntests = []\ninclude = [\"src/*.rs\"]",
    );
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, text.replace("\"-n\", ", "\"-c\", \"true\", ")).unwrap();
    let (code, report) = advise(&lab, &config);
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("GAPS")),
        "{report:#}"
    );
    let request = fs::read_to_string(lab.path("request")).unwrap();
    let (code, tests) = request.split_once("EXISTING TESTS").unwrap();
    assert!(!code.contains("fn inner") && tests.contains("fn inner"));
}

/// Four edits of the guard. Two are killed and two survive.
fn four_mutants() -> String {
    answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 03"),
        mutant("-lt 3", "-lt 2"),
        mutant("-lt 3", "-lt 003"),
    ])
}

fn with_jobs(
    lab: &Lab,
    name: &str,
    jobs: &str,
) -> (i32, Value) {
    let mut command = lab.command(name);
    command.args(["--jobs", jobs]);
    lab.finish(command)
}

fn use_test(
    lab: &Lab,
    text: &str,
) {
    lab.write("test.sh", text);
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
}

#[test]
fn parallel_runs_give_the_same_report_in_the_same_order() {
    let lab = Lab::new();
    lab.generator(&four_mutants());
    let statuses = |jobs: &str| {
        let _ = fs::remove_file(lab.path("plan.json"));
        let (code, report) = with_jobs(&lab, "check", jobs);
        assert_eq!(code, 1, "{report:#}");
        let list = report["mutants"].as_array().unwrap().iter();
        list.map(|m| (m["replace"].clone(), m["status"].clone()))
            .collect::<Vec<_>>()
    };
    let alone = statuses("1");
    let wanted = ["killed", "survived", "killed", "survived"];
    assert!(alone.iter().zip(wanted).all(|((_, status), w)| status == w));
    assert_eq!(statuses("3"), alone);
    assert_eq!(with_jobs(&lab, "check", "0").0, 2);
    assert_eq!(with_jobs(&lab, "check", "65").0, 2);
}

#[test]
fn parallel_mutants_really_run_at_the_same_time() {
    let lab = Lab::new();
    let meet = lab.path("meet");
    // A mutant waits until a second one has started. One at a time, this never happens.
    let script = format!(
        "grep -q -e '-lt 3 ' src/limit.sh && exit 0\nmkdir -p {0}; : > {0}/$$\n\
         for i in $(seq 150); do [ $(ls {0} | wc -l) -ge 2 ] && exit 1; sleep 0.2; done\nexit 0\n",
        meet.display()
    );
    use_test(&lab, &script);
    let config = lab.config_with("mutant_floor_secs = 2", "mutant_floor_secs = 60");
    let mut command = lab.command("check");
    command.args(["--jobs", "2", "--config"]).arg(&config);
    let (code, report) = lab.finish(command);
    assert_eq!(
        (code, &report["counts"]["killed"]),
        (0, &json!(2)),
        "{report:#}"
    );
}

/// A script that fails when two copies of it run at the same time. Copies only count each other, because `mkdir` of
/// Ubuntu 26.04 can succeed in both.
fn clash(lab: &Lab) -> String {
    let script = "cd {dir}/clash\n: > copies/$$\necho >> runs\n\
        tries=1; [ $(wc -l < runs) -gt $(cat alone) ] && tries=600\n\
        while [ $tries -gt 0 ]; do\n\
        [ $(ls copies | wc -l) -ge 2 ] && { echo syntax error; exit 1; }\n\
        sleep 0.1; tries=$((tries - 1))\ndone\nrm copies/$$\n";
    let path = lab.path("clash.sh");
    let dir = lab.dir.path().display().to_string();
    fs::write(&path, script.replace("{dir}", &dir)).unwrap();
    path.display().to_string()
}

/// Start to count again. The first copies run alone, and each later one waits up to a minute for its neighbour. A number
/// that is too low only costs time, but one that is too high lets two copies miss each other.
fn first_alone(
    lab: &Lab,
    copies: usize,
) {
    let dir = lab.path("clash");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("copies")).unwrap();
    fs::write(dir.join("alone"), copies.to_string()).unwrap();
}

#[test]
fn tests_that_break_each_other_never_pass() {
    let lab = Lab::new();
    // Any second copy fails, on clean code and on mutants alike.
    use_test(&lab, &format!("sh {}\n", clash(&lab)));
    first_alone(&lab, 1000);
    assert_eq!(with_jobs(&lab, "check", "1").0, 1);
    for name in ["check", "baseline"] {
        first_alone(&lab, 1);
        let (code, report) = with_jobs(&lab, name, "2");
        assert_eq!(
            (code, &report["failure"]["stage"]),
            (4, &json!("baseline")),
            "{report:#}"
        );
        assert!(report["reason"].as_str().unwrap().contains("--jobs 1"));
    }
}

#[test]
fn parallel_jobs_have_their_own_temporary_and_build_folders() {
    let lab = Lab::new();
    let log = lab.path("folders");
    let script = format!(
        "echo \"${{TMPDIR:-none}} ${{CARGO_TARGET_DIR:-none}} $CARGO_BUILD_BUILD_DIR\" >> {}\n\
         mkdir \"${{TMPDIR:-/tmp}}/fixed-name\" || exit 1\nsleep 0.3\nrmdir \"$TMPDIR/fixed-name\"\nexit 0\n",
        log.display()
    );
    use_test(&lab, &script);
    let config = lab.config_with(
        "name = \"shell\"",
        "name = \"shell\"\nlanguage = \"rust\"\nenv = { TMPDIR = \"/nowhere\" }",
    );
    lab.write("src/a.rs", "fn a() {}\n");
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-qm", "c"]);
    lab.write("src/a.rs", "fn a() { b() }\n");
    lab.commit();
    let text = fs::read_to_string(&config).unwrap();
    let text = text
        .replace("src/*.sh", "src/*.rs")
        .replace("\"-n\", ", "\"-c\", \"true\", ");
    fs::write(&config, text).unwrap();
    let mut command = lab.command("baseline");
    command.args(["--jobs", "2", "--config"]).arg(&config);
    command.env("CARGO_TARGET_DIR", "/one/for/all");
    let (code, report) = lab.finish(command);
    assert_eq!(code, 0, "{report:#}");
    let lines: Vec<Vec<String>> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|l| l.split(' ').map(str::to_owned).collect())
        .collect();
    for column in 0..3 {
        let mut values: Vec<_> = lines.iter().map(|l| &l[column]).collect();
        values.sort();
        values.dedup();
        assert_eq!(values.len(), 2, "{lines:?}");
    }
    assert!(!lines.concat().contains(&"/one/for/all".to_owned()));
}

#[test]
fn a_target_that_is_not_rust_keeps_its_own_cargo_folder() {
    let lab = Lab::new();
    use_test(&lab, "[ \"$CARGO_TARGET_DIR\" = mine ]\n");
    let config = lab.config_with(
        "name = \"shell\"",
        "name = \"shell\"\nenv = { CARGO_TARGET_DIR = \"mine\" }",
    );
    let mut command = lab.command("baseline");
    command.args(["--jobs", "2", "--config"]).arg(&config);
    let (code, report) = lab.finish(command);
    assert_eq!(code, 0, "{report:#}");
}

#[test]
fn a_failure_in_one_job_stops_the_others() {
    let lab = Lab::new();
    let (flag, hangs) = (lab.path("broken"), lab.path("hangs"));
    let test = format!("[ ! -e {} ] || exit 1\n{TEST}", flag.display());
    lab.change(&[("test.sh", &test)]);
    // While the first mutant hangs, the second one breaks the machine for good. The clean run after it notices.
    let first = format!(": > {}; {}", hangs.display(), hang(&lab));
    let second = format!(
        "while [ ! -e {} ]; do sleep 0.1; done; : > {}; exit 7",
        hangs.display(),
        flag.display()
    );
    lab.generator(&answer(&[
        mutant("[ \"$1\" -lt 3 ]", &first),
        mutant("[ \"$1\" -lt 3 ]", &second),
    ]));
    let config = lab.config_with("mutant_floor_secs = 2", "mutant_floor_secs = 120");
    let mut command = lab.command("check");
    command.args(["--jobs", "2", "--config"]).arg(&config);
    let (code, report) = lab.finish(command);
    assert_eq!(
        (
            code,
            &report["failure"]["stage"],
            &report["failure"]["exit_code"]
        ),
        (4, &json!("baseline"), &json!(1)),
        "{report:#}"
    );
    assert!(nobody_waited(&lab));
}

#[test]
fn an_environment_that_breaks_during_a_parallel_run_blocks() {
    let lab = Lab::new();
    let flag = lab.path("broken");
    // The first mutant breaks the machine for good, so everything after it looks killed.
    use_test(
        &lab,
        &format!(
            "[ ! -e {0} ] || exit 1\ngrep -q -e '-lt 3 ' src/limit.sh || : > {0}\n[ ! -e {0} ]\n",
            flag.display()
        ),
    );
    let (code, report) = with_jobs(&lab, "check", "2");
    assert_eq!(
        (code, &report["verdict"]),
        (4, &json!("BLOCKED")),
        "{report:#}"
    );
}

/// Two changed files that do not fit in one request.
fn two_requests(lab: &Lab) -> PathBuf {
    lab.write("src/z.sh", "echo 1\n");
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    lab.config_with("[limits]", "[limits]\nprompt_bytes = 170")
}

#[test]
fn a_large_change_asks_the_generator_several_times_at_once() {
    let lab = Lab::new();
    let config = two_requests(&lab);
    let root = lab.dir.path().display();
    // Each call waits for the other one, then answers for its own file.
    let script = format!(
        "#!/bin/sh\nfile=limit; from='-lt 3'; to='-lt 2'\n\
         grep -q 'FILE src/z.sh' && {{ file=z; from='echo 1'; to='exit 1'; }}\n: > {root}/call-$file\n\
         for i in $(seq 100); do [ -e {root}/call-z ] && [ -e {root}/call-limit ] && break; sleep 0.3; done\n\
         [ $i -lt 100 ] || exit 1\n\
         echo '{{\"schema\":1,\"mutants\":[{{\"file\":\"src/'$file'.sh\",\"search\":\"'$from'\",\"replace\":\"'$to'\"}}]}}'\n"
    );
    fs::write(lab.path("generator"), script).unwrap();
    let (_, report) = lab.check_with(&config);
    let files: Vec<_> = report["mutants"].as_array().unwrap()[..2]
        .iter()
        .map(|m| m["file"].as_str().unwrap())
        .collect();
    assert_eq!(files, ["src/limit.sh", "src/z.sh"], "{report:#}");
}

#[test]
fn the_other_clones_are_built_while_the_generator_works() {
    let lab = Lab::new();
    let root = lab.dir.path().display();
    let script = format!(
        "#!/bin/sh\nfor i in $(seq 100); do ls {root}/cache/*/clone-1/src/limit.sh && break; sleep 0.3; done \
         > {root}/found 2>/dev/null\ncat {root}/answer\n"
    );
    fs::write(lab.path("generator"), script).unwrap();
    assert_eq!(with_jobs(&lab, "check", "2").0, 0);
    assert!(
        fs::read_to_string(lab.path("found"))
            .unwrap()
            .contains("clone-1")
    );
    // Two mutants cannot keep more than two clones busy, however many jobs are allowed.
    assert_eq!(with_jobs(&lab, "check", "64").0, 0);
    let home = fs::read_dir(lab.path("cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert!(!home.path().join("clone-2").exists());
}

#[test]
fn a_run_that_waited_for_another_one_keeps_its_survivor() {
    let lab = Lab::new();
    use_test(
        &lab,
        ". ./src/limit.sh\nsleep 1\nallow 1 || exit 1\nallow 9 && exit 1\nexit 0\n",
    );
    lab.generator(&answer(&[mutant("-lt 3", "-le 3")]));
    let mut one = lab.command("check").spawn().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let mut two = lab.command("check").spawn().unwrap();
    // The first answer is read when the plan is there.
    while !lab.path("plan.json").exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    // The second run would get only mutants that die.
    let easy = [mutant("-lt 3", "-lt 1"), mutant("-lt 3", "-gt 3")];
    fs::write(lab.path("answer"), answer(&easy)).unwrap();
    assert_eq!(one.wait().unwrap().code(), Some(1));
    assert_eq!(two.wait().unwrap().code(), Some(1));
    let plan = fs::read_to_string(lab.path("plan.json")).unwrap();
    assert!(plan.contains("-le 3"));
}

#[test]
fn an_error_while_screening_keeps_the_survivor_before_it() {
    let lab = Lab::new();
    lab.generator(&answer(&[
        mutant("-lt 3", "-lt 03"),
        mutant("-lt 3", "-lt 999"),
    ]));
    let normalize = "name = \"shell\"\n\
        normalize = [\"sh\", \"-c\", 't=$(cat); case $t in *999*) kill -9 $$;; esac; echo \"$t\"']";
    let (code, report) = lab.check_with(&lab.config_with("name = \"shell\"", normalize));
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
    assert_eq!(report["failure"]["stage"], "baseline");
}

#[test]
fn a_setup_that_fills_the_build_folder_runs_again_for_another_folder() {
    let lab = Lab::new();
    lab.write("src/a.rs", "fn a() {}\n");
    lab.commit();
    lab.write("src/a.rs", "fn a() { b() }\n");
    lab.commit();
    let config = lab.config_with(
        "name = \"shell\"\ninclude = [\"src/*.sh\"]",
        "name = \"rust\"\nlanguage = \"rust\"\ninclude = [\"src/*.rs\"]\n\
         setup = [{ run = [\"sh\", \"-c\", \"mkdir -p ${CARGO_TARGET_DIR:-x} && touch ${CARGO_TARGET_DIR:-x}/made\"], \
         inputs = [\"test.sh\"] }]",
    );
    let text = fs::read_to_string(&config).unwrap();
    let text = text
        .replace("[\"sh\", \"-n\", \"{file}\"]", "[\"true\"]")
        .replace(
            "[\"sh\", \"test.sh\"]",
            "[\"sh\", \"-c\", \"test -e ${CARGO_TARGET_DIR:-x}/made || test ! $CARGO_TARGET_DIR\"]",
        );
    fs::write(&config, text).unwrap();
    for jobs in ["1", "2", "2", "1"] {
        let mut command = lab.command("baseline");
        command.args(["--jobs", jobs, "--config"]).arg(&config);
        let (code, report) = lab.finish(command);
        assert_eq!(code, 0, "{jobs}: {report:#}");
    }
}

#[test]
fn advice_does_not_hide_a_mutant_that_ran_out_of_time() {
    let lab = Lab::new();
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("[ \"$1\" -lt 3 ]", "sleep 60"),
    ]));
    let (code, report) = advise(&lab, &with_tests(&lab, "\"*.sh\""));
    assert_eq!(
        (code, &report["verdict"]),
        (4, &json!("BLOCKED")),
        "{report:#}"
    );
    assert!(
        report["reason"]
            .as_str()
            .unwrap()
            .contains("1 mutant(s) ran out of time")
    );
}

#[test]
fn a_reader_that_closes_the_pipe_does_not_change_the_result() {
    let lab = Lab::new();
    use_test(&lab, "exit 0\n");
    let long = "x".repeat(200_000);
    let gap =
        json!({"file": "src/limit.sh", "search": "-lt 3", "replace": "-lt 2", "rationale": long});
    lab.generator(&answer(&[gap]));
    let mut command = lab.command("advise");
    command.arg("--config").arg(with_tests(&lab, "\"*.sh\""));
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    assert_eq!(child.wait().unwrap().code(), Some(0));
}

#[test]
fn a_failed_setup_still_reports_the_change() {
    let lab = Lab::new();
    let config = lab.config_with(
        "name = \"shell\"",
        "name = \"shell\"\nsetup = [{ run = [\"false\"] }]",
    );
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["changed_lines"]),
        (4, &json!(2)),
        "{report:#}"
    );
    assert_eq!(report["targets"][0]["name"], "shell");
    assert_eq!(report["diff_id"], lab.check().1["diff_id"]);
}

#[test]
fn advise_reads_the_tests_before_they_run() {
    let lab = Lab::new();
    use_test(&lab, "rm test.sh\nexit 0\n");
    let (code, report) = advise(&lab, &with_tests(&lab, "\"*.sh\""));
    // The runner is gone for the mutants, but the request was written with it.
    assert_eq!(lab.calls(), 1, "{code} {report:#}");
}

#[test]
fn all_clones_share_one_time_limit_for_the_clean_code() {
    let lab = Lab::new();
    use_test(&lab, "sleep 1\nexit 0\n");
    let setup = "name = \"shell\"\nsetup = [{ run = [\"sleep\", \"2\"] }]";
    let config = lab.config_with("name = \"shell\"", setup);
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        text.replace("[limits]", "[limits]\nbaseline_secs = 5"),
    )
    .unwrap();
    let mut command = lab.command("baseline");
    command.args(["--jobs", "2", "--config"]).arg(&config);
    // Setup and tests, setup of the second clone, and the tests side by side take 6 seconds.
    let (code, report) = lab.finish(command);
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("baseline")),
        "{report:#}"
    );
}

#[test]
fn tests_that_break_each_other_only_in_part_are_noticed_after_the_run() {
    let lab = Lab::new();
    let shared = lab.path("shared");
    fs::create_dir(&shared).unwrap();
    // In step, two copies never meet. Shifted against each other, the end of one sees the start of the other.
    let script = format!(
        ". ./src/limit.sh\ntrap 'rm -f {0}/$$' EXIT\n: > {0}/$$\nsleep 0.5\nallow 3 && exit 1\nsleep 0.5\n\
         allow 2 || exit 1\nrm {0}/$$\nsleep 0.2\nfor i in 1 2 3 4 5; do [ $(ls {0} | wc -l) = 0 ] || exit 1; sleep 0.1; done\n\
         exit 0\n",
        shared.display()
    );
    use_test(&lab, &script);
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 03"),
        mutant("-lt 3", "-lt 2"),
    ]));
    assert_eq!(with_jobs(&lab, "check", "1").0, 1);
    let (code, report) = with_jobs(&lab, "check", "2");
    assert_ne!(code, 0, "{report:#}");
}

#[test]
fn a_new_test_inside_a_rust_file_needs_no_new_mutants() {
    let lab = Lab::new();
    lab.write("src/a.rs", "fn a() -> u8 { 1 }\n");
    lab.commit();
    let head = "fn a() -> u8 { 2 }\n";
    lab.write("src/a.rs", head);
    lab.commit();
    let edit = |to: &str| json!({"file": "src/a.rs", "search": "-> u8 { 2 }", "replace": format!("-> u8 {{ {to} }}")});
    lab.generator(&answer(&[edit("3"), edit("4")]));
    let config = lab.config_with(
        "name = \"shell\"\ninclude = [\"src/*.sh\"]",
        "name = \"rust\"\nlanguage = \"rust\"\ninclude = [\"src/*.rs\"]",
    );
    let text = fs::read_to_string(&config).unwrap();
    let text = text
        .replace("[\"sh\", \"-n\", \"{file}\"]", "[\"true\"]")
        // The survivor `4` is killed once the new test is there.
        .replace(
            "[\"sh\", \"test.sh\"]",
            "[\"sh\", \"-c\", \"! grep -q '{ 3 }' {file} && { ! grep -q '{ 4 }' {file} || ! grep -q 'fn t' {file}; }\"]",
        );
    fs::write(&config, text).unwrap();
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["counts"]["killed"]),
        (1, &json!(1)),
        "{report:#}"
    );

    lab.write(
        "src/a.rs",
        &format!(
            "#[cfg(test)]\nmod first {{}}\n\n{head}\n#[cfg(test)]\nmod tests {{ fn t() {{}} }}\n"
        ),
    );
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["counts"]["killed"], lab.calls()),
        (0, &json!(2), 1),
        "{report:#}"
    );

    lab.write("src/a.rs", "fn a() -> u8 { 2 }\nfn b() {}\n");
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    lab.check_with(&config);
    assert!(lab.calls() > 1, "changed code needs new mutants");
}

#[test]
fn a_survivor_does_not_hide_a_timeout_in_the_summary() {
    let lab = Lab::new();
    lab.generator(&answer(&[
        mutant("-lt 3", "-lt 03"),
        mutant("[ \"$1\" -lt 3 ]", "sleep 60"),
    ]));
    let (code, report) = lab.check();
    assert_eq!(code, 1);
    assert!(
        report["reason"]
            .as_str()
            .unwrap()
            .ends_with("1 ran out of time"),
        "{report:#}"
    );
}

#[test]
fn a_guard_replaced_by_an_empty_line_is_tested() {
    let lab = Lab::new();
    lab.write("src/limit.sh", "allow() {\n\n  [ \"$1\" -lt 3 ]\n}\n");
    lab.commit();
    lab.write("src/limit.sh", "allow() {\n\n\n}\n");
    lab.commit();
    let (code, report) = lab.check();
    assert_ne!(code, 0, "{report:#}");
}

#[test]
fn splitting_an_operator_is_a_runtime_change() {
    let lab = Lab::new();
    fs::create_dir(lab.repo().join("rust")).unwrap();
    lab.write("rust/a.rs", "fn a(x: bool, y: bool) -> bool { x && y }\n");
    lab.config(
        "[[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"rust/*.rs\"]\n\
         test = [[\"true\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
    );
    lab.commit();
    lab.write("rust/a.rs", "fn a(x: bool, y: bool) -> bool { x & &y }\n");
    lab.commit();
    let (code, report) = lab.check();
    assert_ne!(code, 0, "{report:#}");
}

#[test]
fn production_code_replaced_by_tests_is_tested() {
    let lab = Lab::new();
    fs::create_dir(lab.repo().join("rust")).unwrap();
    lab.write(
        "rust/a.rs",
        "struct A;\nimpl Drop for A { fn drop(&mut self) { b() } }\n",
    );
    lab.config(
        "[[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"rust/*.rs\"]\n\
         test = [[\"true\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
    );
    lab.commit();
    lab.write("rust/a.rs", "struct A;\n#[cfg(test)]\nmod tests {}\n");
    lab.commit();
    let (code, report) = lab.check();
    assert_ne!(code, 0, "{report:#}");
}

#[test]
fn waiting_for_the_other_clones_takes_nothing_from_the_mutants() {
    succeeds_with_a_limit(|limit| {
        let lab = Lab::new();
        let setup = format!(
            "name = \"shell\"\nsetup = [{{ run = [\"sleep\", \"{}\"] }}]",
            limit + 1
        );
        let config = lab.config_with("name = \"shell\"", &setup);
        let text = fs::read_to_string(&config).unwrap();
        let limits = format!("[limits]\ntotal_secs = {limit}");
        fs::write(&config, text.replace("[limits]", &limits)).unwrap();
        let mut command = lab.command("check");
        command.args(["--jobs", "2", "--config"]).arg(&config);
        lab.finish(command)
    });
}

#[test]
fn a_new_file_with_only_comments_is_not_a_runtime_change() {
    let lab = Lab::new();
    fs::create_dir(lab.repo().join("rust")).unwrap();
    lab.config(
        "[[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"rust/*.rs\"]\n\
         test = [[\"true\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
    );
    lab.commit();
    lab.write("rust/a.rs", "// Nothing here yet.\n");
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["ignored"][0]["rule"]),
        (0, &json!("no runtime change")),
        "{report:#}"
    );
}

#[test]
fn one_answer_counts_only_up_to_the_limit() {
    let lab = Lab::new();
    lab.generator(&four_mutants());
    let config = lab.config_with(
        "[limits]\n",
        "[limits]\nmutants_per_call = 1\nmin_killed = 1\n",
    );
    let (code, report) = lab.check_with(&config);
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(report["mutants"].as_array().unwrap().len(), 1);
}

#[test]
fn advice_from_a_run_that_breaks_after_a_gap_is_blocked() {
    let lab = Lab::new();
    // The first mutant survives, the second one breaks the test tool.
    use_test(&lab, "grep -q -e '-lt 2' src/limit.sh && exit 9\nexit 0\n");
    let (code, report) = advise(&lab, &with_tests(&lab, "\"*.sh\""));
    assert_eq!(report["counts"]["survived"], 1, "{report:#}");
    assert_eq!((code, &report["verdict"]), (4, &json!("BLOCKED")));
}

#[test]
fn an_executable_test_file_is_shown_too() {
    let lab = Lab::new();
    let file = lab.repo().join("test.sh");
    fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    let (code, report) = advise(&lab, &with_tests(&lab, "\"*.sh\""));
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(report["tests"]["shown"], json!(["test.sh"]));
}

#[test]
fn checks_that_break_each_other_block_a_parallel_run() {
    let lab = Lab::new();
    let check = format!("check = [\"sh\", {:?}]", clash(&lab));
    // Each clone runs the check once by itself, the second one while the generator works.
    first_alone(&lab, 2);
    let config = lab.config_with("check = [\"sh\", \"-n\", \"{file}\"]", &check);
    let mut command = lab.command("check");
    command.args(["--jobs", "2", "--config"]).arg(&config);
    let (code, report) = lab.finish(command);
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("baseline")),
        "{report:#}"
    );
}

#[test]
fn a_test_command_without_tests_does_not_hide_a_survivor() {
    let lab = Lab::new();
    let config = lab.config_with(
        "test = [[\"sh\", \"test.sh\"]]",
        "test = [[\"true\"], [\"sh\", \"-c\", \"exit 4\"]]",
    );
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["mutants"][0]["status"]),
        (1, &json!("survived")),
        "{report:#}"
    );
}

/// A second changed file, and a mutant in each of the two.
fn two_files(
    lab: &Lab,
    test: &str,
) -> PathBuf {
    lab.write("src/z.sh", "echo 1\n");
    git(&lab.repo(), &["add", "-A"]);
    use_test(lab, test);
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 2"),
        json!({"file": "src/z.sh", "search": "echo 1", "replace": "exit 1"}),
    ]));
    lab.config_with("\"test.sh\"]]", "\"test.sh\", \"{file}\"]]")
}

#[test]
fn every_file_with_a_kill_is_tested_again_after_the_run() {
    let lab = Lab::new();
    let log = lab.path("runs");
    // The second file passes its first clean run. After that, everything about it fails.
    let test = format!(
        "[ $1 = src/z.sh ] || {{ {}; }}\necho x >> {1}\n[ $(wc -l < {1}) -lt 2 ] || exit 1\n",
        ". ./src/limit.sh; allow 2 || exit 1; allow 3 && exit 1; exit 0",
        log.display()
    );
    let config = two_files(&lab, &test);
    let (code, report) = lab.check_with(&config);
    assert_eq!(report["counts"]["killed"], 3, "{report:#}");
    assert_eq!((code, &report["failure"]["stage"]), (4, &json!("baseline")));
}

#[test]
fn every_file_is_proved_side_by_side() {
    let lab = Lab::new();
    // Only the tests of the second file break each other.
    let test = format!(
        "[ $1 = src/z.sh ] || {{ grep -q -e '-lt 3' src/limit.sh; exit; }}\n\
         sh {0} || exit 1\n. ./src/z.sh\n",
        clash(&lab)
    );
    let config = two_files(&lab, &test);
    // `check` tests only the first file before the clones run side by side, `baseline` tests both.
    for (name, alone) in [("check", 0), ("baseline", 1)] {
        first_alone(&lab, alone);
        let mut command = lab.command(name);
        command.args(["--jobs", "2", "--config"]).arg(&config);
        let (code, report) = lab.finish(command);
        assert_eq!(
            (code, &report["failure"]["stage"], &report["mutants"]),
            (4, &json!("baseline"), &json!([])),
            "{name}: {report:#}"
        );
    }
}

#[test]
fn another_base_asks_for_mutants_on_its_own_lines() {
    let lab = Lab::new();
    lab.write("test.sh", "sh src/limit.sh | grep -q x && exit 1\nexit 0\n");
    for text in ["echo 1\necho 2\n", "echo a\necho 2\n", "echo a\necho b\n"] {
        lab.write("src/limit.sh", text);
        lab.commit();
    }
    lab.generator(&answer(&[
        mutant("echo a", "echo x"),
        mutant("echo b", "echo x"),
    ]));
    let config = with_tests(&lab, "\"*.sh\"");
    for (base, calls, tested) in [("main~1", 1, 1), ("main~2", 2, 2)] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
        command
            .args(["advise", "--base", base, "--head", "main", "--repo"])
            .arg(lab.repo())
            .arg("--config")
            .arg(&config);
        for (flag, name) in [
            ("--plan", "plan.json"),
            ("--out", "report.json"),
            ("--cache-dir", "cache"),
        ] {
            command.arg(flag).arg(lab.path(name));
        }
        let (code, report) = lab.finish(command);
        assert_eq!((code, lab.calls()), (0, calls), "{report:#}");
        assert_eq!(report["counts"]["killed"], tested, "{report:#}");
    }
}

#[test]
fn a_dismissed_diff_is_open_again_when_any_file_changes() {
    let lab = Lab::new();
    let config = two_files(&lab, "exit 0\n");
    lab.generator(&answer(&[mutant("nowhere", "x")]));
    let (code, report) = lab.check_with(&config);
    assert_eq!(code, 4, "{report:#}");
    assert_eq!(lab.dismiss(&report["diff_id"]).0, 0);
    lab.write("src/z.sh", "echo 2\n");
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    assert_eq!(lab.dismiss(&report["diff_id"]).0, 4);
}

#[test]
fn advise_needs_the_tests_of_every_changed_target() {
    let lab = Lab::new();
    lab.write("z.txt", "1\n");
    lab.commit();
    lab.write("z.txt", "2\n");
    lab.write("src/limit.sh", BASE);
    lab.commit();
    let config = with_tests(&lab, "\"*.sh\"");
    let text = fs::read_to_string(&config).unwrap();
    let second = "[[target]]\nname = \"text\"\ninclude = [\"*.txt\"]\ntest = [[\"true\"]]\n\
         evidence = { format = \"exit-code\", killed = [1] }\n";
    fs::write(&config, text + second).unwrap();
    let (code, message) = advise(&lab, &config);
    assert_eq!(code, 2, "{message:#}");
    assert!(message.as_str().unwrap().contains("target \"text\""));
}

#[test]
fn replacements_are_asked_for_every_part_and_all_calls_count() {
    let lab = Lab::new();
    let config = two_requests(&lab);
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        text.replace("max_generator_calls = 3", "max_generator_calls = 4"),
    )
    .unwrap();
    let root = lab.dir.path().display();
    let script = format!(
        "#!/bin/sh\ngrep -o 'FILE src/[a-z]*' >> {root}/asked\necho '{}'\n",
        answer(&[mutant("nowhere", "x")])
    );
    fs::write(lab.path("generator"), script).unwrap();
    let (code, report) = lab.check_with(&config);
    assert_eq!((code, &report["plan"]["calls"]), (4, &json!(4)));
    let asked = fs::read_to_string(lab.path("asked")).unwrap();
    assert_eq!(asked.matches("src/z").count(), 2, "{asked}");
    assert_eq!(asked.matches("src/limit").count(), 2, "{asked}");
}

#[test]
fn a_dismissed_survivor_is_replaced_when_kills_are_missing() {
    let lab = Lab::new();
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 03"),
    ]));
    let (code, report) = lab.check();
    assert_eq!((code, lab.calls()), (1, 1), "{report:#}");
    lab.generator(&answer(&[mutant("-lt 3", "-lt 2")]));
    let (code, report) = lab.dismiss(&report["mutants"][1]["id"]);
    assert_eq!((code, lab.calls()), (0, 2), "{report:#}");
}

#[test]
fn a_failed_call_to_the_generator_stops_the_others() {
    let lab = Lab::new();
    let config = two_requests(&lab);
    let script = format!(
        "#!/bin/sh\ngrep -q 'FILE src/z.sh' && {{ sleep 1; exit 1; }}\n{}\n",
        hang(&lab)
    );
    fs::write(lab.path("generator"), script).unwrap();
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("generator"))
    );
    assert!(nobody_waited(&lab));
}

#[test]
fn a_gap_is_printed_with_all_its_lines() {
    let lab = Lab::new();
    use_test(&lab, "exit 0\n");
    lab.generator(&answer(&[mutant("-lt 3 ]\n}", "-lt 4 ]\n}")]));
    let mut command = lab.command("advise");
    let config = with_tests(&lab, "\"*.sh\"");
    let out = command.arg("--config").arg(config).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("  - -lt 3 ]\n  - }\n  + -lt 4 ]\n  + }\n"),
        "{text}"
    );
}

#[test]
fn a_damaged_clone_is_built_again() {
    let lab = Lab::new();
    assert_eq!(lab.check().0, 0);
    let mut homes = fs::read_dir(lab.path("cache")).unwrap();
    let clone = homes.next().unwrap().unwrap().path().join("clone");
    fs::write(clone.join(".git/HEAD"), "").unwrap();
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
}

#[test]
fn a_setup_runs_again_after_it_failed_or_changed() {
    let lab = Lab::new();
    let log = lab.path("setups");
    let run = |mode: &str, word: &str| {
        lab.write("mode.md", mode);
        git(&lab.repo(), &["add", "-A"]);
        git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
        let setup = format!(
            "name = \"shell\"\nsetup = [{{ run = [\"sh\", \"-c\", \"echo {word} >> {}; ! grep bad mode.md\"], \
             inputs = [\"mode.md\"] }}]",
            log.display()
        );
        let mut command = lab.command("baseline");
        command
            .arg("--config")
            .arg(lab.config_with("name = \"shell\"", &setup));
        lab.finish(command).0
    };
    let codes = [run("good", "a"), run("bad", "a"), run("good", "a")];
    assert_eq!(codes, [0, 4, 0]);
    assert_eq!(run("good", "b"), 0);
    assert_eq!(fs::read_to_string(&log).unwrap(), "a\na\na\nb\n");
}

#[test]
fn a_failed_test_is_named_without_the_place_of_the_clone() {
    let lab = Lab::new();
    // The test prints the real path, and on macOS the folder for temporary files is always behind a link.
    fs::create_dir(lab.path("real")).unwrap();
    std::os::unix::fs::symlink(lab.path("real"), lab.path("cache")).unwrap();
    use_test(
        &lab,
        ". ./src/limit.sh\ns=passed; allow 3 && s=failed\n\
         echo '{\"testResults\":[{\"name\":\"'$PWD'/a.test\",\"status\":\"'$s'\",\"assertionResults\":\
         [{\"fullName\":\"t\",\"status\":\"'$s'\"}]}]}' > $1\n[ $s = passed ]\n",
    );
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 4"),
    ]));
    let config = lab.config_with("\"test.sh\"]]", "\"test.sh\", \"{report}\"]]");
    let text = fs::read_to_string(&config).unwrap();
    let exit = "format = \"exit-code\", killed = [1], no_tests = [4]";
    assert!(text.contains(exit));
    fs::write(&config, text.replace(exit, "format = \"jest-json\"")).unwrap();
    let (code, report) = lab.check_with(&config);
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(report["mutants"][0]["failed_tests"], json!(["a.test::t"]));
}

#[test]
fn clean_tests_that_are_stopped_did_not_pass() {
    let lab = Lab::new();
    use_test(&lab, "trap 'exit 0' TERM\nsleep 30 &\nwait\n");
    let config = lab.config_with("[limits]", "[limits]\nbaseline_secs = 1");
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("baseline")),
        "{report:#}"
    );
}

#[test]
fn proving_the_clones_together_takes_nothing_from_the_mutants() {
    succeeds_with_a_limit(|limit| {
        let lab = Lab::new();
        slow_when_clean(&lab, limit + 1);
        let config = lab.config_with("[limits]", &format!("[limits]\ntotal_secs = {limit}"));
        let mut command = lab.command("check");
        command.args(["--jobs", "2", "--config"]).arg(&config);
        lab.finish(command)
    });
}

/// Clean code is slow and mutants are fast.
fn slow_when_clean(
    lab: &Lab,
    seconds: u64,
) {
    let test = format!("grep -q -e '-lt 3' src/limit.sh || exit 1\nsleep {seconds}\nexit 0\n");
    use_test(lab, &test);
}

#[test]
fn a_changed_file_is_never_shown_as_a_test() {
    let lab = Lab::new();
    let (code, report) = advise(&lab, &with_tests(&lab, "\"**/*.sh\""));
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(report["tests"]["shown"], json!(["test.sh"]));
}

#[test]
fn a_slow_generator_ends_with_the_total_time() {
    let lab = Lab::new();
    fs::write(
        lab.path("generator"),
        format!("#!/bin/sh\n{}\n", hang(&lab)),
    )
    .unwrap();
    let config = lab.config_with("[limits]", "[limits]\ntotal_secs = 1");
    let (code, report) = lab.check_with(&config);
    assert_ne!(code, 0, "{report:#}");
    assert!(nobody_waited(&lab));
}

#[test]
fn a_check_that_breaks_after_the_run_or_crashes_blocks() {
    let lab = Lab::new();
    let log = lab.path("checks");
    for check in [
        // The clean code and both mutants pass, the last clean check does not.
        format!("echo x >> {0}; [ $(wc -l < {0}) -lt 4 ]", log.display()),
        // Killed from outside, whatever it printed before.
        "grep -q -e '-lt 3' src/limit.sh || { echo syntax error; kill -9 $$; }".to_owned(),
    ] {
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
    }
}

#[test]
fn a_damaged_plan_is_refused_and_kept() {
    let lab = Lab::new();
    lab.generator(&answer(&[mutant("-lt 3", "-lt 03")]));
    assert_eq!(lab.check().0, 1);
    let plan = fs::read_to_string(lab.path("plan.json")).unwrap();
    // Mutants that the tests catch, so a forgotten survivor would end in PASS.
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 2"),
    ]));
    for text in [
        format!("<<<<<<< HEAD\n{plan}"),
        "my notes\n".to_owned(),
        plan.replace("\"schema\": 1", "\"schema\": 2"),
    ] {
        fs::write(lab.path("plan.json"), &text).unwrap();
        let (code, message) = lab.check();
        assert_eq!((code, lab.calls()), (2, 1), "{message:#}");
        assert!(message.as_str().unwrap().contains("not a plan"));
        assert_eq!(fs::read_to_string(lab.path("plan.json")).unwrap(), text);
    }
    fs::write(lab.path("plan.json"), "").unwrap();
    assert_eq!(lab.check().0, 0);
    fs::remove_file(lab.path("plan.json")).unwrap();
    fs::create_dir(lab.path("plan.json")).unwrap();
    let (code, message) = lab.check();
    assert!(message.as_str().unwrap().contains("not a plan"), "{code}");
}

#[test]
fn a_blank_line_can_be_part_of_a_string() {
    let lab = Lab::new();
    let text = "allow() {\n  echo 'a\nb'\n}\n";
    lab.write("src/limit.sh", text);
    lab.commit();
    for changed in [text.replace("a\n", "a\n\n"), text.replace("a\n", "a \n")] {
        lab.write("src/limit.sh", &changed);
        lab.commit();
        lab.generator(&answer(&[mutant("echo 'a", "echo 'x")]));
        lab.write("test.sh", "exit 0\n");
        git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
        let (code, report) = lab.check();
        assert_eq!(
            (code, &report["mutants"][0]["status"]),
            (1, &json!("survived")),
            "{report:#}"
        );
        lab.write("src/limit.sh", text);
        lab.commit();
        fs::remove_file(lab.path("plan.json")).unwrap();
    }
}

#[test]
fn the_end_of_a_file_can_matter() {
    let lab = Lab::new();
    for (calls, changed) in [HEAD.trim_end().to_owned(), format!("{HEAD}\r")]
        .iter()
        .enumerate()
    {
        lab.write("src/limit.sh", changed);
        lab.commit();
        let (code, report) = lab.check();
        assert_ne!((code, lab.calls()), (0, calls), "{report:#}");
        lab.write("src/limit.sh", HEAD);
        lab.commit();
    }
}

#[test]
fn a_blank_line_in_rust_counts_only_inside_a_string() {
    let lab = Lab::new();
    fs::create_dir(lab.repo().join("rust")).unwrap();
    let text = "const A: &str = \"a\nb\";\nfn a() {}\n";
    lab.write("rust/a.rs", text);
    lab.config(
        "[[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"rust/*.rs\"]\n\
         test = [[\"true\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
    );
    lab.commit();
    lab.write("rust/a.rs", &text.replace("\nfn", "\n\nfn"));
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!((code, lab.calls()), (0, 0), "{report:#}");
    lab.write("rust/a.rs", &text.replace("a\nb", "a\n\nb"));
    git(&lab.repo(), &["commit", "-qa", "--amend", "-m", "c"]);
    assert_ne!(lab.check().0, 0);
}

#[test]
fn a_change_that_only_removes_code_is_blocked_until_a_reviewer_agrees() {
    let lab = Lab::new();
    lab.write("src/z.sh", "echo 1\n");
    lab.commit();
    for emptied in [false, true] {
        if emptied {
            lab.write("src/z.sh", "echo 1\n");
            lab.commit();
            lab.write("src/z.sh", "\n");
        } else {
            fs::remove_file(lab.repo().join("src/z.sh")).unwrap();
        }
        lab.commit();
        let (code, report) = lab.check();
        assert_eq!(
            (code, &report["failure"]["stage"], lab.calls()),
            (4, &json!("nothing_to_mutate"), 0),
            "{report:#}"
        );
        assert!(report["reason"].as_str().unwrap().contains("src/z.sh"));
        let (code, report) = lab.dismiss(&report["diff_id"]);
        assert_eq!(
            (code, &report["verdict"]),
            (0, &json!("NOT_APPLICABLE")),
            "{report:#}"
        );
        if emptied {
            // The dismissal was for the other content.
            lab.change(&[("src/z.sh", "\n\n")]);
            assert_eq!(lab.dismiss(&report["diff_id"]).0, 4);
        }
    }
}

#[test]
fn a_failed_generator_leaves_the_saved_mutants_in_the_plan() {
    let lab = Lab::new();
    lab.change(&[("src/z.sh", "echo 1\n")]);
    assert_eq!(lab.check().0, 0);
    let plan = fs::read(lab.path("plan.json")).unwrap();
    lab.change(&[("src/limit.sh", &HEAD.replace("limit is 3", "the limit"))]);
    lab.generator("not json");
    assert_eq!(lab.check().0, 4);
    assert_eq!(fs::read(lab.path("plan.json")).unwrap(), plan);
}

const SURVIVOR: [&str; 2] = ["-lt 3", "-lt 03"];

fn caught() -> [Value; 2] {
    [mutant("-lt 3", "-le 3"), mutant("-lt 3", "-lt 2")]
}

/// A finished run whose plan holds one survivor. Later answers hold only mutants that the tests catch.
fn with_a_survivor() -> Lab {
    let lab = Lab::new();
    lab.generator(&answer(&[mutant(SURVIVOR[0], SURVIVOR[1])]));
    assert_eq!(lab.check().0, 1);
    lab.generator(&answer(&caught()));
    lab
}

fn phase(
    lab: &Lab,
    flag: &str,
) -> (i32, Value) {
    let mut command = lab.command("check");
    command.arg(flag);
    lab.finish(command)
}

fn next_flag(report: &Value) -> Value {
    report["next"]["command"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone()
}

#[test]
fn plan_only_saves_mutants_without_running_the_project_and_replay_only_tests_them() {
    let lab = Lab::new();
    let ran = lab.path("ran");
    let note = format!("[\"touch\", \"{}\"]", ran.display());
    let text = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let text = text.replace("[\"sh\", \"-n\", \"{file}\"]", &note).replace(
        "[[\"sh\", \"test.sh\"]]",
        &format!("[{note}, [\"sh\", \"test.sh\"]]\nsetup = [{{ run = {note} }}]"),
    );
    fs::write(lab.path("config.toml"), text).unwrap();
    let run = |flag: &str| {
        let mut command = lab.command("check");
        command
            .arg(flag)
            .arg("--config")
            .arg(lab.path("config.toml"));
        lab.finish(command)
    };
    let (code, report) = run("--plan-only");
    assert_eq!(
        (code, &report["verdict"], lab.calls()),
        (0, &json!("PLANNED"), 1),
        "{report:#}"
    );
    assert_eq!(
        report["reason"],
        "2 mutant(s) saved in the plan, none tested"
    );
    assert_eq!(report["mutants"], json!([]));
    assert_eq!(next_flag(&report), "--replay-only");
    assert!(
        !report["next"]["command"]
            .to_string()
            .contains("--plan-only")
    );
    assert!(!ran.exists());

    let (code, report) = run("--plan-only");
    assert_eq!(
        (code, &report["plan"]["plan_reused"], lab.calls()),
        (0, &json!(true), 1),
        "{report:#}"
    );

    let (code, report) = run("--replay-only");
    assert_eq!(
        (
            code,
            &report["verdict"],
            &report["kills_confirmed"],
            lab.calls()
        ),
        (0, &json!("PASS"), &json!(true), 1),
        "{report:#}"
    );
    assert!(ran.exists());
}

#[test]
fn plan_only_sends_every_request_and_keeps_survivors_open() {
    let lab = with_a_survivor();
    let (code, report) = phase(&lab, "--plan-only");
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("PLANNED")),
        "{report:#}"
    );
    assert_eq!(open_in_plan(&lab), ["src/limit.sh"]);
    assert_eq!(
        report["reason"],
        "3 mutant(s) saved in the plan, none tested"
    );
    let (code, report) = phase(&lab, "--replay-only");
    assert_eq!(
        (code, next_flag(&report)),
        (1, json!("--replay-only")),
        "{report:#}"
    );

    let lab = Lab::new();
    let config = six_requests(&lab);
    let mut command = lab.command("check");
    command.arg("--plan-only").arg("--config").arg(config);
    let (code, report) = lab.finish(command);
    assert_eq!((code, lab.calls()), (0, 6), "{report:#}");
}

#[test]
fn plan_only_asks_for_more_when_too_few_mutants_are_usable() {
    let lab = Lab::new();
    lab.generator(&answer(&[
        mutant("allow() {", "deny() {"),
        mutant("-lt 3", "-le 3"),
    ]));
    let (code, report) = phase(&lab, "--plan-only");
    assert_eq!(
        (code, &report["counts"]["rejected"], lab.calls()),
        (0, &json!(1), 3),
        "{report:#}"
    );
    assert_eq!(
        report["reason"],
        "1 mutant(s) saved in the plan, none tested"
    );

    // The replay does not ask.
    let (code, report) = phase(&lab, "--replay-only");
    assert_eq!(
        (code, &report["failure"]["stage"], lab.calls()),
        (4, &json!("too_few_kills"), 3),
        "{report:#}"
    );
}

#[test]
fn plan_only_saves_paid_mutants_before_it_asks_for_more() {
    let lab = Lab::new();
    let (first, more) = (
        answer(&[mutant("-lt 3", "-le 3")]),
        answer(&[mutant("-lt 3", "-lt 2")]),
    );
    let (seen, plan) = (lab.path("seen"), lab.path("plan.json"));
    let script = format!(
        "#!/bin/sh\nif [ ! -e {0} ]; then : > {0}; echo '{first}'; exit 0; fi\n\
         grep -q -e '-le 3' {1} || exit 1\necho '{more}'\n",
        seen.display(),
        plan.display()
    );
    fs::write(lab.path("generator"), script).unwrap();
    let (code, report) = phase(&lab, "--plan-only");
    assert_eq!(
        (code, &report["reason"]),
        (0, &json!("2 mutant(s) saved in the plan, none tested")),
        "{report:#}"
    );
}

#[test]
fn a_failed_generator_blocks_plan_only() {
    let lab = Lab::new();
    lab.generator("no json");
    let (code, report) = phase(&lab, "--plan-only");
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("generator")),
        "{report:#}"
    );
    assert_eq!(next_flag(&report), "--plan-only");
}

#[test]
fn replay_only_blocks_without_a_fitting_plan_and_leaves_the_plan_alone() {
    let lab = Lab::new();
    let blocked = |calls: usize| {
        let (code, report) = phase(&lab, "--replay-only");
        assert_eq!(
            (code, &report["failure"]["stage"], lab.calls()),
            (4, &json!("plan"), calls),
            "{report:#}"
        );
        assert!(report["reason"].as_str().unwrap().contains("src/limit.sh"));
        assert!(
            report["next"]["action"]
                .as_str()
                .unwrap()
                .contains("--plan-only")
        );
    };
    blocked(0);
    assert!(!lab.path("plan.json").exists());

    assert_eq!(phase(&lab, "--plan-only").0, 0);
    let before = fs::read(lab.path("plan.json")).unwrap();
    lab.change(&[("src/limit.sh", &HEAD.replace("limit is 3", "the limit"))]);
    blocked(1);
    assert_eq!(fs::read(lab.path("plan.json")).unwrap(), before);
}

#[test]
fn plan_only_and_replay_only_exclude_each_other() {
    let lab = Lab::new();
    let mut command = lab.command("check");
    command.args(["--plan-only", "--replay-only"]);
    assert_eq!(lab.finish(command).0, 2);
}

#[test]
fn a_survivor_follows_a_renamed_file() {
    let lab = with_a_survivor();
    git(&lab.repo(), &["mv", "src/limit.sh", "src/new.sh"]);
    lab.change(&[("test.sh", &TEST.replace("limit.sh", "new.sh"))]);
    let moved = caught().map(|mut m| {
        m["file"] = json!("src/new.sh");
        m
    });
    lab.generator(&answer(&moved));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

#[test]
fn a_survivor_waits_while_its_file_is_not_part_of_the_change() {
    let lab = Lab::new();
    // One open mutant beside a closed one.
    lab.generator(&answer(&[
        mutant(SURVIVOR[0], SURVIVOR[1]),
        mutant("-lt 3", "-gt 3"),
    ]));
    assert_eq!(lab.check().0, 1);
    let head = git(&lab.repo(), &["rev-parse", "HEAD"]);
    lab.write("src/other.sh", "other() { return 0; }\n");
    lab.commit();
    lab.generator(&answer(&[]));
    assert_eq!(lab.check().0, 4);
    lab.generator("{\"schema\": 1, \"mutants\": [{\"file\": \"src/other.sh\", \"search\": \"0\", \"replace\": \"1\"}]}");
    lab.check();
    git(&lab.repo(), &["reset", "-q", "--hard", &head]);
    lab.generator(&answer(&caught()));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

#[test]
fn a_survivor_stays_when_only_the_spacing_of_its_code_changes() {
    let lab = with_a_survivor();
    lab.change(&[("src/limit.sh", &HEAD.replace("-lt 3", "-lt  3"))]);
    // A failed call must not lose it.
    lab.generator("not json");
    assert_eq!(lab.check().0, 4);
    assert_eq!(open_in_plan(&lab), ["src/limit.sh"]);
    lab.generator(&answer(&[
        mutant("-lt  3", "-le  3"),
        mutant("-lt  3", "-lt  2"),
    ]));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
    assert_eq!(report["plan"]["outdated_survivors"], json!([]));
    assert_eq!(report["mutants"][0]["search"], "-lt  3");
    assert_eq!(report["mutants"][0]["replace"], "-lt  03");
    assert_eq!(open_in_plan(&lab), ["src/limit.sh"]);
}

#[test]
fn a_survivor_follows_a_renamed_file_with_new_spacing() {
    let lab = with_a_survivor();
    git(&lab.repo(), &["mv", "src/limit.sh", "src/new.sh"]);
    lab.change(&[
        ("src/new.sh", &HEAD.replace("-lt 3", "-lt  3")),
        ("test.sh", &TEST.replace("limit.sh", "new.sh")),
    ]);
    let moved = [("-lt  3", "-le  3"), ("-lt  3", "-lt  2")].map(|(from, to)| {
        let mut m = mutant(from, to);
        m["file"] = json!("src/new.sh");
        m
    });
    lab.generator(&answer(&moved));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
    assert_eq!(open_in_plan(&lab), ["src/new.sh"]);
}

#[test]
fn a_survivor_follows_code_with_new_spacing_that_leaves_a_file() {
    let lab = with_a_survivor();
    lab.change(&[
        ("src/limit.sh", ". ./src/new.sh\n"),
        ("src/new.sh", &HEAD.replace("-lt 3", "-lt  3")),
    ]);
    let moved = [("-lt  3", "-le  3"), ("-lt  3", "-lt  2")].map(|(from, to)| {
        let mut m = mutant(from, to);
        m["file"] = json!("src/new.sh");
        m
    });
    lab.generator(&answer(&moved));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
    assert_eq!(report["plan"]["outdated_survivors"], json!([]));
    assert_eq!(open_in_plan(&lab), ["src/new.sh"]);
}

#[test]
fn a_broken_normalize_does_not_lose_a_survivor_with_new_spacing() {
    let lab = Lab::new();
    let flag = lab.path("broken");
    let normalize = format!(
        "name = \"shell\"\nnormalize = [\"sh\", \"-c\", 't=$(cat); case $t in *03*) [ ! -e {} ] || kill -9 $$;; esac; echo \"$t\"']",
        flag.display()
    );
    let config = lab.config_with("name = \"shell\"", &normalize);
    lab.generator(&answer(&[mutant(SURVIVOR[0], SURVIVOR[1])]));
    assert_eq!(lab.check_with(&config).0, 1);
    fs::write(&flag, "").unwrap();
    lab.generator(&answer(&[
        mutant("-lt  3", "-le  3"),
        mutant("-lt  3", "-lt  2"),
    ]));
    let blocked = |path: &str| {
        let (code, report) = lab.check_with(&config);
        assert_eq!(
            (code, &report["failure"]["stage"]),
            (4, &json!("baseline")),
            "{report:#}"
        );
        // When this fails before the generator answers, the old entry stays beside the moved one.
        let mut open = open_in_plan(&lab);
        open.retain(|other| other == path || other != "src/limit.sh");
        assert_eq!(open, [path]);
    };
    lab.change(&[("src/limit.sh", &HEAD.replace("-lt 3", "-lt  3"))]);
    blocked("src/limit.sh");
    git(&lab.repo(), &["mv", "src/limit.sh", "src/new.sh"]);
    lab.change(&[("src/new.sh", &HEAD.replace("-lt 3", "-lt   3"))]);
    blocked("src/new.sh");
}

#[test]
fn an_exact_copy_in_rust_tests_does_not_hide_a_survivor_with_new_spacing() {
    let tests = "#[cfg(test)]\nmod t {\n    fn t(x: u8) -> bool { x < 50 }\n}\n";
    for path in ["rust/a.rs", "rust/b.rs"] {
        let lab = Lab::new();
        fs::create_dir(lab.repo().join("rust")).unwrap();
        lab.config(
            "[[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"rust/*.rs\"]\n\
             test = [[\"true\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
        );
        lab.commit();
        lab.write("rust/a.rs", "fn a(x: u8) -> bool { x < 50 }\n");
        lab.commit();
        let edit = |file: &str, search: &str, replace: &str| json!({"file": file, "search": search, "replace": replace});
        lab.generator(&answer(&[edit("rust/a.rs", "x < 50", "x <= 50")]));
        assert_eq!(lab.check().0, 1);
        lab.write("rust/a.rs", &format!("fn c() -> u8 {{ 7 }}\n{tests}"));
        let kept = if path == "rust/a.rs" { tests } else { "" };
        lab.change(&[(path, &format!("fn a(x: u8) -> bool {{ x<50 }}\n{kept}"))]);
        lab.generator(&answer(&[edit(path, "x<50", "x<=50")]));
        let (code, report) = lab.check();
        assert_eq!(code, 1, "{report:#}");
        assert_eq!(report["plan"]["outdated_survivors"], json!([]));
        assert_eq!(open_in_plan(&lab), [path]);
        assert!(
            report["mutants"].to_string().contains("x<=50"),
            "{report:#}"
        );
    }
}

#[test]
fn a_rust_survivor_stays_without_spaces_and_is_outdated_when_it_no_longer_parses() {
    let lab = Lab::new();
    fs::create_dir(lab.repo().join("rust")).unwrap();
    lab.config(
        "[[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"rust/*.rs\"]\n\
         test = [[\"true\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
    );
    lab.commit();
    lab.write("rust/a.rs", "fn a(x: u8) -> bool { x < 50 }\n");
    lab.commit();
    let mut survivor = mutant("x < 50", "x <= 50");
    survivor["file"] = json!("rust/a.rs");
    lab.generator(&answer(&[survivor]));
    assert_eq!(lab.check().0, 1);
    lab.change(&[("rust/a.rs", "fn a(x: u8) -> bool { x<50 }\n")]);
    let mut other = mutant("x<50", "x>50");
    other["file"] = json!("rust/a.rs");
    lab.generator(&answer(&[other]));
    let (code, report) = lab.check();
    assert_eq!(code, 1, "{report:#}");
    assert_eq!(report["mutants"][0]["replace"], "x<=50");
    assert_eq!(report["plan"]["outdated_survivors"], json!([]));

    // Now the same characters stand inside a string, and the edit would end it early.
    let mut plan: Value =
        serde_json::from_slice(&fs::read(lab.path("plan.json")).unwrap()).unwrap();
    plan["files"]["rust/a.rs"]["mutants"][0]["replace"] = json!("x<\"50");
    fs::write(lab.path("plan.json"), plan.to_string()).unwrap();
    lab.change(&[("rust/a.rs", "fn a() -> &'static str { \"x <50\" }\n")]);
    let mut other = mutant("x <50", "y");
    other["file"] = json!("rust/a.rs");
    lab.generator(&answer(&[other]));
    let (_, report) = lab.check();
    assert_eq!(
        report["plan"]["outdated_survivors"][0]["replace"], "x<\"50",
        "{report:#}"
    );
}

#[test]
fn a_survivor_that_no_longer_fits_is_reported_and_asked_for_again() {
    let lab = with_a_survivor();
    lab.change(&[("src/limit.sh", &HEAD.replace("-lt 3", "-lt \"3\""))]);
    // A failed call must not lose it.
    lab.generator("not json");
    assert_eq!(lab.check().0, 4);
    lab.generator(&answer(&[
        mutant("-lt \"3\"", "-le \"3\""),
        mutant("-lt \"3\"", "-lt \"2\""),
    ]));
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(
        report["plan"]["outdated_survivors"][0]["replace"],
        SURVIVOR[1]
    );
    let request = fs::read_to_string(lab.path("request")).unwrap();
    assert!(request.contains("in an earlier version") && request.contains(SURVIVOR[1]));
    assert!(report["reason"].as_str().unwrap().contains("no longer fit"));
}

#[test]
fn a_new_test_that_repeats_the_code_does_not_hide_a_survivor() {
    let lab = Lab::new();
    fs::create_dir(lab.repo().join("rust")).unwrap();
    lab.config(
        "[[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"rust/*.rs\"]\n\
         test = [[\"true\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
    );
    lab.commit();
    let code = "fn a() -> u8 { 2 }\n";
    lab.write("rust/a.rs", code);
    lab.commit();
    let mut survivor = mutant("{ 2 }", "{ 3 }");
    survivor["file"] = json!("rust/a.rs");
    lab.generator(&answer(&[survivor]));
    assert_eq!(lab.check().0, 1);
    let test = "#[cfg(test)]\nmod t { fn z() -> u8 { 2 } }\n";
    lab.change(&[("rust/a.rs", &format!("{code}{test}"))]);
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

#[test]
fn rust_code_that_leaves_a_test_module_is_a_change() {
    let lab = Lab::new();
    fs::create_dir(lab.repo().join("rust")).unwrap();
    lab.config(
        "[[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"rust/*.rs\"]\n\
         test = [[\"true\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
    );
    lab.write(
        "rust/a.rs",
        "fn a() {}\n#[cfg(test)]\nfn b() -> u8 {\n    1\n}\n",
    );
    lab.commit();
    lab.write("rust/a.rs", "fn a() {}\nfn b() -> u8 {\n    1\n}\n");
    lab.commit();
    let mut survivor = mutant("    1", "    2");
    survivor["file"] = json!("rust/a.rs");
    lab.generator(&answer(&[survivor]));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["mutants"][0]["status"]),
        (1, &json!("survived")),
        "{report:#}"
    );
}

#[test]
fn a_new_file_mode_alone_is_blocked_until_a_reviewer_agrees() {
    let lab = Lab::new();
    lab.write("src/z.sh", "echo 1\n");
    lab.commit();
    fs::set_permissions(
        lab.repo().join("src/z.sh"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("nothing_to_mutate")),
        "{report:#}"
    );
    assert_eq!(lab.dismiss(&report["diff_id"]).0, 0);
}

#[test]
fn a_new_file_mode_of_a_rust_file_is_blocked_too() {
    let lab = Lab::new();
    fs::create_dir(lab.repo().join("rust")).unwrap();
    lab.config(
        "[[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"rust/*.rs\"]\n\
         test = [[\"true\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
    );
    lab.write("rust/a.rs", "fn a() {}\n");
    lab.commit();
    lab.write("rust/a.rs", "// Note.\nfn a() {}\n");
    let path = lab.repo().join("rust/a.rs");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("nothing_to_mutate")),
        "{report:#}"
    );
}

#[test]
fn a_new_file_mode_beside_a_new_comment_is_blocked() {
    let lab = Lab::new();
    let text = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let normalize = "test = [[\"sh\", \"test.sh\"]]\nnormalize = [\"sed\", \"/^#/d\"]";
    lab.write(
        "saboteur.toml",
        &text.replace("test = [[\"sh\", \"test.sh\"]]", normalize),
    );
    lab.write("src/z.sh", "echo 1\n");
    lab.commit();
    lab.write("src/z.sh", "# one\necho 1\n");
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("NOT_APPLICABLE")),
        "{report:#}"
    );
    fs::set_permissions(
        lab.repo().join("src/z.sh"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    lab.change(&[]);
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("nothing_to_mutate")),
        "{report:#}"
    );
}

#[test]
fn git_settings_of_the_caller_cannot_hide_a_change() {
    let lab = Lab::new();
    let sub = lab.path("sub");
    fs::create_dir(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    git(&sub, &["commit", "-q", "--allow-empty", "-m", "c"]);
    let commit = git(&sub, &["rev-parse", "HEAD"]);
    let link = format!("160000,{commit},vendor");
    git(
        &lab.repo(),
        &["update-index", "--add", "--cacheinfo", &link],
    );
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    git(&lab.repo(), &["config", "diff.ignoreSubmodules", "all"]);
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("uncovered")),
        "{report:#}"
    );
    assert!(report["reason"].as_str().unwrap().contains("vendor"));

    let lab = Lab::new();
    lab.write("other.rb", "x\n");
    lab.change(&[]);
    git(&lab.repo(), &["config", "diff.relative", "true"]);
    let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
    command.args(["check", "--base", "main~1", "--head", "main", "--repo"]);
    command.arg(lab.repo().join("src"));
    command.arg("--out").arg(lab.path("report.json"));
    command.arg("--plan").arg(lab.path("plan.json"));
    command.arg("--cache-dir").arg(lab.path("cache"));
    let (code, report) = lab.finish(command);
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("uncovered")),
        "{report:#}"
    );

    // A replacement on this machine shows the old commit as if it had the new code.
    let lab = Lab::new();
    git(&lab.repo(), &["replace", "main", "main~1"]);
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("PASS")),
        "{report:#}"
    );
}

#[test]
fn the_report_never_replaces_a_file_that_the_run_reads() {
    let lab = with_a_survivor();
    let config = fs::read(lab.repo().join("saboteur.toml")).unwrap();
    fs::write(lab.path("config.toml"), config).unwrap();
    fs::write(lab.path("d.json"), "{\"schema\": 1, \"dismissals\": {}}").unwrap();
    for name in ["plan.json", "d.json", "config.toml"] {
        let before = fs::read(lab.path(name)).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
        command.args(["check", "--base", "main~1", "--head", "main", "--repo"]);
        command.arg(lab.repo());
        command
            .arg("--out")
            .arg(lab.repo().join("..").join(name))
            .arg("--plan")
            .arg(lab.path("plan.json"))
            .arg("--dismissals")
            .arg(lab.path("d.json"))
            .arg("--config")
            .arg(lab.path("config.toml"));
        let (code, _, text) = output(command);
        assert_eq!(code, 2);
        assert!(text.contains("names a file that saboteur reads"), "{text}");
        assert_eq!(fs::read(lab.path(name)).unwrap(), before);
    }
}

#[test]
fn files_left_by_one_test_run_cannot_kill_the_next_mutant() {
    let lab = Lab::new();
    // The first run after a change writes the snapshot, and every other version of the code fails on it.
    let snapshot = "[ -f snapshot ] || cp src/limit.sh snapshot\ncmp -s snapshot src/limit.sh || exit 1\n\
                    echo dirty >> tracked.md\n[ \"$(cat tracked.md)\" = dirty ] || exit 1\n";
    lab.change(&[
        ("test.sh", &format!("{snapshot}exit 0\n")),
        ("tracked.md", ""),
    ]);
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(2)),
        "{report:#}"
    );
}

#[test]
fn every_version_of_a_file_has_its_own_second() {
    let lab = Lab::new();
    let log = lab.path("times");
    // A cache that knows a file by its size and the second of its last change, as Python does.
    let test = TEST.replace(
        "exit 0\n",
        &format!("date -r src/limit.sh +%s >> {}\nexit 0\n", log.display()),
    );
    let first = format!("date -r src/limit.sh +%s >> {}\n{test}", log.display());
    lab.change(&[("test.sh", &first)]);
    let same_size = [
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 2"),
        mutant("-lt 3", "-lt 1"),
    ];
    lab.generator(&answer(&same_size));
    assert_eq!(lab.check().0, 0);
    let times = fs::read_to_string(log).unwrap();
    let mut times: Vec<&str> = times.lines().collect();
    times.dedup();
    let all = times.len();
    times.sort_unstable();
    times.dedup();
    // The clean code, three mutants, and the clean code again.
    assert_eq!((times.len(), all), (5, 5));
}

#[test]
fn a_survivor_of_a_renamed_file_is_not_lost_on_the_way() {
    // Another new file holds the same text and comes first.
    let lab = with_a_survivor();
    git(&lab.repo(), &["mv", "src/limit.sh", "src/new.sh"]);
    lab.write("src/a.sh", HEAD);
    let test = TEST.replace("limit.sh", "new.sh");
    let first =
        "[ \"$(cat src/a.sh | cksum)\" = \"$(git show HEAD:src/a.sh | cksum)\" ] || exit 1\n";
    lab.change(&[("test.sh", &format!("{first}{test}"))]);
    // A later and too narrow interval, which does not show that the file was new.
    lab.write("src/new.sh", &HEAD.replace("limit is 3", "the limit"));
    lab.commit();
    let moved = caught().map(|mut m| {
        m["file"] = json!("src/new.sh");
        m
    });
    lab.generator(&answer(&moved));
    lab.check();
    let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
    command.args(["check", "--base", "main~2", "--head", "main", "--repo"]);
    command.arg(lab.repo());
    command.arg("--out").arg(lab.path("report.json"));
    command.arg("--plan").arg(lab.path("plan.json"));
    command.arg("--cache-dir").arg(lab.path("cache"));
    let (code, report) = lab.finish(command);
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

#[test]
fn a_survivor_of_a_renamed_and_edited_file_is_asked_for_again() {
    let lab = with_a_survivor();
    git(&lab.repo(), &["mv", "src/limit.sh", "src/new.sh"]);
    lab.change(&[
        ("src/new.sh", &HEAD.replace("-lt 3", "-lt \"3\"")),
        ("test.sh", &TEST.replace("limit.sh", "new.sh")),
    ]);
    let (_, report) = lab.check();
    assert_eq!(
        report["plan"]["outdated_survivors"][0]["replace"],
        SURVIVOR[1]
    );
    let request = fs::read_to_string(lab.path("request")).unwrap();
    assert!(request.contains("in an earlier version") && request.contains(SURVIVOR[1]));
}

#[test]
fn a_saved_mutant_that_no_longer_fits_is_replaced() {
    let lab = Lab::new();
    let two = "-lt 3 ]\n}";
    lab.generator(&answer(&[
        mutant(two, "-le 3 ]\n}"),
        mutant("-lt 3", "-lt 1"),
        mutant("-lt 3", "-lt 2"),
    ]));
    assert_eq!(lab.check().0, 0);
    // This empty line splits the text of a mutant.
    lab.change(&[("src/limit.sh", &HEAD.replace("]\n}", "]\n\n}"))]);
    lab.generator(&answer(&[mutant("-lt 3", "-lt 03")]));
    let (code, report) = lab.check();
    assert_eq!((code, lab.calls()), (1, 2), "{report:#}");
}

#[test]
fn a_file_without_mutants_is_named_beside_a_tested_one() {
    let lab = Lab::new();
    lab.write("src/z.sh", "echo 1\n");
    lab.write("src/limit.sh", BASE);
    lab.commit();
    fs::remove_file(lab.repo().join("src/z.sh")).unwrap();
    lab.write("src/limit.sh", HEAD);
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert!(
        report["reason"]
            .as_str()
            .unwrap()
            .contains("tested in: src/z.sh")
    );
}

#[test]
fn every_command_meets_the_same_files_on_clean_and_on_mutated_code() {
    let lab = Lab::new();
    // Both commands create the same file, and a check leaves one too.
    let config = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let config = config
        .replace(
            "[[\"sh\", \"test.sh\"]]",
            "[[\"sh\", \"test.sh\"], [\"sh\", \"test.sh\"]]",
        )
        .replace("[\"sh\", \"-n\", \"{file}\"]", "[\"touch\", \"checked\"]");
    fs::write(lab.path("config.toml"), config).unwrap();
    let test = "[ -e checked ] && exit 1\nmkdir database || exit 1\nexit 0\n";
    lab.change(&[("test.sh", test)]);
    let (code, report) = lab.check_with(&lab.path("config.toml"));
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(2)),
        "{report:#}"
    );
}

#[test]
fn tests_may_do_what_they_like_with_the_clone() {
    let lab = Lab::new();
    let config = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let setup =
        "name = \"shell\"\nsetup = [{ run = [\"sh\", \"setup.sh\"], inputs = [\"test.sh\"] }]";
    fs::write(
        lab.path("config.toml"),
        config.replace("name = \"shell\"", setup),
    )
    .unwrap();
    // The files of the setup are not ignored, and the second run does not repeat it.
    let test = format!(
        "[ -d logs ] && [ -d 'a [b' ] && [ -d vendor/.git ] || exit 7\n\
         git add -A . ':!vendor' && touch .git/index.lock\n{}rm src/limit.sh\nexit 0\n",
        TEST.replace("exit 1", "{ rm src/limit.sh; exit 1; }")
            .replace("exit 0\n", "")
    );
    lab.change(&[
        ("setup.sh", "mkdir logs 'a [b'\ngit init -q vendor\n"),
        ("test.sh", &test),
    ]);
    let config = fs::read_to_string(lab.path("config.toml")).unwrap();
    let config = config.replace(
        "\"test.sh\", \"saboteur.toml\"",
        "\"*.sh\", \"saboteur.toml\"",
    );
    fs::write(lab.path("config.toml"), config).unwrap();
    for _ in 0..2 {
        let (code, report) = lab.check_with(&lab.path("config.toml"));
        assert_eq!(
            (code, &report["counts"]["killed"]),
            (0, &json!(2)),
            "{report:#}"
        );
    }
}

#[test]
fn a_file_changed_by_the_setup_is_restored_to_that_state() {
    let lab = Lab::new();
    let config = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let setup = "name = \"shell\"\nsetup = [{ run = [\"sh\", \"-c\", \"echo new > tracked.md\"] }]";
    fs::write(
        lab.path("config.toml"),
        config.replace("name = \"shell\"", setup),
    )
    .unwrap();
    let first = "[ \"$(cat tracked.md)\" = new ] || exit 7\necho more >> tracked.md\n";
    lab.change(&[
        ("tracked.md", "old\n"),
        ("test.sh", &format!("{first}{TEST}")),
    ]);
    for _ in 0..2 {
        let (code, report) = lab.check_with(&lab.path("config.toml"));
        assert_eq!(
            (code, &report["counts"]["killed"]),
            (0, &json!(2)),
            "{report:#}"
        );
    }
}

#[test]
fn only_a_request_with_a_new_file_asks_for_the_survivors_of_a_renamed_one() {
    let lab = Lab::new();
    lab.write("src/limit.sh", BASE);
    lab.write("src/o.sh", "echo 1\n");
    lab.commit();
    lab.write("src/limit.sh", HEAD);
    lab.write("src/o.sh", "echo 2\n");
    lab.commit();
    let config = lab.config_with("[limits]", "[limits]\nprompt_bytes = 170");
    lab.generator(&answer(&[mutant(SURVIVOR[0], SURVIVOR[1])]));
    assert_eq!(lab.check_with(&config).0, 1);
    git(&lab.repo(), &["mv", "src/limit.sh", "src/new.sh"]);
    lab.change(&[
        ("src/new.sh", &HEAD.replace("-lt 3", "-lt \"3\"")),
        ("test.sh", &TEST.replace("limit.sh", "new.sh")),
    ]);
    let requests = lab.path("requests");
    fs::create_dir(&requests).unwrap();
    let script = format!(
        "#!/bin/sh\ncat > $(mktemp {}/XXXXXX)\ncat {}\n",
        requests.display(),
        lab.path("answer").display()
    );
    fs::write(lab.path("generator"), script).unwrap();
    lab.check_with(&config);
    let requests: Vec<String> = fs::read_dir(requests)
        .unwrap()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    let asks = |file: &str| {
        let mut own = requests
            .iter()
            .filter(|r| r.contains(&format!("FILE {file}")));
        own.any(|r| r.contains("in an earlier version"))
    };
    assert!(asks("src/new.sh") && !asks("src/o.sh"), "{requests:#?}");
}

#[test]
fn a_link_is_never_shown_as_a_test() {
    let lab = Lab::new();
    std::os::unix::fs::symlink("limit-link-target", lab.repo().join("link_test.sh")).unwrap();
    let ignore = "ignore = [\"test.sh\"";
    let config = with_tests(&lab, "\"*.sh\"");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, text.replace(ignore, "ignore = [\"*.sh\"")).unwrap();
    lab.change(&[]);
    advise(&lab, &config);
    let request = fs::read_to_string(lab.path("request")).unwrap();
    assert!(request.contains("allow 3") && !request.contains("limit-link-target"));
}

#[test]
fn every_test_command_gets_its_turn_and_its_time() {
    let lab = Lab::new();
    let config = lab.config_with(
        "[[\"sh\", \"test.sh\"]]",
        "[[\"sleep\", \"0.3\"], [\"sh\", \"test.sh\"]]",
    );
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["counts"]["killed"]),
        (0, &json!(2)),
        "{report:#}"
    );
    assert!(report["mutants"][0]["test_ms"].as_u64().unwrap() >= 300);
}

fn output(mut command: Command) -> (i32, String, String) {
    let out = command.output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (
        out.status.code().unwrap(),
        text(out.stdout),
        text(out.stderr),
    )
}

/// A test that also fails in the runs named in `flaky`, counted from the first clean run.
fn flaky_test(
    lab: &Lab,
    test: &str,
    flaky: &str,
) {
    let runs = lab.path("runs");
    let count = format!(
        "echo x >> {0}\ncase $(($(wc -l < {0}))) in {flaky}) exit 1;; esac\n",
        runs.display()
    );
    lab.change(&[("test.sh", &(count + test))]);
}

const WEAK: &str = ". ./src/limit.sh\nallow 1 || exit 1\nallow 9 && exit 1\nexit 0\n";

#[test]
fn a_test_that_fails_only_once_kills_nothing() {
    let lab = Lab::new();
    flaky_test(&lab, WEAK, "2");
    lab.generator(&answer(&[mutant("-lt 3", "-le 3")]));
    let (code, text, _) = output(lab.command("check"));
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("survived, the tests failed once and passed once"),
        "{text}"
    );
    let report: Value =
        serde_json::from_slice(&fs::read(lab.path("report.json")).unwrap()).unwrap();
    assert_eq!(report["mutants"][0]["flaky"], true);
}

#[test]
fn every_kill_of_a_passing_run_is_seen_twice() {
    let lab = Lab::new();
    flaky_test(&lab, TEST, "none");
    let (code, report) = lab.check();
    assert_eq!((code, &report["kills_confirmed"]), (0, &json!(true)));
    assert_eq!(report["mutants"][0].get("flaky"), None);
    // One clean run before and one after, and two for each of the two mutants.
    let runs = fs::read_to_string(lab.path("runs")).unwrap();
    assert_eq!(runs.lines().count(), 6);
}

#[test]
fn a_survivor_ends_the_need_for_second_runs_and_a_last_clean_run() {
    let lab = Lab::new();
    flaky_test(&lab, WEAK, "none");
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-gt 3"),
        mutant("-lt 3", "-lt 0"),
    ]));
    let (code, report) = lab.check();
    assert_eq!(
        (
            code,
            &report["counts"]["killed"],
            &report["kills_confirmed"]
        ),
        (1, &json!(2), &json!(false)),
        "{report:#}"
    );
    let runs = || {
        fs::read_to_string(lab.path("runs"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(runs(), 4);

    // The same mutant does not count once a reviewer dismissed it, so the kill has to be certain again.
    let (code, report) = lab.dismiss(&report["mutants"][0]["id"]);
    assert_eq!((code, &report["kills_confirmed"]), (0, &json!(true)));
    assert_eq!(runs(), 4 + 7);
}

#[test]
fn a_kill_beside_a_survivor_does_not_settle_an_earlier_survivor() {
    let lab = Lab::new();
    lab.change(&[("test.sh", WEAK)]);
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 03"),
        mutant("-lt 3", "-gt 3"),
    ]));
    assert_eq!(lab.check().1["counts"]["survived"], 2);
    let open = || {
        let plan: Value =
            serde_json::from_slice(&fs::read(lab.path("plan.json")).unwrap()).unwrap();
        let mutants = plan["files"]["src/limit.sh"]["mutants"]
            .as_array()
            .unwrap()
            .clone();
        mutants.iter().filter(|m| m["open"] == json!(true)).count()
    };
    lab.change(&[("test.sh", TEST)]);
    let (code, report) = lab.check();
    assert_eq!((code, &report["counts"]["killed"]), (1, &json!(2)));
    assert_eq!(open(), 2);

    // Without the other survivor the kill is confirmed, and it settles this one.
    assert_eq!(lab.dismiss(&report["mutants"][1]["id"]).0, 0);
    assert_eq!(open(), 1);
}

#[test]
fn a_mutant_that_hangs_only_in_the_second_run_is_a_timeout() {
    let lab = Lab::new();
    let runs = lab.path("runs");
    let test = format!(
        "echo x >> {0}\ncase $(($(wc -l < {0}))) in 2) exit 1;; 3) sleep 30;; esac\n{TEST}",
        runs.display()
    );
    lab.change(&[("test.sh", &test)]);
    lab.generator(&answer(&[mutant("-lt 3", "-le 3")]));
    let (code, report) = lab.check();
    assert_eq!((code, &report["verdict"]), (3, &json!("TIMEOUT")));
}

#[test]
fn equal_commits_are_a_wrong_argument() {
    let lab = Lab::new();
    for name in ["baseline", "check", "advise"] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
        command
            .args([name, "--base", "main", "--head", "main", "--repo"])
            .arg(lab.repo());
        command.arg("--out").arg(lab.path("report.json"));
        if name != "baseline" {
            command.arg("--plan").arg(lab.path("plan.json"));
        }
        let (code, _, error) = output(command);
        assert_eq!(code, 2, "{name}");
        assert!(error.contains("same commit") && error.contains("HEAD~1"));
    }
}

#[test]
fn the_report_replaces_only_a_report() {
    let lab = Lab::new();
    let out = lab.path("report.json");
    for text in ["", "my notes", "{\"tool\": \"other 1\"}", "{}"] {
        fs::write(&out, text).unwrap();
        assert_eq!(output(lab.command("check")).0, 2, "{text}");
        assert_eq!(fs::read_to_string(&out).unwrap(), text);
    }
    assert_eq!(lab.calls(), 0);
    fs::remove_file(&out).unwrap();
    assert_eq!(lab.check().0, 0);
    assert_eq!(lab.check().0, 0);

    fs::remove_file(&out).unwrap();
    std::os::unix::fs::symlink(lab.path("plan.json"), &out).unwrap();
    assert_eq!(output(lab.command("check")).0, 2);
    assert!(lab.path("plan.json").exists());
}

#[test]
fn a_survivor_is_explained_in_the_terminal() {
    let lab = Lab::new();
    lab.change(&[("test.sh", "exit 0\n")]);
    lab.generator(&answer(&[
        json!({"file": "src/limit.sh", "search": "-lt 3", "replace": "-le 3", "rationale": "3 is \u{1b}[31mallowed"}),
    ]));
    let (code, text, error) = output(lab.command("check"));
    assert_eq!(code, 1);
    assert!(
        error.contains("\nmutant 1 of 1: src/limit.sh:3 survived\n"),
        "{error}"
    );
    let report = lab.path("report.json");
    assert_eq!(
        text,
        format!(
            "SURVIVORS: 1 mutant(s) survived, 0 had no test\n\nsrc/limit.sh:3: survived\n  3 is allowed\n  - -lt 3\n  + -le 3\n\n\
             Next: write a test that fails on each of these bugs, commit it, and run the same command again with the same \
             --plan and with --base {}\nReport: {}\n",
            git(&lab.repo(), &["rev-parse", "main~1"]),
            report.display()
        )
    );
}

#[test]
fn a_blocked_run_shows_the_command_and_its_last_lines() {
    let lab = Lab::new();
    lab.change(&[("test.sh", "seq 1 40; echo no database >&2; exit 1\n")]);
    let (code, text, _) = output(lab.command("check"));
    assert_eq!(code, 4);
    assert!(text.starts_with("BLOCKED: "), "{text}");
    assert!(text.contains("\nCommand: sh test.sh\n"), "{text}");
    assert!(
        text.contains("  | 40\n") && !text.contains("  | 5\n"),
        "{text}"
    );
    assert!(text.contains("  | no database\n"), "{text}");
    assert!(
        text.contains("\nNext: run the command in a fresh clone of this commit"),
        "{text}"
    );
}

#[test]
fn a_survivor_and_an_unclear_mutant_are_both_shown() {
    let lab = Lab::new();
    lab.change(&[(
        "test.sh",
        ". ./src/limit.sh\nallow 1 || exit 7\nallow 9 && exit 1\nexit 0\n",
    )]);
    lab.generator(&answer(&[
        mutant("-lt 3", "-lt 1"),
        mutant("-lt 3", "-le 3"),
    ]));
    let (code, text, _) = output(lab.command("check"));
    assert_eq!(code, 1);
    assert!(text.contains("src/limit.sh:3: survived"), "{text}");
    assert!(text.contains("src/limit.sh:3: no clear result"), "{text}");
    assert!(text.contains("\nAlso: src/limit.sh:3: "), "{text}");
    assert!(text.contains("exited 7"), "{text}");
}

#[test]
fn a_pass_names_what_it_does_not_cover() {
    let lab = Lab::new();
    lab.change(&[("src/z.sh", "echo 1\n")]);
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 2"),
        mutant("-lt 3", "-lt 03"),
    ]));
    let (_, report) = lab.check();
    lab.dismiss(&report["mutants"][2]["id"]);
    let mut command = lab.command("check");
    command.arg("--dismissals").arg(lab.path("d.json"));
    let (code, text, _) = output(command);
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("Dismissed by a reviewer: 1 mutant(s)\n"),
        "{text}"
    );
    assert!(
        text.contains("Changed files without a killed mutant: src/z.sh\n"),
        "{text}"
    );
}

#[test]
fn uncommitted_changes_are_named() {
    let lab = Lab::new();
    lab.write("test.sh", "exit 0\n");
    lab.write("new.sh", "exit 0\n");
    let (code, _, error) = output(lab.command("check"));
    let warning = "warning: uncommitted changes are not tested: test.sh, new.sh\n";
    assert_eq!((code, error.contains(warning)), (0, true), "{error}");
    // They say nothing about another commit.
    git(&lab.repo(), &["checkout", "-qf", "--detach", "main~1"]);
    assert!(!output(lab.command("check")).2.contains("warning"));
}

#[test]
fn a_failed_call_does_not_lose_the_answers_that_are_paid() {
    let lab = Lab::new();
    let config = two_requests(&lab);
    let root = lab.dir.path().display();
    let script = |z: &str| {
        let text = format!(
            "#!/bin/sh\ncat > {root}/r-$$\nif grep -q 'FILE src/z.sh' {root}/r-$$; then echo z >> {root}/calls; {z}; fi\n\
             echo limit >> {root}/calls\ncat {root}/answer\n"
        );
        fs::write(lab.path("generator"), text).unwrap();
    };
    // It fails when the other answer is there.
    let other = format!("grep -q limit {root}/calls");
    script(&format!(
        "for i in $(seq 300); do {other} && break; sleep 0.1; done; sleep 1; exit 1"
    ));
    let (code, report) = lab.check_with(&config);
    assert_eq!((code, lab.calls()), (4, 2), "{report:#}");
    let plan = fs::read_to_string(lab.path("plan.json")).unwrap();
    assert!(
        plan.contains("-le 3") && !plan.contains("src/z.sh"),
        "{plan}"
    );

    let answer = "echo '{\"schema\":1,\"mutants\":[{\"file\":\"src/z.sh\",\"search\":\"echo 1\",\"replace\":\"echo 2\"}]}'";
    script(&format!("{answer}; exit 0"));
    let (_, report) = lab.check_with(&config);
    assert_eq!(report["plan"]["calls"], 1, "{report:#}");
    assert_eq!(report["mutants"].as_array().unwrap().len(), 3);
}

#[test]
fn a_failed_run_keeps_every_mutant_of_other_code() {
    let lab = Lab::new();
    assert_eq!(lab.check().0, 0);
    // Without its test, one of the saved mutants would survive now.
    lab.change(&[("test.sh", ". ./src/limit.sh\nallow 2 || exit 1\nexit 0\n")]);
    let was = git(&lab.repo(), &["rev-parse", "main"]);
    lab.change(&[("src/limit.sh", &HEAD.replace("-lt 3", "-lt 4"))]);
    lab.generator("not json");
    assert_eq!(lab.check().0, 4);
    git(&lab.repo(), &["reset", "-q", "--hard", &was]);
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

/// A test that prints a Jest report. The state of each run comes from the list, and the last one is repeated.
fn jest_runs(
    lab: &Lab,
    states: &str,
) -> PathBuf {
    let runs = lab.path("runs");
    let script = format!(
        "echo x >> {0}\nn=$(($(wc -l < {0})))\nset -- {states}\n[ $n -le $# ] || n=$#\nshift $((n - 1))\n\
         case $1 in pass) suite=passed; cases='{{\"fullName\":\"t\",\"status\":\"passed\"}}';;\n\
         fail) suite=failed; cases='{{\"fullName\":\"t\",\"status\":\"failed\"}}';;\n\
         *) suite=failed; cases=;; esac\n\
         echo '{{\"testResults\":[{{\"name\":\"f\",\"status\":\"'$suite'\",\"assertionResults\":['$cases']}}]}}' > $OUT\n\
         [ $suite = passed ]\n",
        runs.display()
    );
    lab.change(&[("test.sh", &script)]);
    let config = lab.config_with(
        r#"[["sh", "test.sh"]]"#,
        r#"[["sh", "-c", "OUT={report} sh test.sh"]]"#,
    );
    let text = fs::read_to_string(&config).unwrap();
    let old = r#"evidence = { format = "exit-code", killed = [1], no_tests = [4] }"#;
    assert!(text.contains(old));
    let text = text.replace(old, r#"evidence = { format = "jest-json" }"#);
    fs::write(&config, text).unwrap();
    config
}

#[test]
fn a_crash_that_happens_only_once_hides_no_survivor() {
    for (states, code, status) in [
        ("pass crash pass", 1, "survived"),
        ("pass crash crash pass", 4, "check_failed"),
        ("pass fail fail pass", 0, "killed"),
    ] {
        let lab = Lab::new();
        let config = jest_runs(&lab, states);
        let text = fs::read_to_string(&config).unwrap();
        let text = text.replace("[limits]", "[limits]\nmin_killed = 1");
        fs::write(&config, text).unwrap();
        lab.generator(&answer(&[mutant("-lt 3", "-le 3")]));
        let (got, report) = lab.check_with(&config);
        assert_eq!(got, code, "{states}: {report:#}");
        assert_eq!(report["mutants"][0]["status"], status, "{states}");
    }
    for states in ["pass crash fail pass", "pass fail crash pass"] {
        let lab = Lab::new();
        let config = jest_runs(&lab, states);
        lab.generator(&answer(&[mutant("-lt 3", "-le 3")]));
        let (code, report) = lab.check_with(&config);
        assert_eq!(
            (code, &report["failure"]["stage"]),
            (4, &json!("test")),
            "{states}: {report:#}"
        );
    }
}

#[test]
fn a_moved_base_does_not_hide_the_open_survivors() {
    let lab = with_a_survivor();
    assert_eq!(lab.check().0, 1);
    lab.write("test.sh", "exit 0\n");
    lab.commit();
    let (code, report) = lab.check();
    let reason = report["reason"].as_str().unwrap();
    assert_eq!((code, &report["verdict"]), (0, &json!("NOT_APPLICABLE")));
    assert!(
        reason.ends_with("Earlier survivors that this run did not settle: 1"),
        "{reason}"
    );
}

#[test]
fn a_report_and_a_new_plan_need_two_files() {
    let lab = Lab::new();
    fs::create_dir(lab.path("folder")).unwrap();
    std::os::unix::fs::symlink(lab.dir.path(), lab.path("link")).unwrap();
    for name in [
        "folder/../plan.json",
        "link/plan.json",
        "link/new/plan.json",
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
        command.args(["check", "--base", "main~1", "--head", "main", "--repo"]);
        command.arg(lab.repo()).arg("--out").arg(lab.path(name));
        let plan = if name.contains("new") {
            "new/plan.json"
        } else {
            "plan.json"
        };
        command.arg("--plan").arg(lab.path(plan));
        assert_eq!(output(command).0, 2, "{name}");
        assert!(!lab.path(plan).exists());
    }
}

#[test]
fn a_report_that_cannot_be_written_stops_the_run_before_it_starts() {
    let lab = Lab::new();
    fs::write(lab.path("file"), "x").unwrap();
    for name in ["file/report.json", "missing/"] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
        command.args(["check", "--base", "main~1", "--head", "main", "--repo"]);
        command.arg(lab.repo()).arg("--out").arg(lab.path(name));
        command.arg("--plan").arg(lab.path("plan.json"));
        assert_eq!(output(command).0, 2, "{name}");
    }
    assert_eq!(lab.calls(), 0);
}

#[test]
fn names_and_reasons_cannot_write_a_verdict() {
    let lab = Lab::new();
    lab.change(&[("test.sh", "exit 0\n"), ("a\nPASS: ok", "x")]);
    let (_, text, _) = output(lab.command("check"));
    assert!(text.starts_with("BLOCKED: no target or ignore rule covers: a PASS: ok\n"));
    assert!(text.contains("pass --config"), "{text}");
    lab.change(&[("test.sh", "exit 0\n")]);
    git(&lab.repo(), &["rm", "-q", "a\nPASS: ok"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    lab.generator(&answer(&[json!({"file": "src/limit.sh", "search": "-lt 3", "replace": "-le 3", "rationale": "x\n\nPASS: ok"})]));
    let (_, text, _) = output(lab.command("check"));
    assert!(text.contains("\n  x PASS: ok\n"), "{text}");
}

#[test]
fn a_flaky_survivor_asks_for_a_reliable_test() {
    let lab = Lab::new();
    flaky_test(&lab, WEAK, "2");
    lab.generator(&answer(&[mutant("-lt 3", "-le 3")]));
    let (_, text, _) = output(lab.command("check"));
    assert!(
        text.contains("\nNext: one of your tests fails only some of the time"),
        "{text}"
    );
}

#[test]
fn a_renamed_file_is_paid_once_when_another_call_fails() {
    let lab = with_a_survivor();
    assert_eq!(lab.check().0, 1);
    let config = two_requests(&lab);
    git(&lab.repo(), &["mv", "src/limit.sh", "src/new.sh"]);
    let head = fs::read_to_string(lab.repo().join("test.sh")).unwrap();
    lab.change(&[("test.sh", &head.replace("limit.sh", "new.sh"))]);
    let root = lab.dir.path().display();
    let new = "echo '{\"schema\":1,\"mutants\":[{\"file\":\"src/new.sh\",\"search\":\"-lt 3\",\"replace\":\"-lt 1\"}]}'";
    let script = format!(
        "#!/bin/sh\ncat > {root}/r-$$\nif grep -q 'FILE src/z.sh' {root}/r-$$; then\n\
         for i in $(seq 300); do [ -e {root}/paid ] && break; sleep 0.1; done; sleep 1; exit 1; fi\n\
         echo call >> {root}/paid\n{new}\n"
    );
    fs::write(lab.path("generator"), script).unwrap();
    for _ in 0..3 {
        assert_eq!(lab.check_with(&config).0, 4);
    }
    let paid = fs::read_to_string(lab.path("paid")).unwrap();
    assert_eq!(paid.lines().count(), 1);
}

#[test]
fn a_moved_survivor_reopens_the_same_edit_in_its_new_file() {
    let lab = Lab::new();
    lab.change(&[("src/copy.sh", HEAD), ("test.sh", WEAK)]);
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-gt 3"),
    ]));
    assert_eq!(lab.check().0, 1);
    let plan = lab.path("plan.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&plan).unwrap()).unwrap();
    let mut closed = mutant("-lt 3", "-le 3");
    closed["file"] = json!("src/copy.sh");
    saved["files"]["src/copy.sh"]["mutants"] = json!([closed]);
    fs::write(&plan, saved.to_string()).unwrap();

    git(&lab.repo(), &["rm", "-q", "src/limit.sh"]);
    let weak = WEAK.replace("limit.sh", "copy.sh");
    let code = format!("{HEAD}# end\n");
    lab.change(&[("src/copy.sh", &code), ("test.sh", &weak)]);
    let mut others = [mutant("-lt 3", "-gt 3"), mutant("-lt 3", "-lt 0")];
    for other in &mut others {
        other["file"] = json!("src/copy.sh");
    }
    lab.generator(&answer(&others));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

#[test]
fn a_survivor_follows_its_code_into_a_file_that_was_there_before() {
    let lab = with_a_survivor();
    assert_eq!(lab.check().0, 1);
    let body = fs::read_to_string(lab.repo().join("src/limit.sh")).unwrap();
    let test = fs::read_to_string(lab.repo().join("test.sh")).unwrap();
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    lab.change(&[("src/old.sh", "echo old >/dev/null\n")]);
    git(&lab.repo(), &["rm", "-q", "src/limit.sh"]);
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/old.sh", &body);
    lab.write("src/added.sh", "echo 1\n");
    lab.write("test.sh", &test.replace("limit.sh", "old.sh"));
    lab.commit();
    let mut other = mutant("-lt 3", "-gt 3");
    other["file"] = json!("src/old.sh");
    lab.generator(&answer(&[other]));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
    assert_eq!(report["plan"]["outdated_survivors"], json!([]));
}

#[test]
fn a_pass_names_a_survivor_that_it_did_not_test() {
    let lab = with_a_survivor();
    assert_eq!(lab.check().0, 1);
    let code = fs::read_to_string(lab.repo().join("src/limit.sh")).unwrap();
    lab.write(
        "src/limit.sh",
        &format!("{code}more() {{\n  [ \"$1\" = 7 ]\n}}\n"),
    );
    let test = fs::read_to_string(lab.repo().join("test.sh")).unwrap();
    let more = test.replace("exit 0", "more 7 || exit 1\nmore 8 && exit 1\nexit 0");
    lab.write("test.sh", &more);
    lab.commit();
    lab.generator(&answer(&[mutant("= 7", "= 8"), mutant("= 7", "= 9")]));
    let (code, report) = lab.check();
    let reason = report["reason"].as_str().unwrap();
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("PASS")),
        "{report:#}"
    );
    assert!(reason.ends_with("this run did not settle: 1"), "{reason}");
}

#[test]
fn a_check_that_fails_only_once_hides_no_survivor() {
    let lab = Lab::new();
    lab.change(&[("test.sh", "exit 0\n")]);
    let runs = lab.path("runs");
    let check = format!(
        r#"["sh", "-c", "echo x >> {0}; [ $(wc -l < {0}) != 2 ] || {{ echo syntax error; exit 1; }}"]"#,
        runs.display()
    );
    let config = lab.config_with(r#"["sh", "-n", "{file}"]"#, &check);
    lab.generator(&answer(&[mutant("-lt 3", "-le 3")]));
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (
            code,
            &report["mutants"][0]["status"],
            &report["mutants"][0]["flaky"]
        ),
        (1, &json!("survived"), &json!(true)),
        "{report:#}"
    );
}

#[test]
fn a_file_with_only_broken_mutants_is_tested_again_after_the_run() {
    let lab = Lab::new();
    let broken = lab.path("broken");
    // The first mutant of z.sh leaves something behind that breaks its check for good.
    let check = format!(
        r#"["sh", "-c", "grep -q 'echo 2' {{file}} && : > {0}; case {{file}} in *z.sh) [ ! -e {0} ] || {{ echo syntax error; exit 1; }};; esac"]"#,
        broken.display()
    );
    lab.change(&[("src/z.sh", "echo 1\n")]);
    let config = lab.config_with(r#"["sh", "-n", "{file}"]"#, &check);
    lab.generator(&answer(&[
        json!({"file": "src/z.sh", "search": "echo 1", "replace": "echo 2"}),
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 2"),
    ]));
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("check")),
        "{report:#}"
    );
}

#[test]
fn the_config_in_use_is_not_called_untested() {
    let lab = Lab::new();
    lab.write(
        "other.toml",
        &fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap(),
    );
    let mut command = lab.command("check");
    command.arg("--config").arg(lab.repo().join("other.toml"));
    assert!(!output(command).2.contains("warning"));
}

#[test]
fn a_generator_that_is_not_found_is_a_question_of_path() {
    let lab = Lab::new();
    let script = "#!/bin/sh\nexec /usr/bin/env no-such-generator\n";
    fs::write(lab.path("generator"), script).unwrap();
    let (code, text, _) = output(lab.command("check"));
    assert_eq!(code, 4);
    assert!(text.contains("\nNext: put the generator"), "{text}");
}

#[test]
fn advice_with_a_gap_still_confirms_its_kills() {
    let lab = Lab::new();
    lab.change(&[("test.sh", WEAK)]);
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-gt 3"),
    ]));
    let (code, report) = advise(&lab, &with_tests(&lab, "\"*.sh\""));
    assert_eq!(
        (code, &report["verdict"], &report["kills_confirmed"]),
        (0, &json!("GAPS"), &json!(true)),
        "{report:#}"
    );
}

#[test]
fn a_dismissed_flaky_survivor_gives_no_advice() {
    let lab = Lab::new();
    // The first mutant fails once in both runs of saboteur.
    flaky_test(&lab, WEAK, "2|6");
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 03"),
    ]));
    let (_, report) = lab.check();
    assert_eq!(report["mutants"][0]["flaky"], true, "{report:#}");
    assert_eq!(lab.dismiss(&report["mutants"][0]["id"]).0, 1);
    let mut command = lab.command("check");
    command.arg("--dismissals").arg(lab.path("d.json"));
    fs::write(lab.path("runs"), "x\nx\nx\nx\n").unwrap();
    let (_, text, _) = output(command);
    assert!(text.contains("\nNext: write a test that fails"), "{text}");
    let report: Value =
        serde_json::from_slice(&fs::read(lab.path("report.json")).unwrap()).unwrap();
    assert_eq!(report["mutants"][0]["flaky"], true, "{report:#}");
}

#[test]
fn the_last_clean_run_gets_the_full_baseline_time() {
    succeeds_with_a_limit(|seconds| {
        let lab = Lab::new();
        // The first clean run leaves too little of the limit for another one.
        slow_when_clean(&lab, seconds);
        let limit = format!("[limits]\nbaseline_secs = {}", seconds * 2 - 1);
        lab.check_with(&lab.config_with("[limits]", &limit))
    });
}

/// The config with a Rust target beside the shell one.
fn with_rust(lab: &Lab) {
    fs::create_dir(lab.repo().join("rust")).unwrap();
    lab.config(
        "[[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"rust/*.rs\"]\n\
         test = [[\"true\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
    );
}

#[test]
fn rust_code_that_cannot_be_read_is_never_called_unchanged() {
    let lab = Lab::new();
    with_rust(&lab);
    // Rust skips the first line, but its open quote hides the tokens after it.
    lab.write("rust/a.rs", "#!/bin/run \"\nfn a() -> u8 { 1 }\n");
    lab.commit();
    lab.write("rust/a.rs", "#!/bin/run \"\nfn a() -> u8 { 2 }\n");
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("baseline")),
        "{report:#}"
    );
}

#[test]
fn a_deleted_rust_file_that_is_not_text_is_blocked() {
    let lab = Lab::new();
    with_rust(&lab);
    fs::write(lab.repo().join("rust/a.rs"), b"// \xff\nfn a() {}\n").unwrap();
    lab.commit();
    fs::remove_file(lab.repo().join("rust/a.rs")).unwrap();
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("nothing_to_mutate")),
        "{report:#}"
    );
}

#[test]
fn the_generator_gets_only_the_variables_it_is_allowed() {
    let lab = Lab::new();
    let answer = answer(&[mutant("-lt 3", "-le 3"), mutant("-lt 3", "-lt 2")]);
    let script = format!("#!/bin/sh\n[ -z \"$PRIVATE\" ] || exit 1\necho '{answer}'\n");
    fs::write(lab.path("generator"), script).unwrap();
    let mut command = lab.command("check");
    command.env("PRIVATE", "x");
    let (code, report) = lab.finish(command);
    assert_eq!(code, 0, "{report:#}");
}

/// Six changed files, each in a request of its own.
fn six_requests(lab: &Lab) -> PathBuf {
    let files: Vec<String> = (1..6).map(|n| format!("src/f{n}.sh")).collect();
    let files: Vec<(&str, &str)> = files.iter().map(|f| (f.as_str(), "echo 1\n")).collect();
    lab.change(&files);
    lab.config_with(
        "max_generator_calls = 3",
        "max_generator_calls = 9\nprompt_bytes = 80",
    )
}

/// Tests that wait up to thirty seconds for a condition, then fail.
fn test_after(
    lab: &Lab,
    condition: &str,
) {
    let wait = format!(
        "for i in $(seq 150); do {condition} && break; sleep 0.2; done\n{condition} || exit 1\n"
    );
    lab.change(&[("test.sh", &(wait + TEST))]);
}

#[test]
fn the_generator_works_while_the_clean_code_is_tested() {
    let lab = Lab::new();
    // The answer is also saved before the clean run ends, because a crash must not lose it.
    let plan = lab.path("plan.json");
    test_after(&lab, &format!("grep -qs -e '-le 3' {}", plan.display()));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("PASS")),
        "{report:#}"
    );
}

#[test]
fn a_failed_generator_stops_the_clean_run() {
    let lab = Lab::new();
    lab.change(&[("test.sh", &hang(&lab))]);
    fs::write(lab.path("generator"), "#!/bin/sh\nexit 3\n").unwrap();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("generator")),
        "{report:#}"
    );
    assert!(nobody_waited(&lab));
}

#[test]
fn broken_code_costs_at_most_four_calls() {
    let lab = Lab::new();
    let config = six_requests(&lab);
    // It fails a second after the fourth call, so a fifth one would have time to start.
    let calls = lab.path("calls");
    let test = format!(
        "for i in $(seq 300); do [ $(wc -l < {}) -ge 4 ] && break; sleep 0.1; done; sleep 1; exit 1\n",
        calls.display()
    );
    lab.change(&[("test.sh", &test)]);
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("baseline")),
        "{report:#}"
    );
    assert_eq!((lab.calls(), &report["plan"]["calls"]), (4, &json!(4)));
}

#[test]
fn the_other_calls_follow_when_the_clean_code_passes() {
    succeeds_with_a_limit(|limit| {
        let lab = Lab::new();
        let config = six_requests(&lab);
        // The slow clean run takes nothing from the time for the calls that waited for it.
        let slow = lab.path("slow");
        let slow = format!(
            "[ -e {0} ] || {{ touch {0}; sleep {1}; }}\n",
            slow.display(),
            limit + 1
        );
        lab.change(&[("test.sh", &(slow + TEST))]);
        let text = fs::read_to_string(&config).unwrap();
        let limits = format!("[limits]\ntotal_secs = {limit}");
        fs::write(&config, text.replace("[limits]", &limits)).unwrap();
        let (_, report) = lab.check_with(&config);
        (i32::from(lab.calls() != 6), report)
    });
}

#[test]
fn an_unclear_mutant_does_not_hide_the_ones_after_it() {
    let lab = Lab::new();
    lab.generator(&answer(&[
        mutant("[ \"$1\" -lt 3 ]", "exit 7"),
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 2"),
    ]));
    let (code, report) = lab.check();
    assert_eq!(
        (
            code,
            &report["counts"]["unclear"],
            &report["counts"]["killed"]
        ),
        (4, &json!(1), &json!(2)),
        "{report:#}"
    );
    let reason = report["reason"].as_str().unwrap();
    assert!(reason.starts_with("src/limit.sh:3: "), "{reason}");
    assert_eq!(report["mutants"][0]["status"], "unclear");
    assert_eq!(report["mutants"][0]["unclear"]["exit_code"], 7);
    assert_eq!(
        report["next"]["open_mutants"],
        json!([report["mutants"][0]["id"]])
    );
    assert_eq!(report["kills_confirmed"], false);

    // It stays open, also when the exit code is explained later and the mutant survives.
    let plan: Value = serde_json::from_slice(&fs::read(lab.path("plan.json")).unwrap()).unwrap();
    assert_eq!(plan["files"]["src/limit.sh"]["mutants"][0]["open"], true);

    let (code, report) = lab.dismiss(&report["mutants"][0]["id"]);
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("PASS")),
        "{report:#}"
    );
}

#[test]
fn clean_code_is_tested_again_after_an_unclear_mutant() {
    let lab = Lab::new();
    let flag = lab.path("broken");
    let test = format!("[ ! -e {} ] || exit 1\n{TEST}", flag.display());
    lab.change(&[("test.sh", &test)]);
    lab.generator(&answer(&[
        mutant(
            "[ \"$1\" -lt 3 ]",
            &format!(": > {}; exit 7", flag.display()),
        ),
        mutant("-lt 3", "-le 3"),
    ]));
    let (code, report) = lab.check();
    assert_eq!(
        (
            code,
            &report["failure"]["stage"],
            &report["counts"]["killed"]
        ),
        (4, &json!("baseline"), &json!(0)),
        "{report:#}"
    );
}

/// A run without `--base` and `--head`.
fn short(lab: &Lab) -> (i32, Value) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
    command.current_dir(lab.repo()).args(["check", "--plan"]);
    command.arg(lab.path("plan.json"));
    command.arg("--out").arg(lab.path("report.json"));
    command.arg("--cache-dir").arg(lab.path("cache"));
    lab.finish(command)
}

#[test]
fn a_run_without_commits_tests_the_branch() {
    let lab = Lab::new();
    let git = |args: &[&str]| git(&lab.repo(), args);
    git(&["checkout", "-qb", "work"]);
    git(&["branch", "-qf", "main", "main~1"]);
    let base = git(&["rev-parse", "main"]);
    // Main has moved on. Its new commit is not part of the change.
    git(&["checkout", "-q", "main"]);
    lab.write("other.md", "x");
    lab.commit();
    git(&["checkout", "-q", "work"]);
    let (code, report) = short(&lab);
    assert_eq!((code, &report["base"]), (0, &json!(base)), "{report:#}");
    assert_eq!(report["head"], git(&["rev-parse", "work"]));

    // What the remote calls its main branch wins over a local name.
    git(&["update-ref", "refs/remotes/origin/trunk", &base]);
    git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/trunk",
    ]);
    git(&["branch", "-qf", "main", "work"]);
    assert_eq!(short(&lab).1["base"], json!(base));
}

#[test]
fn a_main_branch_is_never_guessed() {
    let lab = Lab::new();
    let git = |args: &[&str]| git(&lab.repo(), args);
    git(&["checkout", "-qb", "work"]);
    git(&["branch", "-q", "master"]);
    let (code, message) = short(&lab);
    assert_eq!(code, 2);
    let message = message.as_str().unwrap().to_owned();
    assert!(message.contains("main and master both exist"), "{message}");

    git(&["branch", "-qD", "main", "master"]);
    let (code, message) = short(&lab);
    assert_eq!(code, 2);
    let message = message.as_str().unwrap().to_owned();
    assert!(message.contains("no main branch found"), "{message}");

    git(&["checkout", "-q", "--orphan", "main"]);
    git(&["commit", "-qm", "c"]);
    git(&["checkout", "-q", "work"]);
    let (code, message) = short(&lab);
    assert_eq!(code, 2);
    let message = message.as_str().unwrap().to_owned();
    assert!(message.contains("have no common commit"), "{message}");
}

/// The remote can have deleted the branch that it called its main branch.
#[test]
fn a_remote_main_branch_that_is_gone_is_not_used() {
    let lab = Lab::new();
    let git = |args: &[&str]| git(&lab.repo(), args);
    let gone = "refs/remotes/origin/gone";
    git(&["symbolic-ref", "refs/remotes/origin/HEAD", gone]);
    git(&["update-ref", "refs/remotes/origin/main", "main~1"]);
    let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
    command.args(["baseline", "--repo"]).arg(lab.repo());
    command.arg("--out").arg(lab.path("report.json"));
    command.arg("--cache-dir").arg(lab.path("cache"));
    let (code, _, error) = output(command);
    assert_eq!(code, 0, "{error}");
    let base = git(&["rev-parse", "main~1"]);
    let first = format!("testing 1 commit(s): {} (origin/main) to ", &base[..12]);
    assert!(error.starts_with(&first), "{error}");
}

/// Two commits that change no code. Only the choice of the commits is tested, so the run is short.
fn two_notes(lab: &Lab) {
    for text in ["one", "two"] {
        lab.write("note.md", text);
        lab.commit();
    }
}

/// The kinds of names that `git help revisions` lists, each with a second meaning that git does not mention or only warns
/// about.
#[test]
fn a_name_with_a_second_meaning_is_refused() {
    let lab = Lab::new();
    two_notes(&lab);
    let git = |args: &[&str]| git(&lab.repo(), args);
    let base = git(&["rev-parse", "main~1"]);
    let head = git(&["rev-parse", "main"]);
    let (short_base, short_head) = (&base[..8], &head[..8]);
    let described = format!("v1-0-g{short_base}");
    // Git reads this file before any tag.
    fs::write(lab.repo().join(".git/ORIG_HEAD"), format!("{base}\n")).unwrap();
    git(&["branch", "both", &base]);
    git(&["update-ref", "refs/remotes/both", &head]);
    for (tag, at) in [
        ("ORIG_HEAD", &head),
        ("both", &head),
        ("heads/main", &base),
        (short_base, &head),
        (short_head, &base),
        (&described, &head),
        ("refs/heads/gone", &base),
    ] {
        git(&["update-ref", &format!("refs/tags/{tag}"), at]);
    }
    // The same commit twice is harmless, also through a tag with a message.
    git(&["branch", "same", &base]);
    git(&["tag", "-a", "-m", "x", "same", &base]);
    git(&["branch", "-q", "--track", "topic", "refs/heads/same"]);
    // A branch in a folder has another name than the folder.
    git(&["update-ref", "refs/tags/folder", &base]);
    git(&["branch", "folder/branch", &head]);
    git(&["update-ref", &format!("refs/tags/{head}"), &base]);

    let run = |base: &str, head: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
        command.args(["baseline", "--base", base, "--head", head, "--repo"]);
        command.arg(lab.repo());
        command.arg("--out").arg(lab.path("report.json"));
        command.arg("--cache-dir").arg(lab.path("cache"));
        output(command)
    };
    for (name, other) in [
        ("ORIG_HEAD", "refs/tags/ORIG_HEAD"),
        ("both", "refs/heads/both"),
        ("both^0", "refs/tags/both"),
        ("both", "refs/remotes/both"),
        (short_base, base.as_str()),
        (&described, base.as_str()),
    ] {
        let (code, _, error) = run(name, &head);
        assert_eq!(code, 2, "{name}: {error}");
        assert!(error.contains("more than one commit"), "{name}: {error}");
        assert!(error.contains(other), "{name}: {error}");
    }
    for name in [short_head, "heads/main", "heads/main~0"] {
        let (code, _, error) = run("refs/heads/both", name);
        assert_eq!(code, 2, "{name}: {error}");
        assert!(error.contains("more than one commit"), "{name}: {error}");
    }
    for name in ["refs/heads/gone", "refs/heads/gone~0"] {
        let (code, _, error) = run(name, &head);
        assert_eq!(code, 2, "{name}: {error}");
        assert!(error.contains("pass a branch"), "{name}: {error}");
    }

    let tested = format!("testing 1 commit(s): {}", &base[..12]);
    for (from, to) in [
        ("same", "HEAD"),
        ("folder", "HEAD"),
        ("topic", "@"),
        ("tags/same", "refs/heads/main"),
        ("HEAD~1", &head),
        // Git ignores a tag that is called like a full hash.
        (&format!("{head}~1"), &head),
        (&format!("refs/tags/{described}~1"), "HEAD"),
    ] {
        let (code, _, error) = run(from, to);
        assert_eq!(code, 0, "{from} {to}: {error}");
        assert!(error.starts_with(&tested), "{from} {to}: {error}");
    }
}

/// The branch `prev` stands on the first commit of the change, and a tag with the same name on the second one.
#[test]
fn a_form_that_can_hide_a_second_meaning_is_refused() {
    let lab = Lab::new();
    let git = |args: &[&str]| git(&lab.repo(), args);
    git(&["branch", "same"]);
    git(&["checkout", "-qb", "prev"]);
    git(&["checkout", "-qb", "work"]);
    git(&["branch", "-q", "--set-upstream-to", "prev"]);
    git(&["config", "push.default", "upstream"]);
    two_notes(&lab);
    git(&["tag", "prev", "work~1"]);
    // The same commit now, but only the branch was somewhere else before.
    git(&["branch", "-qf", "same", "main~1"]);
    git(&["branch", "-qf", "same", "main"]);
    git(&["tag", "same", "main"]);
    let base = git(&["rev-parse", "main"]);
    fs::write(lab.repo().join(".git/FETCH_HEAD"), format!("{base}\n")).unwrap();

    let run = |base: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
        command.args(["baseline", "--base", base, "--repo"]);
        command.arg(lab.repo());
        command.arg("--out").arg(lab.path("report.json"));
        command.arg("--cache-dir").arg(lab.path("cache"));
        output(command)
    };
    for form in [
        "@{-1}",
        "@{-1}~0",
        "@{u}",
        "@{upstream}",
        "@{push}",
        "work@{u}",
        "@{1}",
        "HEAD@{1}",
        "same@{1}",
        "same^{/c}",
        "same^{commit}",
        "HEAD^{}",
        "HEAD^{/c}",
        "FETCH_HEAD",
    ] {
        // Git knows a commit for each of them.
        git(&["rev-parse", "--verify", &format!("{form}^{{commit}}")]);
        let (code, _, error) = run(form);
        assert_eq!(code, 2, "{form}: {error}");
        assert!(error.contains("pass a branch"), "{form}: {error}");
    }
    for form in [
        "main...work",
        "main..work",
        "^main",
        ":/c",
        "HEAD^!",
        "HEAD^@",
        "HEAD^-",
        "HEAD:src",
        "",
        "@{",
        "ma?n",
    ] {
        let (code, _, error) = run(form);
        assert_eq!(code, 2, "{form}: {error}");
        assert!(error.contains("is not a commit"), "{form}: {error}");
    }
    let tested = format!("testing 2 commit(s): {}", &base[..12]);
    for form in ["main", "same", "same~0", "@~2", "HEAD^^", "work^1~1", &base] {
        let (code, _, error) = run(form);
        assert_eq!(code, 0, "{form}: {error}");
        assert!(error.starts_with(&tested), "{form}: {error}");
    }
}

/// On a file system that ignores letter case, git finds the file of the branch `Main` when it looks for a packed `main`.
/// Other file systems get a git that makes the same mistake.
#[test]
fn a_branch_that_differs_only_in_letter_case_is_not_mixed_up() {
    let lab = Lab::new();
    let git = |args: &[&str]| git(&lab.repo(), args);
    let base = git(&["rev-parse", "main"]);
    git(&["checkout", "-qb", "work"]);
    two_notes(&lab);
    let wrong = git(&["rev-parse", "work~1"]);
    git(&["update-ref", "refs/remotes/origin/main", &base]);
    git(&["branch", "topic", &base]);
    git(&["pack-refs", "--all"]);
    for name in ["remotes/origin/Main", "heads/Topic"] {
        let file = lab.repo().join(".git/refs").join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, format!("{wrong}\n")).unwrap();
    }
    let mut path = std::env::var("PATH").unwrap();
    if git(&["rev-parse", "topic"]) == base {
        let bin = lab.path("bin");
        fs::create_dir(&bin).unwrap();
        let script = format!(
            "#!/bin/sh\nPATH='{path}'\nold='refs/remotes/origin/HEAD {base}'\nnew='refs/remotes/origin/HEAD {wrong}'\n\
             case \"$*\" in\n*for-each-ref*) git \"$@\" | sed \"s,^$old,$new,\"; exit ;;\n\
             *'main^{{commit}}' | *'origin^{{commit}}' | *'topic^{{commit}}') echo {wrong}; exit ;;\n\
             *' HEAD^{{commit}}' | *' @^{{commit}}') grep -q topic .git/HEAD && echo {wrong} && exit ;;\nesac\nexec git \"$@\"\n"
        );
        let file = bin.join("git");
        fs::write(&file, script).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        path = format!("{}:{path}", bin.display());
    }
    let run = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
        command.env("PATH", &path).arg("baseline").args(args);
        command.arg("--repo").arg(lab.repo());
        command.arg("--out").arg(lab.path("report.json"));
        command.arg("--cache-dir").arg(lab.path("cache"));
        output(command)
    };
    let refused = |args: &[&str]| {
        let (code, _, error) = run(args);
        assert_eq!(code, 2, "{args:?}: {error}");
        assert!(error.contains("more than one commit"), "{args:?}: {error}");
        assert!(error.contains(&base[..12]), "{args:?}: {error}");
        assert!(error.contains(&wrong[..12]), "{args:?}: {error}");
    };
    refused(&[]);
    let remote = "refs/remotes/origin/HEAD";
    git(&["symbolic-ref", remote, "refs/remotes/origin/main"]);
    refused(&[]);
    for name in ["origin/main", "origin", "topic", "refs/heads/topic~0"] {
        refused(&["--base", name]);
    }
    let (code, _, error) = run(&["--base", &base]);
    assert_eq!(code, 0, "{error}");
    let first = git(&["rev-parse", "main~1"]);
    git(&["symbolic-ref", "HEAD", "refs/heads/topic"]);
    for name in ["HEAD", "@"] {
        refused(&["--base", &first, "--head", name]);
    }
    git(&["checkout", "-qf", "--detach", "work"]);
    let (code, _, error) = run(&["--base", &base]);
    assert_eq!(code, 0, "{error}");
}

/// Git prefers a tag over a branch with the same short name.
#[test]
fn a_tag_named_like_the_main_branch_does_not_shorten_the_change() {
    for (branch, tag) in [
        ("refs/heads/main", "main"),
        ("refs/heads/master", "master"),
        ("refs/remotes/origin/main", "origin/main"),
        ("refs/remotes/origin/master", "origin/master"),
        ("refs/remotes/origin/trunk", "origin/trunk"),
        // Not even the full name is safe when no such branch exists.
        ("refs/heads/main", "refs/remotes/origin/main"),
        ("refs/heads/master", "refs/heads/main"),
    ] {
        let lab = Lab::new();
        let git = |args: &[&str]| git(&lab.repo(), args);
        git(&["checkout", "-qb", "work"]);
        let base = git(&["rev-parse", "main"]);
        git(&["branch", "-qD", "main"]);
        git(&["update-ref", branch, &base]);
        if tag == "origin/trunk" {
            git(&["symbolic-ref", "refs/remotes/origin/HEAD", branch]);
        }
        two_notes(&lab);
        git(&["tag", tag, "work~1"]);
        let (code, report) = short(&lab);
        assert_eq!(
            (code, &report["base"], &report["commits"]),
            (0, &json!(base), &json!(2)),
            "{tag}: {report:#}"
        );
    }
}

#[test]
fn a_name_for_a_tag_and_a_branch_is_refused() {
    let lab = Lab::new();
    two_notes(&lab);
    let git = |args: &[&str]| git(&lab.repo(), args);
    git(&["checkout", "-qb", "work"]);
    git(&["branch", "-qf", "main", "main~1"]);
    git(&["tag", "main", "work"]);
    git(&["tag", "work", "refs/heads/main"]);
    git(&["branch", "user@work", "refs/heads/work"]);
    // The name of a remote stands for its main branch.
    git(&["branch", "origin", "refs/heads/work"]);
    let remote = "refs/remotes/origin/main";
    git(&["update-ref", remote, "refs/heads/main"]);
    git(&["symbolic-ref", "refs/remotes/origin/HEAD", remote]);
    let run = |base: &str, head: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
        command.args(["check", "--base", base, "--head", head, "--repo"]);
        command
            .arg(lab.repo())
            .arg("--plan")
            .arg(lab.path("plan.json"));
        command.arg("--out").arg(lab.path("report.json"));
        command.arg("--cache-dir").arg(lab.path("cache"));
        output(command)
    };
    for (base, head) in [
        ("main", "HEAD"),
        ("main^0", "HEAD"),
        ("main~0", "HEAD"),
        ("refs/heads/main", "work"),
        ("refs/heads/main", "origin"),
    ] {
        let (code, _, error) = run(base, head);
        assert_eq!(code, 2, "{base} {head}: {error}");
        assert!(error.contains("more than one commit"), "{error}");
        assert!(error.contains("refs/heads/"), "{error}");
        let other = ["refs/tags/", "refs/remotes/origin/HEAD"];
        assert!(other.iter().any(|name| error.contains(name)), "{error}");
    }
    // An `@` alone belongs to the name, and only one branch has this one.
    for head in ["refs/heads/work", "user@work"] {
        let (code, _, error) = run("refs/heads/main", head);
        assert_eq!(code, 0, "{head}: {error}");
    }
}

#[test]
fn the_report_says_what_to_run_next() {
    let lab = Lab::new();
    lab.change(&[("test.sh", WEAK)]);
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-gt 3"),
    ]));
    let config = fs::read(lab.repo().join("saboteur.toml")).unwrap();
    fs::write(lab.path("config.toml"), config).unwrap();
    fs::write(lab.path("d.json"), r#"{"schema": 1, "dismissals": {}}"#).unwrap();
    let mut first = lab.command("check");
    first.arg("--config").arg(lab.path("config.toml"));
    first.arg("--dismissals").arg(lab.path("d.json"));
    let (code, report) = lab.finish(first);
    let next = &report["next"];
    assert_eq!(code, 1, "{report:#}");
    assert_eq!(next["open_mutants"], json!([report["mutants"][0]["id"]]));
    assert!(next["action"].as_str().unwrap().starts_with("write a test"));

    // The command works as it is once the test is committed, and still covers the whole change.
    lab.write("test.sh", TEST);
    lab.commit();
    let command: Vec<&str> = next["command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    assert_eq!(command[..2], ["saboteur", "check"]);
    assert!(command.contains(&"--dismissals"), "{command:?}");
    let mut again = Command::new(env!("CARGO_BIN_EXE_saboteur"));
    again.args(&command[1..]);
    let (code, second) = lab.finish(again);
    assert_eq!((code, &second["base"]), (0, &report["base"]), "{second:#}");
    assert_eq!(
        (second["counts"]["killed"].clone(), lab.calls()),
        (json!(2), 1)
    );
    assert_eq!(second.get("next"), None);
}

#[test]
fn a_hash_as_head_is_not_repeated_in_the_next_command() {
    let lab = Lab::new();
    lab.change(&[("test.sh", "exit 1\n")]);
    let head = git(&lab.repo(), &["rev-parse", "--short", "main"]);
    let mut command = Command::new(env!("CARGO_BIN_EXE_saboteur"));
    command.args([
        "baseline", "--jobs", "2", "--base", "main~1", "--head", &head,
    ]);
    command.arg("--repo").arg(lab.repo());
    command.arg("--out").arg(lab.path("report.json"));
    command.arg("--cache-dir").arg(lab.path("cache"));
    let (code, report) = lab.finish(command);
    assert_eq!(code, 4, "{report:#}");
    let command = report["next"]["command"].to_string();
    assert!(
        command.starts_with("[\"saboteur\",\"baseline\""),
        "{command}"
    );
    assert!(command.contains("\"--head\",\"HEAD\""), "{command}");
    assert!(command.contains("\"--jobs\",\"2\""), "{command}");
}

#[test]
fn a_junit_report_names_the_failed_test() {
    let lab = Lab::new();
    use_test(
        &lab,
        &format!(
            "{}\necho '<testsuite><testcase classname=\"limit\" name=\"three\"><failure/></testcase></testsuite>' > $1\n             allow 2 || exit 1\nallow 3 && exit 1\nexit 0\n",
            TEST.lines().next().unwrap()
        ),
    );
    let config = lab.config_with("\"test.sh\"]]", "\"test.sh\", \"{report}\"]]");
    let mut command = lab.command("check");
    command.arg("--config").arg(&config);
    let (code, _, error) = output(command);
    // The clean run writes the same report. Only the exit code decides.
    assert_eq!(code, 0, "{error}");
    assert!(
        error.contains("src/limit.sh:3 killed by limit::three\n"),
        "{error}"
    );
    let report: Value =
        serde_json::from_slice(&fs::read(lab.path("report.json")).unwrap()).unwrap();
    assert_eq!(
        report["mutants"][0]["failed_tests"],
        json!(["limit::three"])
    );
}

/// The test command of the run with this number breaks these tests, by name. Later runs pass.
fn named_failures(
    lab: &Lab,
    runs: &str,
    print: &str,
) {
    let count = format!(
        "echo x >> {0}\nn=$(($(wc -l < {0})))\nset -- \"$1\" {runs}\nname=$(eval echo \"\\${{$((n + 1))}}\")\n\
         case $name in '' | pass) exit 0 ;; unnamed) exit 1 ;; esac\n{print}\nexit 1\n",
        lab.path("runs").display()
    );
    lab.change(&[("test.sh", &count)]);
}

const JUNIT: &str =
    "echo \"<testsuite><testcase name='$name'><failure/></testcase></testsuite>\" > $1";

#[test]
fn two_different_flaky_tests_are_not_a_kill() {
    for (runs, code, status) in [
        ("pass net clock", 1, "survived"),
        ("pass net clock disk", 1, "survived"),
        ("pass net clock net", 0, "killed"),
        ("pass net clock clock", 0, "killed"),
        ("pass net net", 0, "killed"),
        ("pass net unnamed clock", 1, "survived"),
        ("pass unnamed net", 1, "survived"),
        ("pass net unnamed net", 0, "killed"),
        ("pass unnamed unnamed", 0, "killed"),
    ] {
        let lab = Lab::new();
        named_failures(&lab, runs, JUNIT);
        lab.generator(&answer(&[mutant("-lt 3", "-le 3")]));
        let config = lab.config_with("\"test.sh\"]]", "\"test.sh\", \"{report}\"]]");
        let text = fs::read_to_string(&config).unwrap();
        fs::write(
            &config,
            text.replace("[limits]", "[limits]\nmin_killed = 1"),
        )
        .unwrap();
        let (got, report) = lab.check_with(&config);
        assert_eq!(
            (got, &report["mutants"][0]["status"]),
            (code, &json!(status)),
            "{runs}: {report:#}"
        );
        assert_eq!(report["mutants"][0]["flaky"] == true, code == 1, "{runs}");
    }
}

#[test]
fn the_same_test_in_two_junit_suites_is_two_tests() {
    let lab = Lab::new();
    let print = "echo \"<testsuites><testsuite name='$name'><testcase classname='API' name='connect'><failure/>\
                 </testcase></testsuite></testsuites>\" > $1";
    named_failures(&lab, "pass linux mac", print);
    lab.generator(&answer(&[mutant("-lt 3", "-le 3")]));
    let config = lab.config_with("\"test.sh\"]]", "\"test.sh\", \"{report}\"]]");
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["mutants"][0]["status"]),
        (1, &json!("survived")),
        "{report:#}"
    );
}

/// Two broken suites can be two flaky suites. The mutant that got past them must not end as one that does not build.
#[test]
fn two_different_crashed_suites_hide_no_survivor() {
    for (suites, status) in [
        ("a b", "survived"),
        ("a b c", "survived"),
        ("a b a", "check_failed"),
        ("a a", "check_failed"),
    ] {
        let lab = Lab::new();
        let config = jest_runs(&lab, "pass");
        let script = format!(
            "echo x >> {0}\nn=$(($(wc -l < {0})))\nset -- '' {suites}\nshift $((n - 1)) 2>/dev/null || shift $#\n\
             case=; state=failed; [ \"$1\" ] || {{ state=passed; case='{{\"fullName\":\"t\",\"status\":\"passed\"}}'; }}\n\
             echo '{{\"testResults\":[{{\"name\":\"'$1'\",\"status\":\"'$state'\",\"assertionResults\":['$case']}}]}}' > $OUT\n\
             [ $state = passed ]\n",
            lab.path("runs").display()
        );
        lab.change(&[("test.sh", &script)]);
        lab.generator(&answer(&[mutant("-lt 3", "-le 3")]));
        let (_, report) = lab.check_with(&config);
        assert_eq!(
            report["mutants"][0]["status"], status,
            "{suites}: {report:#}"
        );
    }
}

/// The deleted file comes first and needs no command. The one that is empty now breaks its test.
#[test]
fn every_file_beside_the_mutants_is_tested() {
    let lab = Lab::new();
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    fs::create_dir(lab.repo().join("b")).unwrap();
    lab.write("b/a.sh", "echo b\n");
    lab.write("b/z.sh", "echo b\n");
    lab.config(
        "[[target]]\nname = \"b\"\ninclude = [\"b/*.sh\"]\ntest = [[\"test\", \"-s\", \"{file}\"]]\n\
         evidence = { format = \"exit-code\", killed = [1] }\n",
    );
    lab.commit();
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", HEAD);
    lab.write("test.sh", TEST);
    fs::remove_file(lab.repo().join("b/a.sh")).unwrap();
    lab.write("b/z.sh", "");
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("baseline")),
        "{report:#}"
    );
}

/// The file with the survivor is back to its old text, so it is not part of the change any more.
#[test]
fn a_survivor_follows_code_out_of_a_restored_file() {
    let lab = with_a_survivor();
    lab.change(&[
        ("src/limit.sh", BASE),
        ("src/new.sh", HEAD),
        ("test.sh", &TEST.replace("limit.sh", "new.sh")),
    ]);
    let moved = caught().map(|mut m| {
        m["file"] = json!("src/new.sh");
        m
    });
    lab.generator(&answer(&moved));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
    let plan = fs::read_to_string(lab.path("plan.json")).unwrap();
    assert!(!plan.contains("src/limit.sh"), "{plan}");
}

/// The tests of the second target need a file that the change deletes.
#[test]
fn a_target_that_only_loses_a_file_is_still_tested() {
    let lab = Lab::new();
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    fs::create_dir(lab.repo().join("b")).unwrap();
    lab.write("b/dead.sh", "echo b\n");
    lab.write("b/test.sh", "sh b/dead.sh\n");
    lab.config(
        "[[target]]\nname = \"b\"\ninclude = [\"b/dead.sh\"]\ntest = [[\"sh\", \"b/test.sh\"]]\n\
         evidence = { format = \"exit-code\", killed = [1] }\n[[target]]\nname = \"tests\"\ninclude = [\"b/test.sh\"]\n\
         test = [[\"true\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
    );
    lab.commit();
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", HEAD);
    lab.write("test.sh", TEST);
    fs::remove_file(lab.repo().join("b/dead.sh")).unwrap();
    lab.commit();
    for command in ["baseline", "check"] {
        let (code, report) = lab.finish(lab.command(command));
        assert_eq!(
            (code, &report["failure"]["stage"]),
            (4, &json!("baseline")),
            "{command}: {report:#}"
        );
    }
}

/// The setup of the second target runs too, and a command that needs a file has none.
#[test]
fn a_target_without_a_line_to_mutate_is_set_up_and_tested_once() {
    for (emptied, root) in [(false, ""), (true, ""), (false, "gone")] {
        let lab = Lab::new();
        git(&lab.repo(), &["checkout", "-q", "main~1"]);
        let dir = if root.is_empty() { "b" } else { root };
        fs::create_dir(lab.repo().join(dir)).unwrap();
        lab.write(&format!("{dir}/dead.sh"), "echo b\n");
        let log = lab.path("log");
        let say = |word: &str| format!("[\"sh\", \"-c\", \"echo {word} >> {}\"]", log.display());
        lab.config(&format!(
            "[[target]]\nname = \"b\"\nroot = \"{root}\"\ninclude = [\"**/dead.sh\"]\n\
             normalize = [\"cat\"]\nsetup = [{{ run = {} }}]\ntest = [{}, {}]\n\
             evidence = {{ format = \"exit-code\", killed = [1] }}\n",
            say("setup"),
            say("file-{file}"),
            say("tests")
        ));
        lab.commit();
        git(&lab.repo(), &["checkout", "-qB", "main"]);
        lab.write("src/limit.sh", HEAD);
        lab.write("test.sh", TEST);
        if emptied {
            lab.write("b/dead.sh", "\n");
        } else {
            fs::remove_file(lab.repo().join(dir).join("dead.sh")).unwrap();
        }
        lab.commit();
        let (code, report) = with_jobs(&lab, "check", "2");
        assert_eq!(code, 0, "{report:#}");
        let reason = report["reason"].as_str().unwrap();
        assert!(reason.contains("Nothing was tested in"), "{reason}");
        let log = fs::read_to_string(log).unwrap_or_default();
        let wanted = match (emptied, root) {
            (true, _) => "setup\nfile-b/dead.sh\ntests\n",
            (false, "") => "setup\ntests\n",
            // Nothing is left of that target.
            _ => "",
        };
        assert_eq!(log, wanted);
    }
}

/// `src/limit.sh` changes as usual, and a second target loses a file or gets another text for it.
fn beside(
    target: &str,
    old: &[(&str, &str)],
    (file, text): (&str, Option<&str>),
) -> Lab {
    let lab = Lab::new();
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    fs::create_dir(lab.repo().join("b")).unwrap();
    for (name, text) in old {
        lab.write(name, text);
    }
    lab.config(&format!(
        "[[target]]\nname = \"b\"\n{target}\nevidence = {{ format = \"exit-code\", killed = [1], no_tests = [5] }}\n"
    ));
    lab.commit();
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", HEAD);
    lab.write("test.sh", TEST);
    match text {
        Some(text) => lab.write(file, text),
        None => fs::remove_file(lab.repo().join(file)).unwrap(),
    }
    lab.commit();
    lab
}

#[test]
fn a_target_beside_the_mutants_needs_a_test_that_ran() {
    let target = "include = [\"b/*.sh\"]\ntest = [[\"sh\", \"-c\", \"exit 5\"]]";
    let lab = beside(target, &[("b/a.sh", "echo 1\n")], ("b/a.sh", None));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("nothing_to_mutate")),
        "{report:#}"
    );
}

/// The module that still names the file does not build. Without that, nothing needs a test.
#[test]
fn a_deleted_file_without_code_can_break_the_build() {
    for (check, code) in [("b/b.rs", 4), ("b/lib.rs", 0)] {
        let target = format!(
            "language = \"rust\"\ninclude = [\"b/*.rs\"]\ncheck = [\"test\", \"-f\", \"{check}\"]\n\
             check_rejects = \"x\"\ntest = [[\"sh\", \"-c\", \"exit 5\"]]"
        );
        let files = [("b/b.rs", "// nothing yet\n"), ("b/lib.rs", "mod b;\n")];
        let lab = beside(&target, &files, ("b/b.rs", None));
        let (got, report) = lab.check();
        assert_eq!(got, code, "{check}: {report:#}");
    }
}

#[test]
fn a_comment_that_opens_after_a_test_module_hides_no_code() {
    let code = |price: u8| {
        format!("#[cfg(test)] mod t {{}} /* start\n// */ pub fn price() -> u8 {{ {price} }}\n")
    };
    let target = "language = \"rust\"\ninclude = [\"b/*.rs\"]\ntest = [[\"true\"]]";
    let lab = beside(target, &[("b/a.rs", &code(1))], ("b/a.rs", Some(&code(2))));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("too_few_kills")),
        "{report:#}"
    );
}

/// The only test command of the second target needs a file, and the change deletes the only one.
#[test]
fn a_target_where_no_test_can_run_is_not_proven() {
    let lab = Lab::new();
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    for file in ["b/dead.sh", "b/alive.sh"] {
        fs::create_dir_all(lab.repo().join("b")).unwrap();
        lab.write(file, "echo b\n");
    }
    lab.config(
        "[[target]]\nname = \"b\"\ninclude = [\"b/*.sh\"]\ntest = [[\"sh\", \"{file}\"]]\n\
         evidence = { format = \"exit-code\", killed = [1] }\n",
    );
    lab.commit();
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", HEAD);
    lab.write("test.sh", TEST);
    fs::remove_file(lab.repo().join("b/dead.sh")).unwrap();
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("nothing_to_mutate")),
        "{report:#}"
    );
    assert_eq!(report["counts"]["killed"], 2);
    assert!(report["reason"].as_str().unwrap().contains("in target: b"));
    let (code, report) = lab.dismiss(&report["diff_id"]);
    assert_eq!(code, 0, "{report:#}");
}

#[test]
fn a_survivor_follows_code_that_leaves_a_file() {
    let lab = with_a_survivor();
    lab.change(&[("src/limit.sh", ". ./src/new.sh\n"), ("src/new.sh", HEAD)]);
    let moved = caught().map(|mut m| {
        m["file"] = json!("src/new.sh");
        m
    });
    lab.generator(&answer(&moved));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
    assert_eq!(report["plan"]["outdated_survivors"], json!([]));
}

/// The same text on a line that the change did not touch is other code.
#[test]
fn a_survivor_moves_only_to_changed_lines() {
    let lab = Lab::new();
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    lab.change(&[("src/other.sh", HEAD)]);
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", HEAD);
    lab.write("src/other.sh", &format!("{HEAD}echo 1 >/dev/null\n"));
    lab.write("test.sh", TEST);
    lab.commit();
    lab.generator(&answer(&[mutant(SURVIVOR[0], SURVIVOR[1])]));
    assert_eq!(lab.check().0, 1);
    lab.change(&[("src/limit.sh", &HEAD.replace("-lt 3", "-lt \"3\""))]);
    lab.generator(&answer(&[
        mutant("-lt \"3\"", "-le \"3\""),
        mutant("-lt \"3\"", "-lt \"2\""),
    ]));
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(
        report["plan"]["outdated_survivors"][0]["replace"],
        SURVIVOR[1]
    );
}

#[test]
fn a_survivor_with_new_spacing_moves_only_to_changed_lines() {
    let lab = Lab::new();
    let other = HEAD.replace("-lt 3", "-lt  3");
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    lab.change(&[("src/other.sh", &other)]);
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", HEAD);
    lab.write("src/other.sh", &format!("{other}echo 1 >/dev/null\n"));
    lab.write("test.sh", TEST);
    lab.commit();
    lab.generator(&answer(&[mutant(SURVIVOR[0], SURVIVOR[1])]));
    assert_eq!(lab.check().0, 1);
    lab.change(&[("src/limit.sh", &HEAD.replace("-lt 3", "-lt \"3\""))]);
    lab.generator(&answer(&[
        mutant("-lt \"3\"", "-le \"3\""),
        mutant("-lt \"3\"", "-lt \"2\""),
    ]));
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(
        report["plan"]["outdated_survivors"][0]["replace"],
        SURVIVOR[1]
    );
}

/// The old file has an answer, the new one does not. The survivor must not get lost between them.
#[test]
fn a_moved_survivor_stays_when_the_call_for_the_new_file_fails() {
    let lab = with_a_survivor();
    let config = lab.config_with("[limits]", "[limits]\nprompt_bytes = 1100");
    let padding = format!("echo {} >/dev/null\n", "x".repeat(500));
    lab.change(&[
        ("src/limit.sh", &format!(". ./src/new.sh\n{padding}")),
        ("src/new.sh", &format!("{HEAD}{padding}")),
    ]);
    let root = lab.dir.path().display();
    let script = |fails: &str| {
        let text = format!(
            "#!/bin/sh\ncat > {root}/r-$$\nif grep -q 'FILE src/new.sh' {root}/r-$$; then\n\
             for i in $(seq 300); do grep -q old {root}/calls && break; sleep 0.1; done; sleep 1; {fails}; fi\n\
             echo old >> {root}/calls\ncat {root}/answer\n"
        );
        fs::write(lab.path("generator"), text).unwrap();
    };
    script("exit 1");
    let (code, report) = lab.check_with(&config);
    assert_eq!((code, lab.calls()), (4, 2), "{report:#}");
    script("true");
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

/// The text of the survivor also stands in a line of the old file that the change did not touch.
#[test]
fn a_survivor_follows_its_code_and_not_the_same_text() {
    let lab = Lab::new();
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    let twin = "\ntwin() {\n  [ \"$1\" -lt 3 ]\n}\n";
    lab.change(&[("src/limit.sh", &format!("{BASE}{twin}"))]);
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    // The same text twice would fit no mutant, so the change touches both functions first.
    let other = twin.replace("-lt 3", "-lt 9");
    lab.write("src/limit.sh", &format!("{HEAD}{other}"));
    lab.write("test.sh", TEST);
    lab.commit();
    lab.generator(&answer(&[mutant(SURVIVOR[0], SURVIVOR[1])]));
    assert_eq!(lab.check().0, 1);
    lab.change(&[
        ("src/limit.sh", &format!(". ./src/new.sh\n{twin}")),
        ("src/new.sh", HEAD),
    ]);
    let moved = caught().map(|mut m| {
        m["file"] = json!("src/new.sh");
        m
    });
    lab.generator(&answer(&moved));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

/// The code moved into a file that was there before, with a small edit.
#[test]
fn the_generator_is_asked_for_an_edited_survivor_without_a_new_file() {
    let lab = Lab::new();
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    lab.change(&[("src/old.sh", "echo old >/dev/null\n")]);
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", HEAD);
    lab.write("test.sh", TEST);
    lab.commit();
    lab.generator(&answer(&[mutant(SURVIVOR[0], SURVIVOR[1])]));
    assert_eq!(lab.check().0, 1);
    git(&lab.repo(), &["rm", "-q", "src/limit.sh"]);
    lab.change(&[
        ("src/old.sh", &HEAD.replace("-lt 3", "-lt \"3\"")),
        ("test.sh", &TEST.replace("limit.sh", "old.sh")),
    ]);
    let kills = ["-le \"3\"", "-lt \"2\""].map(|to| {
        let mut kill = mutant("-lt \"3\"", to);
        kill["file"] = json!("src/old.sh");
        kill
    });
    lab.generator(&answer(&kills));
    lab.check();
    let request = fs::read_to_string(lab.path("request")).unwrap();
    assert!(
        request.contains("in an earlier version") && request.contains(SURVIVOR[1]),
        "{request}"
    );
}

fn open_in_plan(lab: &Lab) -> Vec<String> {
    let plan = fs::read(lab.path("plan.json")).unwrap();
    let plan: Value = serde_json::from_slice(&plan).unwrap();
    let mut open = Vec::new();
    for (path, file) in plan["files"].as_object().unwrap() {
        let mutants = file["mutants"].as_array().unwrap().iter();
        open.extend(mutants.filter(|m| m["open"] == true).map(|_| path.clone()));
    }
    open
}

/// The tests of `more` in the first file and of the same check in `src/b.sh`.
const SAME: &str = "[ $(more) = 5 ] || exit 1\n. ./src/b.sh\nsame 2 || exit 1\nsame 3 && exit 1\ngrep -q 'lt 03' src/b.sh && exit 1\nexit 0\n";
const MORE: &str = "# far\n# far\n# far\nmore() {\n  echo 5\n}\n";

/// The next commit edits another function of the file, and the same text comes into a second file.
#[test]
fn a_survivor_outside_the_changed_lines_stays_in_its_file() {
    let lab = with_a_survivor();
    lab.write("src/limit.sh", &format!("{HEAD}{MORE}"));
    lab.write("src/b.sh", "same() {\n  [ \"$1\" -lt 3 ]\n}\n");
    lab.write("test.sh", &TEST.replace("exit 0\n", SAME));
    lab.commit();
    let mut other = mutant("-lt 3", "-le 3");
    other["file"] = json!("src/b.sh");
    lab.generator(&answer(&[mutant("echo 5", "echo 6"), other]));
    let (code, report) = phase(&lab, "--plan-only");
    let reason = report["reason"].as_str().unwrap();
    assert_eq!(code, 0, "{report:#}");
    assert!(reason.contains("did not settle: 1"), "{reason}");
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(open_in_plan(&lab), ["src/limit.sh"]);
    let reason = report["reason"].as_str().unwrap();
    assert!(reason.contains("did not settle: 1"), "{reason}");
}

#[test]
fn a_survivor_whose_exact_text_remains_ignores_other_spacing_elsewhere() {
    let lab = with_a_survivor();
    lab.write("src/limit.sh", &format!("{HEAD}{MORE}"));
    lab.write("src/b.sh", "same() {\n  [ \"$1\" -lt  3 ]\n}\n");
    lab.write("test.sh", &TEST.replace("exit 0\n", SAME));
    lab.commit();
    let mut other = mutant("-lt  3", "-le  3");
    other["file"] = json!("src/b.sh");
    lab.generator(&answer(&[mutant("echo 5", "echo 6"), other]));
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(open_in_plan(&lab), ["src/limit.sh"]);
}

#[test]
fn exact_text_on_unchanged_lines_of_another_file_rules_out_other_spacing() {
    let lab = Lab::new();
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    lab.change(&[("src/other.sh", HEAD)]);
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", HEAD);
    lab.write("src/other.sh", &format!("{HEAD}echo 1 >/dev/null\n"));
    lab.write("test.sh", TEST);
    lab.commit();
    lab.generator(&answer(&[mutant(SURVIVOR[0], SURVIVOR[1])]));
    assert_eq!(lab.check().0, 1);
    lab.change(&[
        ("src/limit.sh", &HEAD.replace("-lt 3", "-lt \"3\"")),
        ("src/b.sh", "same() {\n  [ \"$1\" -lt  3 ]\n}\n"),
    ]);
    lab.generator(&answer(&[
        mutant("-lt \"3\"", "-le \"3\""),
        mutant("-lt \"3\"", "-lt \"2\""),
    ]));
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(
        report["plan"]["outdated_survivors"][0]["replace"],
        SURVIVOR[1]
    );
}

#[test]
fn a_survivor_with_new_spacing_outside_the_changed_lines_stays_open() {
    for path in ["src/limit.sh", "src/new.sh"] {
        let lab = with_a_survivor();
        fs::remove_file(lab.repo().join("src/limit.sh")).unwrap();
        let code = HEAD.replace("-lt 3", "-lt  3");
        let test = TEST.replace("src/limit.sh", path);
        lab.write(path, &code);
        lab.write("test.sh", &test);
        lab.commit();
        lab.write(path, &format!("{code}{MORE}"));
        lab.write(
            "test.sh",
            &test.replace("exit 0\n", "[ $(more) = 5 ] || exit 1\nexit 0\n"),
        );
        lab.commit();
        let kills = ["echo 6", "echo 7"].map(|to| {
            let mut kill = mutant("echo 5", to);
            kill["file"] = json!(path);
            kill
        });
        lab.generator(&answer(&kills));
        let (status, report) = lab.check();
        assert_eq!(status, 0, "{report:#}");
        assert_eq!(open_in_plan(&lab), [path]);
        assert_eq!(report["plan"]["outdated_survivors"], json!([]));
    }
}

#[test]
fn a_survivor_in_a_file_that_was_renamed_before_the_change_stays_open() {
    let lab = with_a_survivor();
    git(&lab.repo(), &["mv", "src/limit.sh", "src/new.sh"]);
    let test = TEST.replace("limit.sh", "new.sh");
    lab.write("test.sh", &test);
    lab.commit();
    lab.write("src/new.sh", &format!("{HEAD}{MORE}"));
    lab.write("src/c.sh", "echo 1\n");
    let more = "[ $(more) = 5 ] || exit 1\n[ $(sh src/c.sh) = 1 ]\n";
    lab.write("test.sh", &test.replace("exit 0\n", more));
    lab.commit();
    let kills = [
        ("src/new.sh", "echo 5", "echo 6"),
        ("src/c.sh", "echo 1", "echo 2"),
    ];
    lab.generator(&answer(&kills.map(|(file, search, replace)| {
        let mut kill = mutant(search, replace);
        kill["file"] = json!(file);
        kill
    })));
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(open_in_plan(&lab), ["src/new.sh"]);
    assert_eq!(report["plan"]["outdated_survivors"], json!([]));
}

/// Another changed file has the same text.
#[test]
fn a_survivor_in_a_renamed_file_stays_open_beside_the_same_text() {
    let lab = with_a_survivor();
    git(&lab.repo(), &["mv", "src/limit.sh", "src/new.sh"]);
    let test = TEST.replace("limit.sh", "new.sh");
    lab.write("test.sh", &test);
    lab.commit();
    lab.write("src/new.sh", &format!("{HEAD}{MORE}"));
    lab.write("src/b.sh", "same() {\n  [ \"$1\" -lt 3 ]\n}\n");
    lab.write("test.sh", &test.replace("exit 0\n", SAME));
    lab.commit();
    let kills = [
        ("src/new.sh", "echo 5", "echo 6"),
        ("src/b.sh", "-lt 3", "-le 3"),
    ];
    lab.generator(&answer(&kills.map(|(file, search, replace)| {
        let mut kill = mutant(search, replace);
        kill["file"] = json!(file);
        kill
    })));
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(open_in_plan(&lab), ["src/new.sh"]);
}

/// The next commit does not touch the file with the survivor, and its text also stands in the tests of that file.
#[test]
fn a_survivor_stays_in_an_untouched_file_with_the_same_text_in_its_tests() {
    let code = |limit: u8| {
        format!(
            "pub fn ok(a: u8) -> bool {{ a < {limit} }}\n#[cfg(test)]\nmod t {{\n    \
             fn same(a: u8) -> bool {{ a < 3 }}\n}}\n"
        )
    };
    let target = "language = \"rust\"\ninclude = [\"b/*.rs\"]\ntest = [[\"sh\", \"rs.md\"]]";
    let old = [("b/a.rs", &*code(2)), ("rs.md", "exit 0\n")];
    let lab = beside(target, &old, ("b/a.rs", Some(&code(3))));
    let edit = |file: &str, replace: &str| {
        let mut edit = mutant("a < 3", replace);
        edit["file"] = json!(file);
        edit
    };
    let [first, second] = caught();
    lab.generator(&answer(&[first, second, edit("b/a.rs", "a <= 3")]));
    assert_eq!(lab.check().0, 1);
    assert_eq!(open_in_plan(&lab), ["b/a.rs"]);
    lab.write("b/c.rs", "pub fn other(a: u8) -> bool { a < 3 }\n");
    lab.write("rs.md", "grep -q 'a < 3' b/c.rs || exit 1\n");
    lab.commit();
    lab.generator(&answer(&[
        edit("b/c.rs", "a > 3"),
        edit("b/c.rs", "a == 3"),
    ]));
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(open_in_plan(&lab), ["b/a.rs"]);
}

#[test]
fn a_survivor_of_a_deleted_file_stays_until_the_generator_was_asked() {
    let lab = Lab::new();
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    lab.change(&[("src/old.sh", "echo old >/dev/null\n")]);
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", HEAD);
    lab.write("test.sh", TEST);
    lab.write("src/added.sh", "echo 1\n");
    lab.commit();
    lab.generator(&answer(&[mutant(SURVIVOR[0], SURVIVOR[1])]));
    assert_eq!(lab.check().0, 1);
    // The new file has its mutants already, so only the old one needs a request.
    git(&lab.repo(), &["rm", "-q", "src/limit.sh"]);
    lab.change(&[
        ("src/old.sh", &HEAD.replace("-lt 3", "-lt \"3\"")),
        ("test.sh", &TEST.replace("limit.sh", "old.sh")),
    ]);
    lab.generator("not json");
    assert_eq!(lab.check().0, 4);
    let kills = ["-le \"3\"", "-lt \"2\""].map(|to| {
        let mut kill = mutant("-lt \"3\"", to);
        kill["file"] = json!("src/old.sh");
        kill
    });
    lab.generator(&answer(&kills));
    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    let request = fs::read_to_string(lab.path("request")).unwrap();
    assert!(request.contains("in an earlier version") && request.contains(SURVIVOR[1]));
    assert_eq!(
        report["plan"]["outdated_survivors"][0]["replace"],
        SURVIVOR[1]
    );
}

#[test]
fn an_empty_line_removed_from_a_string_asks_for_new_mutants() {
    let lab = Lab::new();
    let shell = format!("{HEAD}text='a\n\nb'\n");
    lab.change(&[("src/limit.sh", &shell)]);
    assert_eq!((lab.check().0, lab.calls()), (0, 1));
    lab.change(&[("src/limit.sh", &shell.replace("\n\n", "\n"))]);
    lab.check();
    assert_eq!(lab.calls(), 2);

    let lab = Lab::new();
    with_rust(&lab);
    lab.commit();
    let rust = "const A: &str = \"a\n\nb\";\n";
    lab.write("rust/a.rs", rust);
    lab.commit();
    let mut edit = mutant("\"a", "\"c");
    edit["file"] = json!("rust/a.rs");
    lab.generator(&answer(&[edit]));
    assert_eq!((lab.check().0, lab.calls()), (1, 1));
    // An empty line between the items changes nothing.
    lab.change(&[("rust/a.rs", &format!("{rust}\n"))]);
    lab.check();
    assert_eq!(lab.calls(), 1);
    lab.change(&[("rust/a.rs", &rust.replace("\n\n", "\n"))]);
    lab.check();
    assert_eq!(lab.calls(), 2);
}

#[test]
fn an_empty_line_in_a_string_does_not_open_the_code_beside_the_tests() {
    let lab = Lab::new();
    with_rust(&lab);
    let code = "const A: &str = \"a\nb\";\n\nfn untouched() -> u8 { 1 }\n#[cfg(test)]\nmod t { fn z() {} }\n";
    lab.write("rust/a.rs", code);
    lab.commit();
    // A longer test and an empty line between two items open nothing either.
    let code = code.replace("fn z() {}", "\nfn z() {}\n");
    let code = code.replace("a\nb\";\n", "a\n\nb\";\n\n");
    lab.write("rust/a.rs", &code);
    lab.commit();
    let mut edit = mutant("{ 1 }", "{ 2 }");
    edit["file"] = json!("rust/a.rs");
    lab.generator(&answer(&[edit]));
    let (_, report) = lab.check();
    assert_eq!(
        (
            &report["changed_lines"],
            &report["mutants"][0]["reject_reason"]
        ),
        (&json!(2), &json!("outside_changed_lines")),
        "{report:#}"
    );
}

#[test]
fn an_empty_line_in_a_string_counts_beside_another_change() {
    let lab = Lab::new();
    let text = |blank: &str, limit: u8| {
        let head = HEAD.replace("-lt 3", &format!("-lt {limit}"));
        format!("{head}far() {{\n  :\n}}\nfar\nmsg() {{\n  echo \"one\n{blank}two\"\n}}\n")
    };
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    lab.change(&[("src/limit.sh", &text("", 3)), ("test.sh", TEST)]);
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", &text("\n", 3));
    lab.commit();
    let survivor = mutant("two\"", "three\"");
    lab.generator(&answer(std::slice::from_ref(&survivor)));
    assert_eq!(lab.check().0, 1);
    lab.change(&[
        ("src/limit.sh", &text("\n", 4)),
        (
            "test.sh",
            &TEST.replace('3', "4").replace("allow 2", "allow 3"),
        ),
    ]);
    lab.generator(&answer(&[
        mutant("-lt 4", "-le 4"),
        mutant("-lt 4", "-lt 3"),
        survivor,
    ]));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

/// `normalize` says whether the file changed, and not which of its empty lines matter.
#[test]
fn an_empty_line_opens_no_code_beside_another_change_with_normalize() {
    let lab = Lab::new();
    let code = |blank: &str, number: u8| {
        format!(
            "one() {{ echo 1; }}\n{blank}two() {{ echo 2; }}\nx() {{\n  :\n}}\nlast() {{ echo {number}; }}\n"
        )
    };
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    lab.change(&[
        ("src/limit.sh", &code("", 1)),
        ("test.sh", ". ./src/limit.sh\n[ $(two) = 2 ]\n"),
    ]);
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", &code("\n", 7));
    lab.commit();
    lab.generator(&answer(&[mutant("echo 2", "echo 3")]));
    let config = lab.config_with(
        "test = [[\"sh\", \"test.sh\"]]",
        "test = [[\"sh\", \"test.sh\"]]\nnormalize = [\"sed\", \"/^$/d\"]",
    );
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["mutants"][0]["reject_reason"]),
        (4, &json!("outside_changed_lines")),
        "{report:#}"
    );
}

/// The empty line and the changed line before it are one block of the diff.
#[test]
fn an_empty_line_in_a_string_counts_inside_a_changed_block() {
    let lab = Lab::new();
    with_rust(&lab);
    let code = |first: &str, blank: &str| format!("const A: &str = \"{first}\n{blank}two\";\n");
    lab.write("rust/a.rs", &code("one", ""));
    lab.commit();
    lab.write("rust/a.rs", &code("ONE", "\n"));
    lab.commit();
    let mut edit = mutant("two", "three");
    edit["file"] = json!("rust/a.rs");
    lab.generator(&answer(&[edit]));
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

#[test]
fn a_test_module_that_ends_with_a_comment_is_no_production_code() {
    let lab = Lab::new();
    with_rust(&lab);
    let code = |number: u8| {
        format!(
            "fn a() -> u8 {{ 2 }}\n#[cfg(test)]\nmod t {{\n    fn z() {{ b(super::a(), {number}) }}\n}} /* t */\n"
        )
    };
    lab.write("rust/a.rs", &code(1));
    lab.commit();
    lab.write("rust/a.rs", &code(2));
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("NOT_APPLICABLE")),
        "{report:#}"
    );
}

/// A Cargo project with the config from `examples/rust.toml`. Its `old` text is the base, its `new` text the change.
fn with_the_rust_example(
    lab: &Lab,
    old: &str,
    new: &str,
) {
    let example = include_str!("../examples/rust.toml");
    let needle = "\"/usr/bin/env\", \"saboteur\", \"generate\", \"--provider\", \"claude\"";
    assert!(example.contains(needle), "examples/rust.toml changed");
    let config = example.replace(needle, &format!("\"{}\"", lab.path("generator").display()));
    git(&lab.repo(), &["rm", "-qrf", "."]);
    fs::create_dir_all(lab.repo().join("src")).unwrap();
    let manifest = "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    lab.write("Cargo.toml", manifest);
    lab.write(".gitignore", "target\nCargo.lock\n");
    lab.write("saboteur.toml", &config);
    lab.write("src/lib.rs", old);
    lab.commit();
    lab.write("src/lib.rs", new);
    lab.commit();
}

fn in_lib(
    search: &str,
    replace: &str,
) -> Value {
    json!({"file": "src/lib.rs", "search": search, "replace": replace, "rationale": "r"})
}

/// `RUSTFLAGS` from outside must not decide, and all builds stay in the folder of this test.
fn check_rust(lab: &Lab) -> (i32, Value) {
    let mut command = lab.command("check");
    command.env("CARGO_TARGET_DIR", lab.path("target"));
    command.env("RUSTFLAGS", "-Dwarnings");
    command.env("CARGO_ENCODED_RUSTFLAGS", "-Dwarnings");
    lab.finish(command)
}

/// Cargo gives the test programs of two copies of a repository the same name.
#[test]
fn a_build_of_the_user_does_not_replace_a_mutant() {
    for in_config in [false, true] {
        let lab = Lab::new();
        let code = |two: u8, one: u8| {
            format!(
                "pub fn two() -> u8 {{ {two} }}\npub fn one() -> u8 {{ {one} }}\n\
             #[test]\nfn t() {{ assert_eq!(one(), 1) }}\n"
            )
        };
        with_the_rust_example(&lab, &code(1, 1), &code(2, 1));
        // The user saves unfinished work, and the editor builds it, while the mutant is tested.
        let (user, target) = (lab.path("user"), lab.path("target"));
        git(
            lab.repo().parent().unwrap(),
            &[
                "clone",
                "-q",
                lab.repo().to_str().unwrap(),
                user.to_str().unwrap(),
            ],
        );
        let build = lab.path("editor.sh");
        let script = format!(
            "grep -q '{{ 3 }}' src/lib.rs || exit 0\ncd {} && printf '%s' '{}' > src/lib.rs\n\
         CARGO_TARGET_DIR={target} CARGO_BUILD_BUILD_DIR={target} cargo nextest run --workspace --no-run\n",
            user.display(),
            code(2, 7),
            target = target.display()
        );
        fs::write(&build, script).unwrap();
        let config = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
        let first = format!("test = [\n  [\"sh\", \"{}\"],", build.display());
        let changed = config.replacen("test = [", &first, 1);
        assert_ne!(config, changed);
        let path = lab.path("editor.toml");
        fs::write(&path, changed).unwrap();
        lab.generator(&answer(&[in_lib("{ 2 }", "{ 3 }")]));
        let mut command = lab.command("check");
        command.arg("--config").arg(&path);
        if in_config {
            let home = lab.path("cargo");
            fs::create_dir(&home).unwrap();
            let text = format!("[build]\ntarget-dir = {target:?}\n");
            fs::write(home.join("config.toml"), text).unwrap();
            command
                .env("CARGO_HOME", home)
                .env_remove("CARGO_TARGET_DIR");
        } else {
            command.env("CARGO_TARGET_DIR", &target);
        }
        let (code, report) = lab.finish(command);
        assert!(target.exists(), "the build of the user did not run");
        assert_eq!(
            (code, &report["counts"]["survived"]),
            (1, &json!(1)),
            "{report:#}"
        );
    }
}

/// A Cargo project with other files than `with_the_rust_example`, and with these targets.
fn cargo_project(
    ignored: &str,
    targets: &str,
    old: &[(&str, &str)],
    new: &[(&str, &str)],
) -> Lab {
    let lab = Lab::new();
    with_the_rust_example(&lab, "// 0\n", "// 1\n");
    let config = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let start = config.split("[[target]]").next().unwrap();
    let start = start.replace("ignore = [", "ignore = [\"t.sh\", \".cargo/**\", ");
    git(&lab.repo(), &["rm", "-qrf", "."]);
    lab.write("saboteur.toml", &format!("{start}{targets}"));
    lab.write(".gitignore", ignored);
    for (name, text) in old {
        fs::create_dir_all(lab.repo().join(name).parent().unwrap()).unwrap();
        lab.write(name, text);
    }
    lab.commit();
    for (name, text) in new {
        lab.write(name, text);
    }
    lab.commit();
    lab
}

/// Without a build folder that all projects share.
fn check_alone(lab: &Lab) -> (i32, Value) {
    let mut command = lab.command("check");
    for name in [
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_BUILD_BUILD_DIR",
    ] {
        command.env_remove(name);
    }
    lab.finish(command)
}

fn package(
    name: &str,
    more: &str,
) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{more}")
}

/// The usual test of a command line tool, in the folder where Cargo builds without saboteur.
#[test]
fn a_test_finds_the_program_where_cargo_builds_it() {
    let example = include_str!("../examples/rust.toml");
    let target = format!("[[target]]{}", example.split_once("[[target]]").unwrap().1);
    let member = "language = \"rust\"\nroot = \"crates/shop\"";
    let member = target.replace("language = \"rust\"", member);
    let workspace = "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"2\"\n";
    let shop = package("shop", "");
    let shop_with_part = package("shop", "[dependencies]\npart = { path = \"../part\" }\n");
    let part = package("part", "");
    let cases = [
        (
            &target,
            "",
            "target/debug/shop",
            vec![("Cargo.toml", &*shop)],
        ),
        (
            &target,
            "",
            "out/debug/shop",
            vec![
                ("Cargo.toml", &*shop),
                (".cargo/config.toml", "[build]\ntarget-dir = \"out\"\n"),
            ],
        ),
        (
            &member,
            "crates/shop/",
            "../../target/debug/shop",
            vec![
                ("Cargo.toml", workspace),
                ("crates/shop/Cargo.toml", &*shop_with_part),
                ("crates/part/Cargo.toml", &*part),
                ("crates/part/src/lib.rs", ""),
            ],
        ),
    ];
    for (target, dir, program, mut files) in cases {
        let [lib, main, cli, build] =
            ["src/lib.rs", "src/main.rs", "tests/cli.rs", "build.rs"].map(|f| format!("{dir}{f}"));
        let code = |number: u8| format!("pub fn v() -> u8 {{ {number} }}\n");
        let test = format!(
            "#[test]\nfn prints() {{\n    let out = std::process::Command::new({program:?}).output();\n    \
             assert_eq!(out.unwrap().stdout, b\"2\");\n}}\n"
        );
        let builds = tempfile::NamedTempFile::new().unwrap();
        let count = format!(
            "use std::io::Write;\nfn main() {{\n    println!(\"cargo:rerun-if-changed=build.rs\");\n    \
             let mut log = std::fs::File::options().append(true).open({:?}).unwrap();\n    \
             writeln!(log, \"x\").unwrap();\n}}\n",
            builds.path()
        );
        let old = code(1);
        files.extend([
            (&*lib, &*old),
            (&*main, "fn main() { print!(\"{}\", shop::v()); }\n"),
            (&*cli, &*test),
            (&*build, &*count),
        ]);
        let lab = cargo_project(
            "/target\n/out\nCargo.lock\n",
            target,
            &files,
            &[(&lib, &code(2))],
        );
        let kill = |to: &str| json!({"file": lib, "search": "{ 2 }", "replace": to});
        lab.generator(&answer(&[kill("{ 3 }"), kill("{ 4 }")]));
        let (code, report) = check_alone(&lab);
        assert_eq!(
            (code, &report["counts"]["killed"]),
            (0, &json!(2)),
            "{program}: {report:#}"
        );
        // The build folder stays from one command to the next.
        let builds = fs::read_to_string(builds.path()).unwrap();
        assert_eq!(builds.lines().count(), 1, "{program}");
    }
}

/// With a build folder for each target, the second one would test an old program of the first.
#[test]
fn two_targets_of_one_workspace_share_their_build() {
    let target = |name: &str, root: &str, up: &str| {
        format!(
            "[[target]]\nname = \"{name}\"\nlanguage = \"rust\"\nroot = \"{root}\"\ninclude = [\"src/*.rs\"]\n\
             test = [[\"sh\", \"-c\", \"cargo build -q --workspace && {up} sh t.sh\"]]\n\
             evidence = {{ format = \"exit-code\", killed = [1] }}\n"
        )
    };
    let targets = target("app", "", "") + &target("shop", "crates/shop", "cd ../.. &&");
    let app = "[dependencies]\nshop = { path = \"crates/shop\" }\n[workspace]\nmembers = [\"crates/shop\"]\n";
    let main =
        |number: u8| format!("fn main() {{ println!(\"{{}} {{}}\", {number}, shop::v()); }}\n");
    let shop =
        |number: u8| format!("pub fn v() -> u8 {{ 7 }}\npub fn unused() -> u8 {{ {number} }}\n");
    let lab = cargo_project(
        "target\nCargo.lock\n",
        &targets,
        &[
            ("Cargo.toml", &package("app", app)),
            ("crates/shop/Cargo.toml", &package("shop", "")),
            ("t.sh", "[ \"$(target/debug/app)\" = \"2 7\" ] || exit 1\n"),
            ("src/main.rs", &main(1)),
            ("crates/shop/src/lib.rs", &shop(1)),
        ],
        &[
            ("src/main.rs", &main(2)),
            ("crates/shop/src/lib.rs", &shop(2)),
        ],
    );
    lab.generator(&answer(&[
        json!({"file": "src/main.rs", "search": ", 2,", "replace": ", 3,"}),
        json!({"file": "crates/shop/src/lib.rs", "search": "{ 2 }", "replace": "{ 3 }"}),
    ]));
    let (code, report) = check_alone(&lab);
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

#[test]
fn a_denied_warning_does_not_hide_a_survivor() {
    let lab = Lab::new();
    let code = "#![deny(warnings)]\npub fn total(price: u8, cut: u8) -> u8 {\n    price - cut\n}\n\
                #[cfg(test)]\nmod t {\n    #[test]\n    fn no_cut() { assert_eq!(super::total(3, 0), 3) }\n}\n";
    with_the_rust_example(&lab, &code.replace("price - cut", "price.max(cut)"), code);
    lab.generator(&answer(&[
        in_lib("price - cut", "price"),
        in_lib("price - cut", "price - cut + 1"),
        in_lib("price - cut", "price - cut + 2"),
    ]));
    let (code, report) = check_rust(&lab);
    assert_eq!(
        (code, &report["mutants"][0]["status"]),
        (1, &json!("survived")),
        "{report:#}"
    );
}

/// Cargo builds a file again when it is newer than the last build, so a time in the future costs a second build.
#[test]
fn cargo_builds_each_mutant_once() {
    let lab = Lab::new();
    let code = "pub fn a(x: u32) -> u32 {\n    x + 40\n}\n\
                #[cfg(test)]\nmod t {\n    #[test]\n    fn adds() { assert_eq!(super::a(2), 42) }\n}\n";
    with_the_rust_example(&lab, &code.replace("40", "39"), code);
    let edits = [41, 42, 43, 44, 45].map(|to| in_lib("x + 40", &format!("x + {to}")));
    lab.generator(&answer(&edits));
    let wrapper = lab.path("rustc");
    let log = lab.path("builds");
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in *'--crate-name shop '*) cksum < src/lib.rs >> {} ;; esac\nexec \"$@\"\n",
        log.display()
    );
    fs::write(&wrapper, script).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = lab.command("check");
    command.env("CARGO_TARGET_DIR", lab.path("target"));
    command.env("RUSTC_WRAPPER", &wrapper);
    let (code, report) = lab.finish(command);
    assert_eq!(code, 0, "{report:#}");
    let builds = fs::read_to_string(log).unwrap();
    let mut builds: Vec<&str> = builds.lines().collect();
    // The library and its tests, for the clean code, five mutants, and the clean code again.
    assert_eq!(builds.len(), 14, "{builds:#?}");
    builds.dedup();
    assert_eq!(builds.len(), 7, "{builds:#?}");
}

/// The Rust example has no report file, so the names come from the output of the test runner.
#[test]
fn two_different_flaky_rust_tests_are_not_a_kill() {
    for (runs, code, status) in [
        ("pass net clock", 1, "survived"),
        ("pass net net", 0, "killed"),
    ] {
        let lab = Lab::new();
        with_rust(&lab);
        lab.commit();
        lab.write("rust/a.rs", "fn a() -> u8 { 1 }\n");
        lab.commit();
        // The colors that CI often asks for.
        let red = "\\033[31m";
        named_failures(
            &lab,
            runs,
            &format!(
                "printf '    test t::x ... FAILED\\n Summary [ 1s]\\n  {red}FAIL\\033[0m [ 1s] (1/2) %s t::x\\n' $name >&2"
            ),
        );
        let mut edit = mutant("{ 1 }", "{ 2 }");
        edit["file"] = json!("rust/a.rs");
        lab.generator(&answer(&[edit]));
        let config = lab.config_with("[\"true\"]", "[\"sh\", \"test.sh\"]");
        let (got, report) = lab.check_with(&config);
        let result = &report["mutants"][0];
        assert_eq!(
            (got, &result["status"]),
            (code, &json!(status)),
            "{runs}: {report:#}"
        );
        if code == 0 {
            assert_eq!(result["failed_tests"], json!(["net t::x"]));
        }
    }
}

/// Mutants of two files take turns. While one is tested, the other file holds its clean text.
#[test]
fn only_one_file_holds_a_mutant() {
    let lab = Lab::new();
    two_files(
        &lab,
        "a=$(git diff --name-only HEAD | grep -c src)\n[ $a -lt 2 ] || exit 4\n. ./src/limit.sh\n\
         allow 2 || exit 1\nallow 3 && exit 1\nsh src/z.sh || exit 1\nexit 0\n",
    );
    // Without `{file}` the commands are the same for both files, and no clean run comes in between.
    let config = lab.config_with("[\"sh\", \"-n\", \"{file}\"]", "[\"true\"]");
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["counts"]["killed"]),
        (0, &json!(3)),
        "{report:#}"
    );
}

#[test]
fn a_second_test_command_that_caught_no_mutant_is_skipped_in_the_final_clean_run() {
    let lab = Lab::new();
    let slow = lab.path("slow_runs");
    let config = lab.config_with(
        "test = [[\"sh\", \"test.sh\"]]",
        &format!(
            "test = [[\"sh\", \"test.sh\"], [\"sh\", \"-c\", \"echo slow >> {}\"]]",
            slow.display()
        ),
    );
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["kills_confirmed"]),
        (0, &json!(true)),
        "{report:#}"
    );
    let runs = fs::read_to_string(slow).unwrap();
    assert_eq!(runs.lines().count(), 1, "{runs}");
}

/// A config with `lazy_baseline`, a first test command and a slow second one that notes which code it saw.
fn lazy_config(
    lab: &Lab,
    first: &str,
    slow: &str,
) -> PathBuf {
    let note = format!(
        "grep -o -- '-l. .' src/limit.sh >> {}",
        lab.path("slow").display()
    );
    lab.config_with(
        "test = [[\"sh\", \"test.sh\"]]",
        &format!(
            "lazy_baseline = true\ntest = [[\"sh\", \"-c\", \"{first}\"], [\"sh\", \"-c\", \"{note}; {slow}\"]]"
        ),
    )
}

fn slow_runs(lab: &Lab) -> String {
    fs::read_to_string(lab.path("slow")).unwrap_or_default()
}

#[test]
fn a_lazy_baseline_leaves_out_a_test_command_that_no_mutant_needs() {
    let lab = Lab::new();
    let config = lazy_config(&lab, "sh test.sh", "exit 1");
    let (code, report) = lab.check_with(&config);
    assert_eq!((code, slow_runs(&lab).as_str()), (0, ""), "{report:#}");
}

#[test]
fn a_lazy_baseline_shows_the_clean_code_to_a_later_command_before_the_mutant() {
    let lab = Lab::new();
    let config = lazy_config(&lab, "exit 0", "sh test.sh");
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["kills_confirmed"]),
        (0, &json!(true)),
        "{report:#}"
    );
    assert_eq!(
        slow_runs(&lab),
        "-lt 3\n-le 3\n-le 3\n-lt 2\n-lt 2\n-lt 3\n"
    );
}

#[test]
fn a_later_command_that_fails_on_clean_code_blocks_with_a_lazy_baseline() {
    let lab = Lab::new();
    let config = lazy_config(&lab, "exit 0", "exit 1");
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("baseline")),
        "{report:#}"
    );
    assert_eq!(slow_runs(&lab), "-lt 3\n");
}

#[test]
fn a_lazy_baseline_goes_on_until_a_command_runs_a_test() {
    let lab = Lab::new();
    lab.generator(&answer(&[mutant("-lt 3", "-lt 3 (")]));
    let config = lazy_config(&lab, "exit 4", "exit 1");
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("baseline")),
        "{report:#}"
    );
}

#[test]
fn a_lazy_baseline_changes_nothing_for_baseline_and_for_parallel_jobs() {
    let lab = Lab::new();
    let config = lazy_config(&lab, "sh test.sh", "exit 0");
    let mut command = lab.command("baseline");
    command.arg("--config").arg(&config);
    let (code, report) = lab.finish(command);
    assert_eq!(
        (code, slow_runs(&lab).as_str()),
        (0, "-lt 3\n"),
        "{report:#}"
    );

    // The failure comes before any mutant, and not from the confirmation after them.
    let config = lazy_config(&lab, "sh test.sh", "exit 1");
    let mut command = lab.command("check");
    command.arg("--config").arg(&config).args(["--jobs", "2"]);
    let (code, report) = lab.finish(command);
    assert_eq!(
        (code, &report["failure"]["stage"], &report["mutants"]),
        (4, &json!("baseline"), &json!([])),
        "{report:#}"
    );
}

#[test]
fn a_lazy_baseline_runs_every_command_after_an_unclear_result() {
    let lab = Lab::new();
    lab.generator(&answer(&[mutant("-lt 3 ]", "-lt 3 ]; exit 7")]));
    let config = lazy_config(&lab, "sh test.sh", "exit 1");
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["failure"]["stage"], slow_runs(&lab).as_str()),
        (4, &json!("baseline"), "-lt 3\n"),
        "{report:#}"
    );
}

#[test]
fn a_lazy_baseline_runs_every_command_of_a_target_without_mutants() {
    let lab = Lab::new();
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    fs::create_dir(lab.repo().join("b")).unwrap();
    lab.write("b/a.sh", "echo b\n");
    lab.write("b/z.sh", "echo b\n");
    lab.config(
        "[[target]]\nname = \"b\"\ninclude = [\"b/*.sh\"]\nlazy_baseline = true\n\
         test = [[\"true\"], [\"false\"]]\nevidence = { format = \"exit-code\", killed = [1] }\n",
    );
    lab.commit();
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", HEAD);
    lab.write("test.sh", TEST);
    fs::remove_file(lab.repo().join("b/a.sh")).unwrap();
    lab.commit();
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"]),
        (4, &json!("baseline")),
        "{report:#}"
    );
}

#[test]
fn an_open_survivor_runs_before_earlier_kills_and_saves_their_second_runs() {
    let lab = Lab::new();
    let log = lab.path("order");
    lab.write("src/z.sh", "ok() { return 0; }\n");
    lab.write(
        "test.sh",
        &format!(
            "echo run >> {}\n. ./src/limit.sh\nallow 2 || exit 1\nallow 3 && exit 1\n. ./src/z.sh\nok || exit 0\n",
            log.display()
        ),
    );
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 2"),
        json!({"file": "src/z.sh", "search": "return 0", "replace": "return 1", "rationale": "r"}),
    ]));
    assert_eq!(lab.check().0, 1);

    fs::write(&log, "").unwrap();
    let (code, report) = lab.check();
    assert_eq!(code, 1, "{report:#}");
    let count = fs::read_to_string(&log).unwrap().lines().count();
    assert_eq!(count, 4, "{report:#}");
}

#[test]
fn cached_mutants_run_while_the_generator_works_on_another_file() {
    let lab = Lab::new();
    let tested = lab.path("cached_tested");
    lab.write(
        "test.sh",
        &format!(
            "grep -q -- '-le 3' src/limit.sh && : > {}\n{TEST}",
            tested.display()
        ),
    );
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 2"),
        mutant("[ \"$1\" -lt 3 ]", "[ \"$1\" -lt 3 ]  "),
    ]));
    assert_eq!(lab.check().0, 0);
    fs::remove_file(&tested).unwrap();

    lab.write("src/z.sh", "echo 1\n");
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    let answer_file = lab.path("z_answer");
    fs::write(
        &answer_file,
        answer(&[
            json!({"file": "src/z.sh", "search": "echo 1", "replace": "exit 1", "rationale": "r"}),
            mutant("[ \"$1\" -lt 3 ]", "[ \"$1\" -le 3 ]  "),
        ]),
    )
    .unwrap();
    let script = format!(
        "#!/bin/sh\ncat > /dev/null\nfor _ in $(seq 1 300); do [ -e {0} ] && break; sleep 0.1; done\n\
         [ -e {0} ] || exit 9\ncat {1}\n",
        tested.display(),
        answer_file.display()
    );
    fs::write(lab.path("generator"), script).unwrap();
    fs::set_permissions(lab.path("generator"), fs::Permissions::from_mode(0o755)).unwrap();
    let config = lab.config_with("\"test.sh\"]]", "\"-c\", \"sh test.sh && sh src/z.sh\"]]");
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (
            code,
            &report["counts"]["killed"],
            &report["counts"]["rejected"]
        ),
        (0, &json!(3), &json!(2)),
        "{report:#}"
    );
}

#[test]
fn advise_shows_each_target_only_its_own_tests() {
    let lab = Lab::new();
    fs::create_dir_all(lab.repo().join("py")).unwrap();
    fs::create_dir_all(lab.repo().join("shared")).unwrap();
    lab.write("src/t_sh.test", "SHELL_ONLY_TEST_MARKER\n");
    lab.write("py/app.py", "x = 1\n");
    lab.write("py/t_py.test", "PYTHON_ONLY_TEST_MARKER\n");
    lab.write("shared/common.test", "SHARED_TEST_MARKER\n");
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);

    let (sh_req, py_req) = (lab.path("sh_req"), lab.path("py_req"));
    let (sh_ans, py_ans) = (lab.path("sh_ans"), lab.path("py_ans"));
    fs::write(&sh_ans, answer(&[mutant("-lt 3", "-le 3")])).unwrap();
    fs::write(
        &py_ans,
        answer(&[
            json!({"file": "py/app.py", "search": "x = 1", "replace": "x = 2", "rationale": "r"}),
        ]),
    )
    .unwrap();
    let script = format!(
        "#!/bin/sh\nreq=$(cat)\ncase \"$req\" in\n  *src/limit.sh*) printf '%s' \"$req\" > {}; cat {} ;;\n\
           *) printf '%s' \"$req\" > {}; cat {} ;;\nesac\n",
        sh_req.display(),
        sh_ans.display(),
        py_req.display(),
        py_ans.display()
    );
    fs::write(lab.path("generator"), script).unwrap();
    fs::set_permissions(lab.path("generator"), fs::Permissions::from_mode(0o755)).unwrap();

    let base_cfg = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let cfg = base_cfg.replace(
        "ignore = [",
        "ignore = [\"src/*.test\", \"py/*.test\", \"shared/*.test\", ",
    ) + "tests = [\"src/*.test\", \"shared/*.test\"]\n\
           [[target]]\nname = \"py\"\ninclude = [\"py/*.py\"]\ntests = [\"py/*.test\", \"shared/*.test\"]\n\
           test = [[\"sh\", \"-c\", \"grep -q 'x = 1' py/app.py\"]]\n\
           evidence = { format = \"exit-code\", killed = [1] }\n";
    let cfg_path = lab.path("multi.toml");
    fs::write(&cfg_path, cfg).unwrap();

    let (code, report) = advise(&lab, &cfg_path);
    assert_eq!(code, 0, "{report:#}");
    let sh_prompt = fs::read_to_string(sh_req).unwrap();
    let py_prompt = fs::read_to_string(py_req).unwrap();
    assert!(
        sh_prompt.contains("SHELL_ONLY_TEST_MARKER")
            && sh_prompt.contains("SHARED_TEST_MARKER")
            && !sh_prompt.contains("PYTHON_ONLY_TEST_MARKER")
    );
    assert!(
        py_prompt.contains("PYTHON_ONLY_TEST_MARKER")
            && py_prompt.contains("SHARED_TEST_MARKER")
            && !py_prompt.contains("SHELL_ONLY_TEST_MARKER")
    );
}

#[test]
fn a_deleted_file_without_normalized_code_needs_no_dismissal() {
    let lab = Lab::new();
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    lab.change(&[("src/comments.sh", "# only a note\n\n")]);
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    git(&lab.repo(), &["rm", "-q", "src/comments.sh"]);
    git(&lab.repo(), &["commit", "-qm", "drop comment file"]);

    let config = lab.config_with(
        "test = [[\"sh\", \"test.sh\"]]",
        "test = [[\"sh\", \"test.sh\"]]\nnormalize = [\"sed\", \"-e\", \"/^#/d\", \"-e\", \"/^$/d\"]",
    );
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("NOT_APPLICABLE")),
        "{report:#}"
    );

    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    lab.change(&[("src/real.sh", "echo real\n")]);
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    git(&lab.repo(), &["rm", "-q", "src/comments.sh", "src/real.sh"]);
    git(&lab.repo(), &["commit", "-qm", "drop real file too"]);
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (code, &report["verdict"]),
        (4, &json!("BLOCKED")),
        "{report:#}"
    );
}

#[test]
fn placeholders_name_the_folder_and_the_stem_of_a_file() {
    let lab = Lab::new();
    fs::create_dir_all(lab.repo().join("src/sub")).unwrap();
    lab.write("src/sub/calc.sh", "add() { echo 2; }\n");
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    let seen = lab.path("placeholders");
    let config = lab.config_with("include = [\"src/*.sh\"]", "include = [\"src/**/*.sh\"]");
    let text = fs::read_to_string(&config).unwrap().replace(
        "test = [[\"sh\", \"test.sh\"]]",
        &format!(
            "test = [[\"sh\", \"-c\", \"printf '%s:%s\\n' '{{dir}}' '{{stem}}' >> {} && sh test.sh && grep -q 'echo 2' src/sub/calc.sh\"]]",
            seen.display()
        ),
    );
    fs::write(&config, text).unwrap();
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        json!({"file": "src/sub/calc.sh", "search": "echo 2", "replace": "echo 3", "rationale": "r"}),
    ]));
    let (code, report) = lab.check_with(&config);
    assert_eq!(code, 0, "{report:#}");
    let lines = fs::read_to_string(seen).unwrap();
    assert!(lines.contains("src:limit\n"), "{lines}");
    assert!(lines.contains("src/sub:calc\n"), "{lines}");
}

#[test]
fn an_outside_config_with_the_same_name_does_not_hide_an_uncommitted_one() {
    let lab = Lab::new();
    let outside = lab.path("saboteur.toml");
    fs::copy(lab.repo().join("saboteur.toml"), &outside).unwrap();
    lab.write("saboteur.toml", "# dirty in repo\n");
    let mut command = lab.command("check");
    command.arg("--config").arg(&outside);
    let (_, _, err) = output(command);
    assert!(
        err.contains("warning: uncommitted changes are not tested: saboteur.toml"),
        "{err}"
    );
}

#[test]
fn a_shared_target_dir_in_the_project_cargo_config_does_not_replace_a_mutant() {
    let lab = Lab::new();
    let code = |two: u8, one: u8| {
        format!(
            "pub fn two() -> u8 {{ {two} }}\npub fn one() -> u8 {{ {one} }}\n\
             #[test]\nfn t() {{ assert_eq!(one(), 1) }}\n"
        )
    };
    with_the_rust_example(&lab, &code(1, 1), &code(2, 1));
    let (user, target) = (lab.path("user"), lab.path("shared_target"));
    let cfg = fs::read_to_string(lab.repo().join("saboteur.toml"))
        .unwrap()
        .replace("ignore = [", "ignore = [\".cargo/**\", ");
    fs::create_dir_all(lab.repo().join(".cargo")).unwrap();
    lab.write("saboteur.toml", &cfg);
    lab.write(
        ".cargo/config.toml",
        &format!("[build]\ntarget-dir = {:?}\n", target.display()),
    );
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);

    git(
        lab.repo().parent().unwrap(),
        &[
            "clone",
            "-q",
            lab.repo().to_str().unwrap(),
            user.to_str().unwrap(),
        ],
    );
    let build = lab.path("editor.sh");
    let script = format!(
        "grep -q '{{ 3 }}' src/lib.rs || exit 0\ncd {} && printf '%s' '{}' > src/lib.rs\n\
         unset CARGO_TARGET_DIR CARGO_BUILD_BUILD_DIR\ncargo nextest run --workspace --no-run\n",
        user.display(),
        code(2, 7)
    );
    fs::write(&build, script).unwrap();
    let changed = cfg.replacen(
        "test = [",
        &format!("test = [\n  [\"sh\", \"{}\"],", build.display()),
        1,
    );
    let path = lab.path("editor.toml");
    fs::write(&path, changed).unwrap();
    lab.generator(&answer(&[in_lib("{ 2 }", "{ 3 }")]));
    let mut command = lab.command("check");
    command
        .arg("--config")
        .arg(&path)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("CARGO_BUILD_BUILD_DIR");
    let (code, report) = lab.finish(command);
    assert!(target.exists(), "the build of the user did not run");
    assert_eq!(
        (code, &report["counts"]["survived"]),
        (1, &json!(1)),
        "{report:#}"
    );
}

#[test]
fn custom_normalize_on_a_rust_target_sets_the_clean_key() {
    let lab = Lab::new();
    git(&lab.repo(), &["rm", "-qrf", "."]);
    fs::create_dir_all(lab.repo().join("src")).unwrap();
    lab.write(
        "saboteur.toml",
        &format!(
            "schema = 1\nignore = [\"saboteur.toml\"]\n[generator]\ncommand = [\"{}\"]\n\
             [[target]]\nname = \"rust\"\nlanguage = \"rust\"\ninclude = [\"src/*.rs\"]\n\
             normalize = [\"sed\", \"s/NOTE_A/NOTE_B/g\"]\n\
             test = [[\"sh\", \"-c\", \"grep -q '\\\"NOTE_' src/lib.rs\"]]\n\
             evidence = {{ format = \"exit-code\", killed = [1] }}\n",
            lab.path("generator").display()
        ),
    );
    lab.write("src/lib.rs", "pub fn msg() -> &'static str { \"\" }\n");
    lab.commit();
    lab.write(
        "src/lib.rs",
        "pub fn msg() -> &'static str { \"NOTE_A\" }\n",
    );
    lab.commit();
    lab.generator(&answer(&[
        in_lib("\"NOTE_A\"", "\"\""),
        in_lib("\"NOTE_A\"", "\"NOTE_B\""),
    ]));
    let (code, report) = lab.check();
    assert_eq!(
        (
            code,
            &report["counts"]["killed"],
            &report["counts"]["rejected"]
        ),
        (0, &json!(1), &json!(1)),
        "{report:#}"
    );
}

#[test]
fn identical_mutated_code_in_two_files_is_tested_in_both() {
    let lab = Lab::new();
    lab.write("src/copy.sh", HEAD);
    lab.write(
        "test.sh",
        "(. ./src/limit.sh && allow 2 && ! allow 3) && (. ./src/copy.sh && allow 2 && ! allow 3)\n",
    );
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        json!({"file": "src/copy.sh", "search": "-lt 3", "replace": "-le 3", "rationale": "r"}),
    ]));
    let (code, report) = lab.check();
    assert_eq!(
        (
            code,
            &report["counts"]["killed"],
            &report["counts"]["rejected"]
        ),
        (0, &json!(2), &json!(0)),
        "{report:#}"
    );
}

#[test]
fn cargo_fact_placeholders_are_skipped_for_a_deleted_rust_file() {
    let lab = Lab::new();
    let log = lab.path("deleted_rust_log");
    git(&lab.repo(), &["checkout", "-q", "main~1"]);
    fs::create_dir_all(lab.repo().join("b/src/bin")).unwrap();
    lab.write(
        "b/Cargo.toml",
        "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    lab.write("b/src/lib.rs", "pub fn ok() {}\n");
    lab.write("b/src/bin/gone.rs", "fn main() { println!(\"hi\"); }\n");
    let cfg = fs::read_to_string(lab.repo().join("saboteur.toml"))
        .unwrap()
        .replace("ignore = [", "ignore = [\"b/Cargo.toml\", ")
        + &format!(
            "[[target]]\nname = \"b\"\nlanguage = \"rust\"\ninclude = [\"b/src/**/*.rs\"]\n\
             test = [[\"sh\", \"-c\", \"echo pkg-{{package}} >> {0}\"], [\"sh\", \"-c\", \"echo all >> {0}\"]]\n\
             evidence = {{ format = \"exit-code\", killed = [1] }}\n",
            log.display()
        );
    lab.write("saboteur.toml", &cfg);
    lab.commit();
    git(&lab.repo(), &["checkout", "-qB", "main"]);
    lab.write("src/limit.sh", HEAD);
    lab.write("test.sh", TEST);
    git(&lab.repo(), &["rm", "-q", "b/src/bin/gone.rs"]);
    lab.commit();

    let (code, report) = lab.check();
    assert_eq!(code, 0, "{report:#}");
    assert_eq!(fs::read_to_string(log).unwrap(), "all\n");
}

#[test]
fn a_test_command_that_crashed_on_a_mutant_is_confirmed_on_clean_code() {
    let lab = Lab::new();
    let crashed = lab.path("crashed_once");
    let (first, second) = (lab.path("first.sh"), lab.path("second.sh"));
    let pass_json = r#"{"testResults":[{"name":"s","status":"passed","assertionResults":[{"fullName":"t","status":"passed"}]}]}"#;
    let fail_json = r#"{"testResults":[{"name":"s","status":"failed","assertionResults":[{"fullName":"t","status":"failed"}]}]}"#;
    let crash_json = r#"{"testResults":[{"name":"s","status":"failed","assertionResults":[]}]}"#;
    fs::write(
        &first,
        format!(
            ". ./src/limit.sh\nif allow 2 && ! allow 3; then printf '%s' '{pass_json}' > \"$1\"; exit 0; fi\n\
             printf '%s' '{fail_json}' > \"$1\"\nexit 1\n"
        ),
    )
    .unwrap();
    fs::write(
        &second,
        format!(
            "if grep -q 'CRASH_SECOND' src/limit.sh; then : > {0}; printf '%s' '{crash_json}' > \"$1\"; exit 1; fi\n\
             if [ -e {0} ]; then printf '%s' '{fail_json}' > \"$1\"; exit 1; fi\n\
             printf '%s' '{pass_json}' > \"$1\"\nexit 0\n",
            crashed.display()
        ),
    )
    .unwrap();
    let cfg = fs::read_to_string(lab.repo().join("saboteur.toml"))
        .unwrap()
        .replace(
            "test = [[\"sh\", \"test.sh\"]]",
            &format!(
                "test = [[\"sh\", \"{}\", \"{{report}}\"], [\"sh\", \"{}\", \"{{report}}\"]]",
                first.display(),
                second.display()
            ),
        )
        .replace(
            "evidence = { format = \"exit-code\", killed = [1], no_tests = [4] }",
            "evidence = { format = \"jest-json\" }",
        );
    let config = lab.path("jest.toml");
    fs::write(&config, cfg).unwrap();
    lab.generator(&answer(&[
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 2"),
        mutant("# limit is 3", "# limit is 3 CRASH_SECOND"),
    ]));
    let (code, report) = lab.check_with(&config);
    assert_eq!(
        (
            code,
            &report["verdict"],
            &report["counts"]["check_failed"],
            &report["reason"]
        ),
        (
            4,
            &json!("BLOCKED"),
            &json!(1),
            &json!("the clean code fails its tests s::t: the command exited 1")
        ),
        "{report:#}"
    );
}

#[test]
fn a_dismissed_cached_survivor_does_not_skip_second_runs_on_new_files() {
    let lab = Lab::new();
    lab.generator(&answer(&[
        mutant("# limit is 3", "# limit is 3 still"),
        mutant("-lt 3", "-le 3"),
        mutant("-lt 3", "-lt 2"),
    ]));
    let (code, first) = lab.check();
    assert_eq!(code, 1, "{first:#}");
    let survivor_id = first["mutants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["status"] == "survived")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let dismissals = json!({
        "schema": 1,
        "dismissals": { survivor_id: { "reason": "comment", "by": "reviewer" } }
    });
    let d_path = lab.path("d.json");
    fs::write(&d_path, dismissals.to_string()).unwrap();

    let flaky = lab.path("flaky_once");
    lab.write("src/z.sh", "echo ok\n");
    lab.write(
        "test.sh",
        &format!(
            "if [ -f src/z.sh ] && grep -q 'echo bad' src/z.sh && [ ! -e {0} ]; then : > {0}; exit 1; fi\n{TEST}",
            flaky.display()
        ),
    );
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    lab.generator(&answer(&[
        json!({"file": "src/z.sh", "search": "echo ok", "replace": "echo bad", "rationale": "r"}),
    ]));
    let mut command = lab.command("check");
    command.arg("--dismissals").arg(&d_path);
    let (code, report) = lab.finish(command);
    let z = report["mutants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["file"] == "src/z.sh")
        .unwrap();
    assert_eq!(
        (code, &report["verdict"], &z["flaky"]),
        (1, &json!("SURVIVORS"), &json!(true)),
        "{report:#}"
    );
}

#[test]
fn a_non_utf8_target_file_blocks_the_diff() {
    let lab = Lab::new();
    fs::write(lab.repo().join("src/binary.sh"), b"\xff\n").unwrap();
    git(&lab.repo(), &["add", "-A"]);
    git(&lab.repo(), &["commit", "-q", "--amend", "-m", "c"]);
    let (code, report) = lab.check();
    assert_eq!(
        (code, &report["failure"]["stage"], &report["reason"]),
        (4, &json!("diff"), &json!("src/binary.sh: not UTF-8")),
        "{report:#}"
    );
}

#[test]
fn remembered_killer_test_and_command_are_recorded_and_replayed_via_narrow_test() {
    let lab = Lab::new();
    let mutant_full_log = lab.path("mutant_full_runs");
    let narrow_log = lab.path("narrow_runs");
    let pass_json = r#"{"testResults":[{"name":"suite","status":"passed","assertionResults":[{"fullName":"ok","status":"passed"}]}]}"#;
    let fail_json = r#"{"testResults":[{"name":"suite","status":"failed","assertionResults":[{"fullName":"killer_case","status":"failed"}]}]}"#;

    let cmd0 = lab.path("cmd0.sh");
    let cmd1 = lab.path("cmd1.sh");
    let narrow = lab.path("narrow.sh");
    fs::write(
        &cmd0,
        format!(
            "grep -q -- '-lt 3 ' src/limit.sh || echo cmd0 >> {}\nprintf '%s' '{pass_json}' > \"$1\"\nexit 0\n",
            mutant_full_log.display()
        ),
    )
    .unwrap();
    fs::write(
        &cmd1,
        format!(
            "if grep -q -- '-lt 3 ' src/limit.sh; then printf '%s' '{pass_json}' > \"$1\"; exit 0; fi\n\
             echo cmd1 >> {}\nprintf '%s' '{fail_json}' > \"$1\"\nexit 1\n",
            mutant_full_log.display()
        ),
    )
    .unwrap();
    fs::write(
        &narrow,
        format!(
            "if grep -q -- '-lt 3 ' src/limit.sh; then echo \"clean:$1\" >> {0}; printf '%s' '{pass_json}' > \"$2\"; exit 0; fi\n\
             echo \"mutant:$1\" >> {0}\nprintf '%s' '{fail_json}' > \"$2\"\nexit 1\n",
            narrow_log.display()
        ),
    )
    .unwrap();
    let base_cfg = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let two_cmds_cfg = base_cfg
        .replace(
            "test = [[\"sh\", \"test.sh\"]]",
            &format!(
                "test = [[\"sh\", \"{}\", \"{{report}}\"], [\"sh\", \"{}\", \"{{report}}\"]]",
                cmd0.display(),
                cmd1.display()
            ),
        )
        .replace(
            "evidence = { format = \"exit-code\", killed = [1], no_tests = [4] }",
            "evidence = { format = \"jest-json\" }",
        );
    let cfg_path = lab.path("two_cmds.toml");
    fs::write(&cfg_path, &two_cmds_cfg).unwrap();

    let (code, report) = lab.check_with(&cfg_path);
    assert_eq!(
        (
            code,
            &report["verdict"],
            &report["counts"]["killed"],
            lab.calls()
        ),
        (0, &json!("PASS"), &json!(2), 1),
        "{report:#}"
    );
    let plan: Value = serde_json::from_slice(&fs::read(lab.path("plan.json")).unwrap()).unwrap();
    for entry in plan["files"]["src/limit.sh"]["mutants"].as_array().unwrap() {
        assert_eq!(entry["killer_test"], "suite::killer_case", "{plan:#}");
        assert_eq!(entry["killer_command"], 1, "{plan:#}");
    }

    // Adding `narrow_test` preserves `plan_key` (`plan_reused: true`) and skips full `test` on replay.
    let _ = fs::remove_file(&mutant_full_log);
    let narrow_cfg_path = lab.path("narrow.toml");
    fs::write(
        &narrow_cfg_path,
        two_cmds_cfg.replace(
            "evidence = { format = \"jest-json\" }",
            &format!(
                "narrow_test = [\"sh\", \"{}\", \"{{test}}\", \"{{report}}\"]\nevidence = {{ format = \"jest-json\" }}",
                narrow.display()
            ),
        ),
    )
    .unwrap();
    let (code, report) = lab.check_with(&narrow_cfg_path);
    assert_eq!(
        (
            code,
            &report["verdict"],
            &report["plan"]["plan_reused"],
            &report["kills_confirmed"],
            lab.calls()
        ),
        (0, &json!("PASS"), &json!(true), &json!(true), 1),
        "{report:#}"
    );
    assert!(!mutant_full_log.exists(), "full test list ran on mutants");
    let narrow_runs = fs::read_to_string(&narrow_log).unwrap();
    assert_eq!(
        narrow_runs.matches("mutant:suite::killer_case\n").count(),
        4
    );
    assert_eq!(narrow_runs.matches("clean:suite::killer_case\n").count(), 1);
}

#[test]
fn passing_or_flaky_narrow_test_falls_back_to_full_test_list_ordered_by_killer_command() {
    let lab = Lab::new();
    let order_log = lab.path("order_runs");
    let pass_json = r#"{"testResults":[{"name":"suite","status":"passed","assertionResults":[{"fullName":"ok","status":"passed"}]}]}"#;
    let fail_json = r#"{"testResults":[{"name":"suite","status":"failed","assertionResults":[{"fullName":"killer_b","status":"failed"}]}]}"#;

    let cmd0 = lab.path("cmd0.sh");
    let cmd1 = lab.path("cmd1.sh");
    let narrow = lab.path("narrow.sh");
    fs::write(
        &cmd0,
        format!(
            "grep -q -- '-lt 3 ' src/limit.sh || echo cmd0 >> {}\nprintf '%s' '{pass_json}' > \"$1\"\nexit 0\n",
            order_log.display()
        ),
    )
    .unwrap();
    fs::write(
        &cmd1,
        format!(
            "if grep -q -- '-lt 3 ' src/limit.sh; then printf '%s' '{pass_json}' > \"$1\"; exit 0; fi\n\
             echo cmd1 >> {}\nprintf '%s' '{fail_json}' > \"$1\"\nexit 1\n",
            order_log.display()
        ),
    )
    .unwrap();
    fs::write(
        &narrow,
        format!("printf '%s' '{pass_json}' > \"$2\"\nexit 0\n"),
    )
    .unwrap();
    let cfg_path = lab.path("cfg.toml");
    let cfg_text = fs::read_to_string(lab.repo().join("saboteur.toml"))
        .unwrap()
        .replace(
            "mutant_floor_secs = 2",
            "mutant_floor_secs = 2\nmin_killed = 1",
        )
        .replace(
            "test = [[\"sh\", \"test.sh\"]]",
            &format!(
                "test = [[\"sh\", \"{}\", \"{{report}}\"], [\"sh\", \"{}\", \"{{report}}\"]]\n\
                 narrow_test = [\"sh\", \"{}\", \"{{test}}\", \"{{report}}\"]",
                cmd0.display(),
                cmd1.display(),
                narrow.display()
            ),
        )
        .replace(
            "evidence = { format = \"exit-code\", killed = [1], no_tests = [4] }",
            "evidence = { format = \"jest-json\" }",
        );
    fs::write(&cfg_path, cfg_text).unwrap();
    lab.generator(&answer(&[mutant("-lt 3", "-le 3")]));
    assert_eq!(lab.check_with(&cfg_path).0, 0);

    // Passing `narrow_test` falls back to `test` ordered with `killer_command = 1` first, so `cmd0` does not run.
    let _ = fs::remove_file(&order_log);
    let (code, report) = lab.check_with(&cfg_path);
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("PASS")),
        "{report:#}"
    );
    assert_eq!(fs::read_to_string(&order_log).unwrap(), "cmd1\ncmd1\n");

    // A flaky `narrow_test` (fails once, passes second) falls back to full `test`; if full `test` passes, mutant survives.
    let flaky_flag = lab.path("flaky_flag");
    fs::write(
        &narrow,
        format!(
            "if ! grep -q -- '-lt 3 ' src/limit.sh && [ ! -e {0} ]; then : > {0}; printf '%s' '{fail_json}' > \"$2\"; exit 1; fi\n\
             printf '%s' '{pass_json}' > \"$2\"\nexit 0\n",
            flaky_flag.display()
        ),
    )
    .unwrap();
    fs::write(
        &cmd1,
        format!("printf '%s' '{pass_json}' > \"$1\"\nexit 0\n"),
    )
    .unwrap();
    let (code, report) = lab.check_with(&cfg_path);
    assert_eq!(
        (code, &report["verdict"], &report["mutants"][0]["flaky"]),
        (1, &json!("SURVIVORS"), &json!(true)),
        "{report:#}"
    );
    let plan: Value = serde_json::from_slice(&fs::read(lab.path("plan.json")).unwrap()).unwrap();
    let saved = &plan["files"]["src/limit.sh"]["mutants"][0];
    assert_eq!(saved["open"], true);
    assert!(saved.get("killer_test").is_none() && saved.get("killer_command").is_none());
}

#[test]
fn narrow_test_failing_on_clean_code_during_confirm_blocks() {
    let lab = Lab::new();
    let tripped = lab.path("tripped");
    let narrow = lab.path("narrow.sh");
    fs::write(
        &narrow,
        format!(
            "if grep -q -- '-lt 3 ' src/limit.sh; then [ ! -e {0} ] || exit 1; exit 0; fi\n\
             : > {0}\nexit 1\n",
            tripped.display()
        ),
    )
    .unwrap();
    let cfg = lab.config_with(
        "test = [[\"sh\", \"test.sh\"]]",
        &format!(
            "test = [[\"sh\", \"test.sh\"]]\nnarrow_test = [\"sh\", \"{}\", \"{{test}}\"]",
            narrow.display()
        ),
    );

    assert_eq!(lab.check_with(&cfg).0, 0);
    let mut raw: Value = serde_json::from_slice(&fs::read(lab.path("plan.json")).unwrap()).unwrap();
    for entry in raw["files"]["src/limit.sh"]["mutants"]
        .as_array_mut()
        .unwrap()
    {
        entry["killer_test"] = json!("limit::allow");
        entry["killer_command"] = json!(0);
    }
    fs::write(lab.path("plan.json"), raw.to_string()).unwrap();

    let (code, report) = lab.check_with(&cfg);
    assert_eq!(
        (
            code,
            &report["verdict"],
            &report["kills_confirmed"],
            &report["failure"]["stage"]
        ),
        (4, &json!("BLOCKED"), &json!(false), &json!("baseline")),
        "{report:#}"
    );
}

#[test]
fn exit_code_narrow_test_preserves_killer_test_on_replay_and_rust_strips_prefix() {
    let lab = Lab::new();
    let narrow_arg = lab.path("narrow_arg");
    fs::create_dir_all(lab.repo().join("rust")).unwrap();
    lab.write("rust/a.rs", "fn a() -> u8 { 1 }\n");
    lab.write(
        "test.sh",
        "if grep -q '{ 2 }' rust/a.rs; then exit 0; fi\n\
         printf '     Summary [   0.001s] 1 test run: 0 passed, 1 failed, 0 skipped\\n'\n\
         printf '        FAIL [   0.001s] (1/1) mypkg::lib tests::k\\n'\n\
         exit 100\n",
    );
    lab.write(
        "narrow.sh",
        &format!(
            "if grep -q '{{ 2 }}' rust/a.rs; then exit 0; fi\nprintf '%s\\n' \"$1\" >> {}\nexit 100\n",
            narrow_arg.display()
        ),
    );
    let base_cfg = fs::read_to_string(lab.repo().join("saboteur.toml")).unwrap();
    let rust_cfg = base_cfg
        .replace("ignore = [", "ignore = [\"narrow.sh\", ")
        .replace("name = \"shell\"", "name = \"rust\"\nlanguage = \"rust\"")
        .replace("include = [\"src/*.sh\"]", "include = [\"rust/*.rs\"]")
        .replace("[\"sh\", \"-n\", \"{file}\"]", "[\"true\"]")
        .replace(
            "evidence = { format = \"exit-code\", killed = [1], no_tests = [4] }",
            "evidence = { format = \"exit-code\", killed = [100], no_tests = [4] }",
        );
    lab.write("saboteur.toml", &rust_cfg);
    lab.commit();
    lab.write("rust/a.rs", "fn a() -> u8 { 2 }\n");
    lab.commit();
    lab.generator(&answer(&[
        json!({"file": "rust/a.rs", "search": "{ 2 }", "replace": "{ 3 }", "rationale": "r"}),
    ]));
    let cfg_one = lab.config_with(
        "mutant_floor_secs = 2",
        "mutant_floor_secs = 2\nmin_killed = 1",
    );
    assert_eq!(lab.check_with(&cfg_one).0, 0);
    let plan: Value = serde_json::from_slice(&fs::read(lab.path("plan.json")).unwrap()).unwrap();
    assert_eq!(
        plan["files"]["rust/a.rs"]["mutants"][0]["killer_test"],
        "mypkg::lib tests::k"
    );

    let narrow_cfg = lab.config_with(
        "mutant_floor_secs = 2\n",
        "mutant_floor_secs = 2\nmin_killed = 1\n",
    );
    let text = fs::read_to_string(&narrow_cfg).unwrap().replace(
        "test = [[\"sh\", \"test.sh\"]]",
        "test = [[\"sh\", \"test.sh\"]]\nnarrow_test = [\"sh\", \"narrow.sh\", \"{test}\"]",
    );
    fs::write(&narrow_cfg, text).unwrap();
    let (code, report) = lab.check_with(&narrow_cfg);
    assert_eq!(
        (code, &report["verdict"]),
        (0, &json!("PASS")),
        "{report:#}"
    );
    assert_eq!(
        fs::read_to_string(&narrow_arg).unwrap(),
        "tests::k\ntests::k\n"
    );
    let plan_after: Value =
        serde_json::from_slice(&fs::read(lab.path("plan.json")).unwrap()).unwrap();
    assert_eq!(
        plan_after["files"]["rust/a.rs"]["mutants"][0]["killer_test"],
        "mypkg::lib tests::k"
    );
}

#[test]
fn mutants_json_without_killer_fields_is_backwards_compatible() {
    let lab = Lab::new();
    let narrow = lab.path("narrow.sh");
    fs::write(&narrow, "exit 1\n").unwrap();
    assert_eq!(lab.check().0, 0);
    let mut plan: Value =
        serde_json::from_slice(&fs::read(lab.path("plan.json")).unwrap()).unwrap();
    for entry in plan["files"]["src/limit.sh"]["mutants"]
        .as_array_mut()
        .unwrap()
    {
        entry.as_object_mut().unwrap().remove("killer_test");
        entry.as_object_mut().unwrap().remove("killer_command");
    }
    fs::write(lab.path("plan.json"), plan.to_string()).unwrap();

    let cfg = lab.config_with(
        "test = [[\"sh\", \"test.sh\"]]",
        &format!(
            "test = [[\"sh\", \"test.sh\"]]\nnarrow_test = [\"sh\", \"{}\", \"{{test}}\"]",
            narrow.display()
        ),
    );
    let (code, report) = lab.check_with(&cfg);
    assert_eq!(
        (
            code,
            &report["verdict"],
            &report["plan"]["plan_reused"],
            lab.calls()
        ),
        (0, &json!("PASS"), &json!(true), 1),
        "{report:#}"
    );
}

#[test]
fn check_still_rejects_broken_mutants_after_a_survivor() {
    let lab = Lab::new();
    lab.generator(&answer(&[
        mutant("# limit is 3", "# limit is 3 still"),
        mutant("[ \"$1\" -lt 3 ]", "if then fi"),
    ]));
    let (code, report) = lab.check();
    assert_eq!(
        (
            code,
            &report["counts"]["survived"],
            &report["counts"]["check_failed"]
        ),
        (1, &json!(1), &json!(1)),
        "{report:#}"
    );
}

#[test]
fn narrow_test_timeout_falls_back_to_full_test_list() {
    let lab = Lab::new();
    let cfg_full = lab.config_with(
        "test = [[\"sh\", \"test.sh\"]]",
        "test = [[\"sh\", \"-c\", \"sh test.sh || { echo '<testsuite><testcase name=\\\"t\\\"><failure/></testcase></testsuite>' > {report}; exit 1; }\"]]",
    );
    assert_eq!(lab.check_with(&cfg_full).0, 0);

    let slow = lab.path("slow_narrow.sh");
    fs::write(&slow, "sleep 3\n").unwrap();
    let cfg_narrow = fs::read_to_string(&cfg_full)
        .unwrap()
        .replace("mutant_floor_secs = 2", "mutant_floor_secs = 1")
        .replace(
            "evidence =",
            &format!(
                "narrow_test = [\"sh\", \"{}\", \"{{test}}\"]\nevidence =",
                slow.display()
            ),
        );
    let narrow_path = lab.path("narrow_timeout.toml");
    fs::write(&narrow_path, cfg_narrow).unwrap();
    let (code, report) = lab.check_with(&narrow_path);
    assert_eq!(
        (
            code,
            &report["verdict"],
            &report["counts"]["killed"],
            &report["counts"]["timed_out"]
        ),
        (0, &json!("PASS"), &json!(2), &json!(0)),
        "{report:#}"
    );
}

#[test]
fn parallel_confirmation_runs_unused_test_commands_to_catch_clashes() {
    let lab = Lab::new();
    let clash = lab.path("clash");
    let first = lab.path("first.sh");
    let second = lab.path("second.sh");
    // first.sh kills mutants and leaves a lasting marker; second.sh fails if the marker exists.
    fs::write(
        &first,
        format!("sh test.sh || {{ touch '{}'; exit 1; }}\n", clash.display()),
    )
    .unwrap();
    fs::write(
        &second,
        format!("if [ -f '{}' ]; then exit 1; fi\n", clash.display()),
    )
    .unwrap();
    let cfg = lab.config_with(
        "test = [[\"sh\", \"test.sh\"]]",
        &format!(
            "test = [[\"sh\", \"{}\"], [\"sh\", \"{}\"]]",
            first.display(),
            second.display()
        ),
    );
    let mut cmd = lab.command("check");
    cmd.args(["--config"]).arg(&cfg).args(["--jobs", "2"]);
    let (code, _, _) = output(cmd);
    let report: Value =
        serde_json::from_slice(&fs::read(lab.path("report.json")).unwrap()).unwrap();
    // Pre-run baseline passes on both workers, first.sh kills every mutant so second.sh is unused,
    // and post-run confirmation with --jobs 2 must still run second.sh and block on the clash.
    assert_eq!(
        (code, &report["verdict"]),
        (4, &json!("BLOCKED")),
        "{report:#}"
    );
}

#[test]
fn unconfirmed_narrow_test_clears_remembered_killer_for_next_run() {
    let lab = Lab::new();
    let cfg_full = lab.config_with(
        "test = [[\"sh\", \"test.sh\"]]",
        "test = [[\"sh\", \"-c\", \"sh test.sh || { echo '<testsuite><testcase name=\\\"t\\\"><failure/></testcase></testsuite>' > {report}; exit 1; }\"]]",
    );
    assert_eq!(lab.check_with(&cfg_full).0, 0);

    // Narrow test always fails (even on clean code), simulating a renamed or non-standalone test.
    let broken = lab.path("broken_narrow.sh");
    fs::write(&broken, "exit 1\n").unwrap();
    let cfg_narrow = fs::read_to_string(&cfg_full).unwrap().replace(
        "evidence =",
        &format!(
            "narrow_test = [\"sh\", \"{}\", \"{{test}}\"]\nevidence =",
            broken.display()
        ),
    );
    let narrow_path = lab.path("broken_narrow.toml");
    fs::write(&narrow_path, cfg_narrow).unwrap();

    // First run with the broken narrow test blocks on clean confirmation and clears killer_test.
    let (code1, report1) = lab.check_with(&narrow_path);
    assert_eq!(
        (code1, &report1["verdict"]),
        (4, &json!("BLOCKED")),
        "{report1:#}"
    );
    let plan_after_block: Value =
        serde_json::from_slice(&fs::read(lab.path("plan.json")).unwrap()).unwrap();
    for entry in plan_after_block["files"]["src/limit.sh"]["mutants"]
        .as_array()
        .unwrap()
    {
        assert_eq!(entry.get("killer_test"), None);
    }

    // Second run recovers automatically by falling back to `test`.
    let (code2, report2) = lab.check_with(&narrow_path);
    assert_eq!(
        (code2, &report2["verdict"], &report2["counts"]["killed"]),
        (0, &json!("PASS"), &json!(2)),
        "{report2:#}"
    );

    // Third run still passes instead of re-arming the same failing narrow test name.
    let (code3, report3) = lab.check_with(&narrow_path);
    assert_eq!(
        (code3, &report3["verdict"], &report3["counts"]["killed"]),
        (0, &json!("PASS"), &json!(2)),
        "{report3:#}"
    );
}

#[test]
fn dropping_a_test_command_invalidates_remembered_killer_test() {
    let lab = Lab::new();
    let slow = lab.path("slow.sh");
    let fast = lab.path("fast.sh");
    fs::write(&fast, "exit 0\n").unwrap();
    fs::write(
        &slow,
        "sh test.sh || { echo '<testsuite><testcase name=\"slow_one\"><failure/></testcase></testsuite>' > \"$1\"; exit 1; }\n",
    )
    .unwrap();
    let cfg_both = lab.config_with(
        "test = [[\"sh\", \"test.sh\"]]",
        &format!(
            "test = [[\"sh\", \"{}\"], [\"sh\", \"{}\", \"{{report}}\"]]\nnarrow_test = [\"sh\", \"{}\", \"{{report}}\", \"{{test}}\"]",
            fast.display(),
            slow.display(),
            slow.display()
        ),
    );
    let (code1, report1) = lab.check_with(&cfg_both);
    assert_eq!(
        (code1, &report1["verdict"]),
        (0, &json!("PASS")),
        "{report1:#}"
    );

    // Drop slow.sh from `test` while leaving narrow_test pointing at slow.sh.
    let cfg_fast_only = lab.config_with(
        "test = [[\"sh\", \"test.sh\"]]",
        &format!(
            "test = [[\"sh\", \"{}\"]]\nnarrow_test = [\"sh\", \"{}\", \"{{report}}\", \"{{test}}\"]",
            fast.display(),
            slow.display()
        ),
    );
    let (code2, report2) = lab.check_with(&cfg_fast_only);
    assert_eq!(
        (code2, &report2["verdict"], &report2["counts"]["survived"]),
        (1, &json!("SURVIVORS"), &json!(2)),
        "{report2:#}"
    );
}
