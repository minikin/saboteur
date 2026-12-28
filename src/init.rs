//! Repository detection and config initialization (`saboteur init`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use serde::Serialize;
use serde_json::Value;

use crate::config::{Config, FILE_NAME};
use crate::exec::Interrupt;
use crate::repo::Repo;
use crate::stop::{Result, Stop, internal};
use crate::{Common, Provider};

pub(crate) struct InitArgs {
    pub(crate) repo: PathBuf,
    pub(crate) out: Option<PathBuf>,
    pub(crate) force: bool,
    pub(crate) provider: Option<Provider>,
    pub(crate) model: Option<String>,
    pub(crate) cache_dir: Option<PathBuf>,
    pub(crate) base: Option<String>,
    pub(crate) head: String,
    pub(crate) baseline_out: Option<PathBuf>,
    pub(crate) no_baseline: bool,
}

#[derive(Serialize)]
struct GeneratedConfig {
    schema: u32,
    ignore: Vec<String>,
    generator: GeneratedGenerator,
    target: Vec<GeneratedTarget>,
}

#[derive(Serialize)]
struct GeneratedGenerator {
    command: Vec<String>,
    pass_env: Vec<String>,
}

#[derive(Serialize)]
struct GeneratedSetup {
    run: Vec<String>,
    inputs: Vec<String>,
}

#[derive(Serialize)]
#[serde(tag = "format", rename_all = "kebab-case")]
enum GeneratedEvidence {
    JestJson,
    ExitCode {
        killed: Vec<i32>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        no_tests: Vec<i32>,
    },
}

#[derive(Serialize)]
struct GeneratedTarget {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<&'static str>,
    include: Vec<String>,
    tests: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    check: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    check_rejects: Option<String>,
    test: Vec<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    narrow_test: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    normalize: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    setup: Vec<GeneratedSetup>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
    evidence: GeneratedEvidence,
}

struct DetectedTarget {
    target: GeneratedTarget,
    ignore: Vec<String>,
}

enum BaselineRange {
    Run(Option<String>),
    Skip(&'static str),
}

pub(crate) fn run(args: InitArgs) -> ExitCode {
    match execute(args) {
        Ok(code) => code,
        Err(Stop::Usage(message)) => {
            eprintln!("error: {message}");
            ExitCode::from(2)
        },
        Err(Stop::Failed(failure)) => {
            eprintln!("error: {}", failure.message);
            ExitCode::from(4)
        },
    }
}

fn execute(args: InitArgs) -> Result<ExitCode> {
    let repo_dir = validate_repo_dir(&args.repo)?;
    let out_path = args.out.clone().unwrap_or_else(|| repo_dir.join(FILE_NAME));
    ensure_can_write(&out_path, args.force)?;
    let provider = resolve_provider(args.provider)?;
    let (toml_text, target_names) = build_config(&repo_dir, provider, args.model.as_deref())?;
    Config::parse(&toml_text)?;
    write_atomic(&out_path, &toml_text, args.force)?;
    eprintln!(
        "wrote {} (targets: {}, provider: {})",
        out_path.display(),
        target_names.join(", "),
        provider.as_str()
    );
    if args.no_baseline {
        return Ok(ExitCode::SUCCESS);
    }
    run_init_baseline(&repo_dir, out_path, args)
}

fn validate_repo_dir(repo: &Path) -> Result<PathBuf> {
    let canonical = std::fs::canonicalize(repo)
        .map_err(|e| Stop::Usage(format!("--repo {}: {e}", repo.display())))?;
    if !canonical.is_dir() {
        return Err(Stop::Usage(format!(
            "--repo {} is not a directory",
            repo.display()
        )));
    }
    Ok(canonical)
}

fn ensure_can_write(
    path: &Path,
    force: bool,
) -> Result<()> {
    if !force && std::fs::symlink_metadata(path).is_ok() {
        return Err(Stop::Usage(format!(
            "{} already exists, pass --force to overwrite",
            path.display()
        )));
    }
    Ok(())
}

fn resolve_provider(explicit: Option<Provider>) -> Result<Provider> {
    if let Some(provider) = explicit {
        return Ok(provider);
    }
    if find_on_path("claude").is_some() {
        return Ok(Provider::Claude);
    }
    if find_on_path("codex").is_some() {
        return Ok(Provider::Codex);
    }
    if std::env::var_os("OPENAI_API_KEY").is_some_and(|v| !v.to_string_lossy().trim().is_empty()) {
        return Ok(Provider::Openai);
    }
    Err(Stop::Usage(
        "no generator found: install claude or codex on PATH, set OPENAI_API_KEY, or pass \
         --provider"
            .to_owned(),
    ))
}

fn find_on_path(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(bin))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
}

fn build_config(
    repo_dir: &Path,
    provider: Provider,
    model: Option<&str>,
) -> Result<(String, Vec<String>)> {
    let detected = detect_targets(repo_dir)?;
    let mut ignore = Vec::new();
    let mut seen_ignore = BTreeSet::new();
    let mut targets = Vec::with_capacity(detected.len());
    let mut names = Vec::with_capacity(detected.len());
    for entry in detected {
        for rule in entry.ignore {
            if seen_ignore.insert(rule.clone()) {
                ignore.push(rule);
            }
        }
        names.push(entry.target.name.clone());
        targets.push(entry.target);
    }
    let config = GeneratedConfig {
        schema: 1,
        ignore,
        generator: build_generator(provider, model),
        target: targets,
    };
    let text =
        toml::to_string_pretty(&config).map_err(|e| internal("serialize generated config", e))?;
    Ok((text, names))
}

fn build_generator(
    provider: Provider,
    model: Option<&str>,
) -> GeneratedGenerator {
    let mut command = vec![
        "/usr/bin/env".to_owned(),
        "saboteur".to_owned(),
        "generate".to_owned(),
        "--provider".to_owned(),
        provider.as_str().to_owned(),
    ];
    if let Some(model) = model {
        command.push("--model".to_owned());
        command.push(model.to_owned());
    }
    let pass_env = match provider {
        Provider::Claude => ["HOME", "PATH", "USER", "SABOTEUR_MODEL"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        Provider::Codex => ["HOME", "PATH", "USER", "CODEX_HOME", "SABOTEUR_MODEL"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        Provider::Openai => [
            "PATH",
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "SABOTEUR_MODEL",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    };
    GeneratedGenerator { command, pass_env }
}

fn detect_targets(repo_dir: &Path) -> Result<Vec<DetectedTarget>> {
    let mut out = Vec::new();
    if repo_dir.join("Cargo.toml").is_file() {
        out.push(rust_target(find_on_path("cargo-nextest").is_some()));
    }
    if repo_dir.join("package.json").is_file() {
        out.push(node_target(repo_dir)?);
    }
    if repo_dir.join("pyproject.toml").is_file() {
        out.push(python_target(repo_dir));
    }
    if repo_dir.join("go.mod").is_file() {
        out.push(go_target());
    }
    if out.is_empty() {
        return Err(Stop::Usage(format!(
            "no supported manifest found in {} (expected Cargo.toml, package.json, \
             pyproject.toml, or go.mod)",
            repo_dir.display()
        )));
    }
    Ok(out)
}

fn rust_target(has_nextest: bool) -> DetectedTarget {
    let strings = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let env = BTreeMap::from([
        ("CARGO_PROFILE_DEV_DEBUG".to_owned(), "0".to_owned()),
        ("CARGO_PROFILE_TEST_DEBUG".to_owned(), "0".to_owned()),
        (
            "CARGO_ENCODED_RUSTFLAGS".to_owned(),
            "--cap-lints=warn".to_owned(),
        ),
    ]);
    let (check, test, narrow_test, evidence) = if has_nextest {
        (
            strings(&["cargo", "nextest", "run", "--workspace", "--no-run"]),
            vec![
                strings(&[
                    "cargo",
                    "nextest",
                    "run",
                    "--workspace",
                    "-E",
                    "test(/^{module}::/)",
                ]),
                strings(&["cargo", "nextest", "run", "--workspace"]),
            ],
            Some(strings(&[
                "cargo",
                "nextest",
                "run",
                "--workspace",
                "-E",
                "test(={test})",
            ])),
            GeneratedEvidence::ExitCode {
                killed: vec![100],
                no_tests: vec![4],
            },
        )
    } else {
        (
            strings(&["cargo", "test", "--workspace", "--no-run"]),
            vec![
                strings(&["cargo", "test", "--workspace", "{module}::"]),
                strings(&["cargo", "test", "--workspace"]),
            ],
            None,
            GeneratedEvidence::ExitCode {
                killed: vec![101],
                no_tests: Vec::new(),
            },
        )
    };
    DetectedTarget {
        target: GeneratedTarget {
            name: "rust".to_owned(),
            language: Some("rust"),
            include: strings(&["src/**/*.rs", "crates/*/src/**/*.rs"]),
            tests: strings(&["tests/**/*.rs", "crates/*/tests/**/*.rs"]),
            check: Some(check),
            check_rejects: Some(
                r"(?m)^(\x1b\[[0-9;]*m)*error(\[E\d+\])?[^\n]*\n[^\n]*--> [^\n]*\.rs:\d".to_owned(),
            ),
            test,
            narrow_test,
            normalize: None,
            setup: Vec::new(),
            env,
            evidence,
        },
        ignore: strings(&[
            "tests/**",
            "crates/*/tests/**",
            "**/tests.rs",
            "**/Cargo.toml",
            "Cargo.lock",
            "saboteur.toml",
            ".gitignore",
            "**/*.md",
        ]),
    }
}

fn node_target(repo_dir: &Path) -> Result<DetectedTarget> {
    let bytes = std::fs::read(repo_dir.join("package.json"))
        .map_err(|e| Stop::Usage(format!("cannot read package.json: {e}")))?;
    let pkg: Value = serde_json::from_slice(&bytes)
        .map_err(|e| Stop::Usage(format!("invalid package.json: {e}")))?;
    let has_ts = repo_dir.join("tsconfig.json").is_file() || has_npm_dep(&pkg, "typescript");
    let has_src = repo_dir.join("src").is_dir();
    let (test, evidence) = detect_node_runner(repo_dir, &pkg);
    let (setup, lock_ignore) = detect_node_lockfile(repo_dir);
    let (check, check_rejects) = if has_ts {
        (
            Some(vec![
                "./node_modules/.bin/tsc".to_owned(),
                "--noEmit".to_owned(),
                "--pretty".to_owned(),
                "false".to_owned(),
            ]),
            Some(r"error TS\d+".to_owned()),
        )
    } else {
        (
            Some(vec![
                "node".to_owned(),
                "--check".to_owned(),
                "{file}".to_owned(),
            ]),
            Some("SyntaxError".to_owned()),
        )
    };
    let normalize =
        if has_npm_dep(&pkg, "esbuild") || repo_dir.join("node_modules/.bin/esbuild").exists() {
            Some(vec![
                "./node_modules/.bin/esbuild".to_owned(),
                "--loader={loader}".to_owned(),
                "--minify-whitespace".to_owned(),
            ])
        } else {
            None
        };
    let include = match (has_src, has_ts) {
        (true, true) => vec!["src/**/*.{ts,tsx}".to_owned()],
        (true, false) => vec!["src/**/*.{js,mjs,cjs}".to_owned()],
        (false, true) => vec!["**/*.{ts,tsx}".to_owned()],
        (false, false) => vec!["**/*.{js,mjs,cjs}".to_owned()],
    };
    let mut ignore: Vec<String> = [
        "**/*.test.ts",
        "**/*.test.tsx",
        "**/*.spec.ts",
        "**/*.spec.tsx",
        "**/*.test.js",
        "**/*.test.jsx",
        "**/*.spec.js",
        "**/*.spec.jsx",
        "**/__tests__/**",
        "package.json",
        "tsconfig.json",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    ignore.extend(lock_ignore);
    ignore.extend(["saboteur.toml", ".gitignore", "**/*.md"].map(str::to_owned));
    Ok(DetectedTarget {
        target: GeneratedTarget {
            name: "web".to_owned(),
            language: None,
            include,
            tests: vec![
                "**/*.{test,spec}.{ts,tsx,js,jsx}".to_owned(),
                "**/__tests__/**/*.{ts,tsx,js,jsx}".to_owned(),
            ],
            check,
            check_rejects,
            test,
            narrow_test: None,
            normalize,
            setup,
            env: BTreeMap::new(),
            evidence,
        },
        ignore,
    })
}

fn has_npm_dep(
    pkg: &Value,
    name: &str,
) -> bool {
    ["dependencies", "devDependencies"]
        .iter()
        .any(|section| pkg.get(section).and_then(|deps| deps.get(name)).is_some())
}

fn script_mentions(
    pkg: &Value,
    tool: &str,
) -> bool {
    pkg.get("scripts")
        .and_then(|scripts| scripts.get("test"))
        .and_then(Value::as_str)
        .is_some_and(|script| script.contains(tool))
}

fn detect_node_runner(
    repo_dir: &Path,
    pkg: &Value,
) -> (Vec<Vec<String>>, GeneratedEvidence) {
    let has_vitest = has_npm_dep(pkg, "vitest")
        || repo_dir.join("node_modules/.bin/vitest").exists()
        || script_mentions(pkg, "vitest");
    if has_vitest {
        let cmd = [
            "./node_modules/.bin/vitest",
            "related",
            "--run",
            "--passWithNoTests",
            "{file}",
            "--reporter=json",
            "--outputFile={report}",
        ]
        .map(str::to_owned)
        .into();
        return (vec![cmd], GeneratedEvidence::JestJson);
    }
    let has_jest = has_npm_dep(pkg, "jest")
        || repo_dir.join("node_modules/.bin/jest").exists()
        || script_mentions(pkg, "jest");
    if has_jest {
        let cmd = [
            "./node_modules/.bin/jest",
            "--findRelatedTests",
            "{file}",
            "--passWithNoTests",
            "--json",
            "--outputFile={report}",
        ]
        .map(str::to_owned)
        .into();
        return (vec![cmd], GeneratedEvidence::JestJson);
    }
    (
        vec![vec!["npm".to_owned(), "test".to_owned()]],
        GeneratedEvidence::ExitCode {
            killed: vec![1],
            no_tests: Vec::new(),
        },
    )
}

fn detect_node_lockfile(repo_dir: &Path) -> (Vec<GeneratedSetup>, Option<String>) {
    let lockfiles = [
        ("package-lock.json", ["npm", "ci"].as_slice()),
        (
            "pnpm-lock.yaml",
            ["pnpm", "install", "--frozen-lockfile"].as_slice(),
        ),
        (
            "yarn.lock",
            ["yarn", "install", "--frozen-lockfile"].as_slice(),
        ),
    ];
    for (file, cmd) in lockfiles {
        if repo_dir.join(file).is_file() {
            return (
                vec![GeneratedSetup {
                    run: cmd.iter().map(|s| (*s).to_owned()).collect(),
                    inputs: vec![file.to_owned()],
                }],
                Some(file.to_owned()),
            );
        }
    }
    (Vec::new(), None)
}

fn python_target(repo_dir: &Path) -> DetectedTarget {
    let strings = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let has_src = repo_dir.join("src").is_dir();
    let include = if has_src {
        strings(&["src/**/*.py"])
    } else {
        strings(&["**/*.py"])
    };
    let pythonpath = if has_src { "src" } else { "." };
    let env = BTreeMap::from([
        ("PYTHONDONTWRITEBYTECODE".to_owned(), "1".to_owned()),
        ("PYTHONPATH".to_owned(), pythonpath.to_owned()),
    ]);
    DetectedTarget {
        target: GeneratedTarget {
            name: "python".to_owned(),
            language: None,
            include,
            tests: strings(&[
                "**/tests/**/*.py",
                "**/test_*.py",
                "**/*_test.py",
                "**/tests.py",
                "**/conftest.py",
            ]),
            check: Some(strings(&[
                "python3",
                "-c",
                "import sys; compile(open(sys.argv[1], 'rb').read(), sys.argv[1], 'exec')",
                "{file}",
            ])),
            check_rejects: Some("SyntaxError|IndentationError".to_owned()),
            test: vec![strings(&[
                "python3",
                "-m",
                "pytest",
                "-q",
                "-p",
                "no:cacheprovider",
                "--junitxml={report}",
            ])],
            narrow_test: None,
            normalize: Some(strings(&[
                "python3",
                "-c",
                "import ast,sys; print(ast.dump(ast.parse(sys.stdin.buffer.read())))",
            ])),
            setup: Vec::new(),
            env,
            evidence: GeneratedEvidence::ExitCode {
                killed: vec![1],
                no_tests: vec![5],
            },
        },
        ignore: strings(&[
            "tests/**",
            "**/test_*.py",
            "**/*_test.py",
            "**/tests.py",
            "**/conftest.py",
            "pyproject.toml",
            "saboteur.toml",
            ".gitignore",
            "**/*.md",
        ]),
    }
}

fn go_target() -> DetectedTarget {
    let strings = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    DetectedTarget {
        target: GeneratedTarget {
            name: "go".to_owned(),
            language: None,
            include: strings(&["**/*.go"]),
            tests: strings(&["**/*_test.go"]),
            check: Some(strings(&[
                "sh",
                "-c",
                "go build ./... && go test -vet=off -run '^$' ./...",
            ])),
            check_rejects: Some(r"\.go:\d+".to_owned()),
            test: vec![
                strings(&["go", "test", "-vet=off", "./{dir}"]),
                strings(&["go", "test", "-vet=off", "./..."]),
            ],
            narrow_test: None,
            normalize: Some(strings(&["gofmt", "-s"])),
            setup: Vec::new(),
            env: BTreeMap::new(),
            evidence: GeneratedEvidence::ExitCode {
                killed: vec![1],
                no_tests: Vec::new(),
            },
        },
        ignore: strings(&[
            "**/*_test.go",
            "go.mod",
            "go.sum",
            "saboteur.toml",
            ".gitignore",
            "**/*.md",
        ]),
    }
}

fn write_atomic(
    path: &Path,
    text: &str,
    force: bool,
) -> Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        std::fs::set_permissions(
            file.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o644),
        )?;
        file.write_all(text.as_bytes())?;
        file.flush()?;
        if force {
            file.persist(path).map_err(|e| e.error)?;
        } else {
            file.persist_noclobber(path).map_err(|e| e.error)?;
        }
        Ok(())
    };
    write().map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            Stop::Usage(format!(
                "{} already exists, pass --force to overwrite",
                path.display()
            ))
        } else {
            internal("write config", e)
        }
    })
}

fn run_init_baseline(
    repo_dir: &Path,
    config_path: PathBuf,
    args: InitArgs,
) -> Result<ExitCode> {
    if !is_git_repo(repo_dir) {
        return Err(Stop::Usage(format!(
            "{} is not a git repository; initialize git or pass --no-baseline",
            args.repo.display()
        )));
    }
    let interrupt = Interrupt::install()?;
    let repo = Repo::open(repo_dir, interrupt)?;
    let base = match resolve_baseline_base(repo_dir, &repo, args.base, &args.head) {
        BaselineRange::Run(base) => base,
        BaselineRange::Skip(note) => {
            eprintln!("{note}");
            return Ok(ExitCode::SUCCESS);
        },
    };
    let out = match args.baseline_out {
        Some(path) => path,
        None => args
            .cache_dir
            .clone()
            .map_or_else(crate::default_cache, Ok)?
            .join("baseline-report.json"),
    };
    Ok(crate::run_baseline(Common {
        base,
        head: args.head,
        out,
        repo: args.repo,
        config: Some(config_path),
        cache_dir: args.cache_dir,
        jobs: 1,
    }))
}

fn resolve_baseline_base(
    repo_dir: &Path,
    repo: &Repo,
    explicit_base: Option<String>,
    head: &str,
) -> BaselineRange {
    if explicit_base.is_some() {
        return BaselineRange::Run(explicit_base);
    }
    let Ok(head_commit) = repo.commit(head) else {
        if head == "HEAD" && is_unborn_head(repo_dir) {
            return BaselineRange::Skip("skipping baseline: repository has no commits yet");
        }
        return BaselineRange::Run(None);
    };
    if let Ok((fork_base, _)) = repo.fork_point(&head_commit)
        && fork_base != head_commit
    {
        return BaselineRange::Run(None);
    }
    if let Ok(parent) = repo.commit(&format!("{head_commit}~1")) {
        return BaselineRange::Run(Some(parent));
    }
    BaselineRange::Skip("skipping baseline: repository has one commit and no branch diff")
}

fn clean_git_command(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd
}

fn is_git_repo(dir: &Path) -> bool {
    clean_git_command(dir)
        .args(["rev-parse", "--git-dir"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn is_unborn_head(dir: &Path) -> bool {
    let symbolic = clean_git_command(dir)
        .args(["symbolic-ref", "--quiet", "HEAD"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    let verified = clean_git_command(dir)
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    symbolic && !verified
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generator_config_includes_model_only_when_present() {
        let plain = build_generator(Provider::Claude, None);
        assert_eq!(
            plain.command,
            [
                "/usr/bin/env",
                "saboteur",
                "generate",
                "--provider",
                "claude"
            ]
        );
        assert!(plain.pass_env.contains(&"USER".to_owned()));

        let with_model = build_generator(Provider::Openai, Some("gpt-5.4"));
        assert_eq!(
            with_model.command,
            [
                "/usr/bin/env",
                "saboteur",
                "generate",
                "--provider",
                "openai",
                "--model",
                "gpt-5.4",
            ]
        );
        assert!(with_model.pass_env.contains(&"OPENAI_API_KEY".to_owned()));
        let codex = build_generator(Provider::Codex, None);
        assert!(codex.pass_env.contains(&"CODEX_HOME".to_owned()));
    }

    #[test]
    fn multi_manifest_config_deduplicates_ignore_rules_and_validates() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname=\"a\"\n").unwrap();
        std::fs::write(dir.path().join("go.mod"), "module example.com/a\n").unwrap();
        std::fs::write(dir.path().join("pyproject.toml"), "[project]\nname=\"a\"\n").unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("package.json"),
            r#"{"devDependencies":{"vitest":"1.0.0","typescript":"5.0.0","esbuild":"0.20.0"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("pnpm-lock.yaml"),
            "lockfileVersion: '9.0'\n",
        )
        .unwrap();

        let (toml_text, names) = build_config(dir.path(), Provider::Codex, None).unwrap();
        assert_eq!(names, ["rust", "web", "python", "go"]);
        let config = Config::parse(&toml_text).unwrap();
        assert_eq!(config.targets.len(), 4);
        assert_eq!(
            config
                .ignore
                .iter()
                .filter(|rule| rule.as_str() == "saboteur.toml")
                .count(),
            1
        );
        let python = config.targets.iter().find(|t| t.name == "python").unwrap();
        assert_eq!(
            python.env.get("PYTHONPATH").map(String::as_str),
            Some("src")
        );
        assert!(matches!(
            &python.evidence,
            crate::config::Evidence::ExitCode { no_tests, .. } if no_tests == &[5]
        ));
        let web = config.targets.iter().find(|t| t.name == "web").unwrap();
        assert!(
            web.check
                .as_ref()
                .is_some_and(|cmd| cmd[0].ends_with("/tsc"))
        );
    }

    #[test]
    fn missing_manifests_or_existing_output_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(detect_targets(dir.path()), Err(Stop::Usage(_))));

        let existing = dir.path().join("saboteur.toml");
        std::fs::write(&existing, "schema = 1\n").unwrap();
        assert!(matches!(
            ensure_can_write(&existing, false),
            Err(Stop::Usage(_))
        ));
        assert!(ensure_can_write(&existing, true).is_ok());
        assert!(matches!(
            write_atomic(&existing, "changed\n", false),
            Err(Stop::Usage(_))
        ));
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "schema = 1\n");

        let dangling = dir.path().join("dangling.toml");
        std::os::unix::fs::symlink(dir.path().join("does-not-exist"), &dangling).unwrap();
        assert!(matches!(
            ensure_can_write(&dangling, false),
            Err(Stop::Usage(_))
        ));
    }
}
