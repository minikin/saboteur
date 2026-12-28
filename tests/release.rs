//! Release workflow and Homebrew formula generation tests.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const WORKFLOW: &str = ".github/workflows/release.yml";
const SCRIPT: &str = "scripts/homebrew-formula.sh";

const SHA_ARM_MAC: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SHA_X64_MAC: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const SHA_ARM_LINUX: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const SHA_X64_LINUX: &str = "3333333333333333333333333333333333333333333333333333333333333333";

type TestResult = Result<(), Box<dyn Error>>;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn script_path() -> PathBuf {
    root().join(SCRIPT)
}

fn run_formula(args: &[&str]) -> Result<Output, Box<dyn Error>> {
    Ok(Command::new(script_path()).args(args).output()?)
}

fn tool_exists(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn write_sums(
    dir: &Path,
    lines: &[String],
) -> Result<PathBuf, Box<dyn Error>> {
    let path = dir.join("SHA256SUMS");
    fs::write(&path, format!("{}\n", lines.join("\n")))?;
    Ok(path)
}

fn standard_sums_lines(prefix: &str) -> Vec<String> {
    [
        (SHA_ARM_MAC, "saboteur-aarch64-apple-darwin.tar.gz"),
        (SHA_X64_MAC, "saboteur-x86_64-apple-darwin.tar.gz"),
        (SHA_ARM_LINUX, "saboteur-aarch64-unknown-linux-musl.tar.gz"),
        (SHA_X64_LINUX, "saboteur-x86_64-unknown-linux-musl.tar.gz"),
    ]
    .into_iter()
    .map(|(sha, file)| format!("{sha}  {prefix}{file}"))
    .collect()
}

fn assert_formula_contents(
    formula: &str,
    version: &str,
    repo: &str,
) {
    assert!(formula.contains("class Saboteur < Formula"), "{formula}");
    assert!(formula.contains("desc \""), "{formula}");
    assert!(
        formula.contains(&format!("homepage \"https://github.com/{repo}\"")),
        "{formula}"
    );
    assert!(
        formula.contains(&format!("version \"{version}\"")),
        "{formula}"
    );
    assert!(formula.contains("license \"MIT\""), "{formula}");
    assert!(formula.contains("on_macos do"), "{formula}");
    assert!(formula.contains("on_linux do"), "{formula}");
    assert!(formula.contains("on_arm do"), "{formula}");
    assert!(formula.contains("on_intel do"), "{formula}");
    assert!(formula.contains("bin.install \"saboteur\""), "{formula}");
    assert!(
        formula.contains("assert_match version.to_s, shell_output(\"#{bin}/saboteur --version\")"),
        "{formula}"
    );

    let base = format!("https://github.com/{repo}/releases/download/v{version}");
    for (target, sha) in [
        ("aarch64-apple-darwin", SHA_ARM_MAC),
        ("x86_64-apple-darwin", SHA_X64_MAC),
        ("aarch64-unknown-linux-musl", SHA_ARM_LINUX),
        ("x86_64-unknown-linux-musl", SHA_X64_LINUX),
    ] {
        assert!(
            formula.contains(&format!("url \"{base}/saboteur-{target}.tar.gz\"")),
            "missing url for {target} in {formula}"
        );
        assert!(
            formula.contains(&format!("sha256 \"{sha}\"")),
            "missing sha256 for {target} in {formula}"
        );
    }
}

fn check_ruby_syntax(
    dir: &Path,
    formula: &str,
) -> TestResult {
    if !tool_exists("ruby") {
        return Ok(());
    }
    let rb = dir.join("saboteur.rb");
    fs::write(&rb, formula)?;
    let out = Command::new("ruby").arg("-c").arg(&rb).output()?;
    assert!(
        out.status.success(),
        "ruby -c failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

#[test]
fn release_workflow_parses_as_yaml_and_preserves_jobs() -> TestResult {
    let workflow_path = root().join(WORKFLOW);
    let text = fs::read_to_string(&workflow_path)?;

    if tool_exists("ruby") {
        let out = Command::new("ruby")
            .args([
                "-e",
                "require 'yaml'; data = YAML.load_file(ARGV[0]); abort('missing jobs') unless data.is_a?(Hash) && data['jobs'].is_a?(Hash)",
            ])
            .arg(&workflow_path)
            .output()?;
        assert!(
            out.status.success(),
            "ruby YAML check failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    } else if tool_exists("python3") {
        let has_pyyaml = Command::new("python3")
            .args(["-c", "import yaml"])
            .output()
            .is_ok_and(|out| out.status.success());
        if has_pyyaml {
            let out = Command::new("python3")
                .args([
                    "-c",
                    "import sys, yaml; data = yaml.safe_load(open(sys.argv[1])); assert 'jobs' in data",
                ])
                .arg(&workflow_path)
                .output()?;
            assert!(
                out.status.success(),
                "python3 YAML check failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    for job in ["check:", "build:", "release:", "install:", "homebrew:"] {
        assert!(text.contains(job), "missing job {job}");
    }
    for target in [
        "x86_64-unknown-linux-musl",
        "aarch64-unknown-linux-musl",
        "aarch64-apple-darwin",
        "x86_64-apple-darwin",
    ] {
        assert!(text.contains(target), "missing build target {target}");
    }

    let (_, homebrew) = text
        .split_once("\n  homebrew:\n")
        .ok_or("missing homebrew job block")?;
    for expected in [
        "needs: [release, install]",
        "if: github.event_name == 'push'",
        "persist-credentials: false",
        "scripts/homebrew-formula.sh",
        "ruby -c saboteur.rb",
        "secrets.HOMEBREW_TAP_TOKEN",
        "GIT_ASKPASS",
        "https://github.com/minikin/homebrew-tap.git",
        "Formula/saboteur.rb",
        "diff --cached --quiet",
        "::warning::HOMEBREW_TAP_TOKEN is not set",
    ] {
        assert!(
            homebrew.contains(expected),
            "homebrew job missing {expected}"
        );
    }
    Ok(())
}

#[test]
fn homebrew_formula_script_renders_valid_formula_across_formats() -> TestResult {
    let mode = fs::metadata(script_path())?.permissions().mode();
    assert_ne!(mode & 0o111, 0, "{SCRIPT} must be executable");

    let dir = tempfile::tempdir()?;

    for (prefix, version_arg, repo_arg, expected_repo) in [
        ("", "0.2.0", None, "minikin/saboteur"),
        ("./", "v0.2.0", None, "minikin/saboteur"),
        ("*", "v0.2.0", Some("acme/saboteur"), "acme/saboteur"),
        ("*./", "0.2.0", Some("acme/saboteur"), "acme/saboteur"),
    ] {
        let sums = write_sums(dir.path(), &standard_sums_lines(prefix))?;
        let sums_str = sums.to_str().ok_or("non-utf8 tempdir path")?;
        let out = match repo_arg {
            Some(repo) => run_formula(&[version_arg, sums_str, repo])?,
            None => run_formula(&[version_arg, sums_str])?,
        };
        assert!(
            out.status.success(),
            "script failed for prefix={prefix:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let formula = String::from_utf8(out.stdout)?;
        assert_formula_contents(&formula, "0.2.0", expected_repo);
        check_ruby_syntax(dir.path(), &formula)?;
    }

    let upper_lines: Vec<String> = standard_sums_lines("")
        .into_iter()
        .map(|line| {
            let (hash, rest) = line.split_at(64);
            format!("{}{rest}", hash.to_ascii_uppercase())
        })
        .collect();
    let upper_sums = write_sums(dir.path(), &upper_lines)?;
    let out = run_formula(&["v0.2.0", upper_sums.to_str().ok_or("non-utf8 path")?])?;
    assert!(out.status.success());
    let formula = String::from_utf8(out.stdout)?;
    assert_formula_contents(&formula, "0.2.0", "minikin/saboteur");
    Ok(())
}

#[test]
fn homebrew_formula_script_rejects_missing_or_invalid_inputs() -> TestResult {
    let dir = tempfile::tempdir()?;

    let mut incomplete = standard_sums_lines("");
    incomplete.pop();
    let incomplete_path = write_sums(dir.path(), &incomplete)?;
    let incomplete_str = incomplete_path.to_str().ok_or("non-utf8 path")?;
    let out = run_formula(&["0.2.0", incomplete_str])?;
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("saboteur-x86_64-unknown-linux-musl.tar.gz"),
        "unexpected stderr: {err}"
    );

    let short_hash = "deadbeef";
    let mut bad_len = standard_sums_lines("");
    bad_len[0] = format!("{short_hash}  saboteur-aarch64-apple-darwin.tar.gz");
    let bad_len_path = write_sums(dir.path(), &bad_len)?;
    let out = run_formula(&["0.2.0", bad_len_path.to_str().ok_or("non-utf8 path")?])?;
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("64 hex"), "unexpected stderr: {err}");

    let non_hex = format!("{}zzzz", &SHA_ARM_MAC[..60]);
    let mut bad_hex = standard_sums_lines("");
    bad_hex[0] = format!("{non_hex}  saboteur-aarch64-apple-darwin.tar.gz");
    let bad_hex_path = write_sums(dir.path(), &bad_hex)?;
    let out = run_formula(&["0.2.0", bad_hex_path.to_str().ok_or("non-utf8 path")?])?;
    assert!(!out.status.success());

    let mut conflict = standard_sums_lines("");
    conflict.push(format!(
        "{SHA_X64_MAC}  saboteur-aarch64-apple-darwin.tar.gz"
    ));
    let conflict_path = write_sums(dir.path(), &conflict)?;
    let out = run_formula(&["0.2.0", conflict_path.to_str().ok_or("non-utf8 path")?])?;
    assert!(!out.status.success());

    let valid_path = write_sums(dir.path(), &standard_sums_lines(""))?;
    let valid_str = valid_path.to_str().ok_or("non-utf8 path")?;
    for empty_ver in ["", "v"] {
        let out = run_formula(&[empty_ver, valid_str])?;
        assert!(!out.status.success());
    }

    let missing_file = dir.path().join("does-not-exist");
    let out = run_formula(&["0.2.0", missing_file.to_str().ok_or("non-utf8 path")?])?;
    assert!(!out.status.success());

    let out = run_formula(&["0.2.0"])?;
    assert!(!out.status.success());
    Ok(())
}
