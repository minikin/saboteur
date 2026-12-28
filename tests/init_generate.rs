//! Whole-binary tests for `saboteur generate` and `saboteur init`.

#![allow(clippy::unwrap_used)]

use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_saboteur");

fn sample_request() -> Value {
    json!({
        "schema": 1,
        "prompt": "plant a bug in add()",
        "max_mutants": 2,
        "response_schema": {
            "type": "object",
            "properties": {
                "schema": {"type": "integer"},
                "generator": {"type": "string"},
                "mutants": {"type": "array"}
            }
        }
    })
}

fn sample_response_json() -> String {
    json!({
        "schema": 1,
        "generator": "test-model",
        "mutants": [{
            "file": "src/lib.rs",
            "search": "a + b",
            "replace": "a - b",
            "rationale": "wrong op"
        }]
    })
    .to_string()
}

fn write_executable(
    dir: &Path,
    name: &str,
    script: &str,
) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn find_host_tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| {
            fs::metadata(candidate)
                .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        })
}

/// Build an isolated PATH directory containing symlinks to only the requested host tools.
fn make_isolated_bin(
    dir: &Path,
    tools: &[&str],
) -> OsString {
    fs::create_dir_all(dir).unwrap();
    for tool in tools {
        if let Some(real) = find_host_tool(tool) {
            let link = dir.join(tool);
            if !link.exists() {
                std::os::unix::fs::symlink(real, link).unwrap();
            }
        }
    }
    dir.as_os_str().to_owned()
}

fn run_generate(
    args: &[&str],
    stdin_bytes: &[u8],
    path_env: &OsString,
    envs: &[(&str, &str)],
    unset_envs: &[&str],
) -> (i32, String, String) {
    let mut cmd = Command::new(BIN);
    cmd.arg("generate").args(args);
    cmd.env("PATH", path_env);
    for key in unset_envs {
        cmd.env_remove(key);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin_bytes).unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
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

#[test]
fn generate_rejects_invalid_stdin_with_exit_two() {
    let dir = tempfile::tempdir().unwrap();
    let path_env = make_isolated_bin(dir.path(), &[]);
    for bad in [
        b"not json".as_slice(),
        br#"{"schema":2,"prompt":"x","response_schema":{}}"#.as_slice(),
    ] {
        let (code, stdout, stderr) =
            run_generate(&["--provider", "claude"], bad, &path_env, &[], &[]);
        assert_eq!(code, 2, "stderr: {stderr}");
        assert_eq!(stdout, "");
        assert_ne!(stderr, "");
    }
}

#[test]
fn generate_claude_passes_flags_populates_user_and_extracts_structured_output() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let path_env = make_isolated_bin(&bin, &["sh", "cat", "id", "printf"]);
    let args_log = dir.path().join("args.txt");
    let user_log = dir.path().join("user.txt");
    let prompt_log = dir.path().join("prompt.txt");
    let response = sample_response_json();
    write_executable(
        &bin,
        "claude",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$@" > "{args}"
printf '%s' "$USER" > "{user}"
cat > "{prompt}"
printf '%s' '{{"is_error":false,"structured_output":{resp}}}'
"#,
            args = args_log.display(),
            user = user_log.display(),
            prompt = prompt_log.display(),
            resp = response,
        ),
    );

    let req = serde_json::to_vec(&sample_request()).unwrap();
    // Empty SABOTEUR_MODEL falls back to "sonnet", and missing USER falls back to `id -un`.
    let (code, stdout, stderr) = run_generate(
        &["--provider", "claude"],
        &req,
        &path_env,
        &[("SABOTEUR_MODEL", "  ")],
        &["USER"],
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let parsed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["schema"], 1);
    assert_eq!(parsed["mutants"][0]["replace"], "a - b");

    let args = fs::read_to_string(&args_log).unwrap();
    assert!(args.contains("--model\nsonnet\n"));
    assert!(args.contains("--safe-mode\n"));
    assert!(args.contains("--json-schema\n"));
    assert_ne!(fs::read_to_string(&user_log).unwrap().trim(), "");
    assert_eq!(
        fs::read_to_string(&prompt_log).unwrap(),
        "plant a bug in add()"
    );

    // Explicit --model overrides default, and is_error=true returns exit 4.
    write_executable(
        &bin,
        "claude",
        "#!/bin/sh\nprintf '{\"is_error\":true,\"result\":\"rate limit\"}'\n",
    );
    let (code, _, stderr) = run_generate(
        &["--provider", "claude", "--model", "opus"],
        &req,
        &path_env,
        &[],
        &[],
    );
    assert_eq!(code, 4);
    assert!(stderr.contains("rate limit"), "{stderr}");

    // Missing structured_output or non-zero exit returns exit 4.
    write_executable(&bin, "claude", "#!/bin/sh\nprintf '{\"is_error\":false}'\n");
    assert_eq!(
        run_generate(&["--provider", "claude"], &req, &path_env, &[], &[]).0,
        4
    );
    write_executable(&bin, "claude", "#!/bin/sh\necho boom >&2\nexit 1\n");
    assert_eq!(
        run_generate(&["--provider", "claude"], &req, &path_env, &[], &[]).0,
        4
    );
}

#[test]
fn generate_codex_writes_schema_reads_output_file_and_strips_fences() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let path_env = make_isolated_bin(&bin, &["sh", "cat", "printf"]);
    let args_log = dir.path().join("args.txt");
    let resp = sample_response_json();
    write_executable(
        &bin,
        "codex",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$@" > "{args}"
out=""
schema=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "-o" ]; then out="$arg"; fi
  if [ "$prev" = "--output-schema" ]; then schema="$arg"; fi
  prev="$arg"
done
[ -s "$schema" ] || exit 2
cat >/dev/null
printf '```json\n%s\n```\n' '{resp}' > "$out"
"#,
            args = args_log.display(),
            resp = resp,
        ),
    );
    let req = serde_json::to_vec(&sample_request()).unwrap();
    let (code, stdout, stderr) = run_generate(
        &["--provider", "codex", "--model", "gpt-5.4"],
        &req,
        &path_env,
        &[],
        &[],
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let parsed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["mutants"][0]["search"], "a + b");
    let args = fs::read_to_string(&args_log).unwrap();
    assert!(args.contains("exec\n"));
    assert!(args.contains("--output-schema\n"));
    assert!(args.contains("-m\ngpt-5.4\n"));

    // Falls back to stdout when -o file is whitespace-only, and fails cleanly on non-zero exit.
    write_executable(
        &bin,
        "codex",
        &format!(
            "#!/bin/sh\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do if [ \"$prev\" = \"-o\" ]; then out=\"$arg\"; fi; prev=\"$arg\"; done\n\
             cat >/dev/null\nprintf '   \\n' > \"$out\"\nprintf '%s' '{resp}'\n"
        ),
    );
    let (code, stdout, stderr) = run_generate(&["--provider", "codex"], &req, &path_env, &[], &[]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert_eq!(serde_json::from_str::<Value>(&stdout).unwrap()["schema"], 1);

    write_executable(&bin, "codex", "#!/bin/sh\necho codex err >&2\nexit 1\n");
    let (code, _, stderr) = run_generate(&["--provider", "codex"], &req, &path_env, &[], &[]);
    assert_eq!(code, 4);
    assert!(stderr.contains("codex err"), "{stderr}");
}

fn read_http_request(stream: &mut std::net::TcpStream) -> (String, Value) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut header_end = None;
    let mut content_len = 0usize;
    loop {
        let n = stream.read(&mut tmp).unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let headers = String::from_utf8_lossy(&buf[..pos]);
            for line in headers.lines() {
                if let Some(rest) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_len = rest.trim().parse().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && buf.len() >= end + content_len
        {
            break;
        }
    }
    let end = header_end.unwrap();
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let body: Value = serde_json::from_slice(&buf[end..end + content_len]).unwrap();
    (head, body)
}

#[test]
fn generate_openai_calls_http_endpoint_via_curl_with_auth_file() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let resp_content = format!("```json\n{}\n```", sample_response_json());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (head, body) = read_http_request(&mut stream);
        let reply_body = json!({
            "choices": [{"message": {"content": resp_content}}]
        })
        .to_string();
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            reply_body.len(),
            reply_body
        );
        stream.write_all(reply.as_bytes()).unwrap();
        (head, body)
    });

    let dir = tempfile::tempdir().unwrap();
    let path_env = make_isolated_bin(dir.path(), &["curl"]);
    let req = serde_json::to_vec(&sample_request()).unwrap();
    let base_url = format!("http://{addr}/v1/");
    let secret = "sk-secret-token-never-print";
    let (code, stdout, stderr) = run_generate(
        &["--provider", "openai"],
        &req,
        &path_env,
        &[("OPENAI_API_KEY", secret), ("OPENAI_BASE_URL", &base_url)],
        &[],
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let parsed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["mutants"][0]["file"], "src/lib.rs");

    let (headers, body) = server.join().unwrap();
    assert!(headers.starts_with("POST /v1/chat/completions "));
    assert!(
        headers
            .to_ascii_lowercase()
            .contains(&format!("authorization: bearer {secret}"))
    );
    assert_eq!(body["model"], "gpt-5.4");
    assert_eq!(body["messages"][0]["content"], "plant a bug in add()");

    // Missing or empty OPENAI_API_KEY exits 4 without printing secret.
    let (code, _, stderr) = run_generate(
        &["--provider", "openai"],
        &req,
        &path_env,
        &[],
        &["OPENAI_API_KEY"],
    );
    assert_eq!(code, 4, "{stderr}");
    let (code, _, stderr) = run_generate(
        &["--provider", "openai"],
        &req,
        &path_env,
        &[("OPENAI_API_KEY", "  ")],
        &[],
    );
    assert_eq!(code, 4, "{stderr}");

    // HTTP 500 error exits 4 and never leaks API key.
    let err_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let err_addr = err_listener.local_addr().unwrap();
    let err_server = thread::spawn(move || {
        let (mut stream, _) = err_listener.accept().unwrap();
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        let _ = stream
            .write_all(b"HTTP/1.1 500 Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfail");
    });
    let (code, _, stderr) = run_generate(
        &["--provider", "openai"],
        &req,
        &path_env,
        &[
            ("OPENAI_API_KEY", secret),
            ("OPENAI_BASE_URL", &format!("http://{err_addr}/v1")),
        ],
        &[],
    );
    err_server.join().unwrap();
    assert_eq!(code, 4);
    assert!(!stderr.contains(secret), "API key leaked in stderr");
}

#[test]
fn saboteur_check_runs_with_built_in_generate_command() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    let bin = dir.path().join("bin");
    let mut path_env = make_isolated_bin(&bin, &["sh", "cat", "printf", "git"]);
    let saboteur_dir = Path::new(BIN).parent().unwrap();
    let mut paths: Vec<PathBuf> = std::env::split_paths(&path_env).collect();
    paths.insert(0, saboteur_dir.to_owned());
    path_env = std::env::join_paths(paths).unwrap();

    let answer = json!({
        "schema": 1,
        "generator": "mock-codex",
        "mutants": [
            {"file": "src/limit.sh", "search": "-lt 3", "replace": "-le 3", "rationale": "off by one"},
            {"file": "src/limit.sh", "search": "-lt 3", "replace": "-lt 2", "rationale": "too strict"}
        ]
    })
    .to_string();
    write_executable(
        &bin,
        "codex",
        &format!(
            "#!/bin/sh\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do if [ \"$prev\" = \"-o\" ]; then out=\"$arg\"; fi; prev=\"$arg\"; done\ncat >/dev/null\nprintf '%s' '{answer}' > \"$out\"\n"
        ),
    );

    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("src/limit.sh"), "allow() {\n  return 0\n}\n").unwrap();
    fs::write(repo.join("test.sh"), ". ./src/limit.sh\n").unwrap();
    fs::write(
        repo.join("saboteur.toml"),
        r#"schema = 1
ignore = ["test.sh", "saboteur.toml"]
[generator]
command = ["/usr/bin/env", "saboteur", "generate", "--provider", "codex"]
pass_env = ["PATH"]
[[target]]
name = "shell"
include = ["src/*.sh"]
check = ["sh", "-n", "{file}"]
check_rejects = "(?i)syntax error"
test = [["sh", "test.sh"]]
evidence = { format = "exit-code", killed = [1] }
"#,
    )
    .unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "base"]);

    fs::write(
        repo.join("src/limit.sh"),
        "allow() {\n  [ \"$1\" -lt 3 ]\n}\n",
    )
    .unwrap();
    fs::write(
        repo.join("test.sh"),
        ". ./src/limit.sh\nallow 2 || exit 1\nallow 3 && exit 1\nexit 0\n",
    )
    .unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "head"]);

    let out = Command::new(BIN)
        .args(["check", "--base", "main~1", "--head", "main", "--repo"])
        .arg(&repo)
        .arg("--plan")
        .arg(dir.path().join("plan.json"))
        .arg("--out")
        .arg(dir.path().join("report.json"))
        .arg("--cache-dir")
        .arg(dir.path().join("cache"))
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value =
        serde_json::from_slice(&fs::read(dir.path().join("report.json")).unwrap()).unwrap();
    assert_eq!(report["verdict"], "PASS");
    assert_eq!(report["counts"]["killed"], 2);
}

#[test]
fn init_detects_manifests_and_provider_priority() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let path_env = make_isolated_bin(&bin, &["sh", "git"]);
    write_executable(&bin, "claude", "#!/bin/sh\nexit 0\n");
    write_executable(&bin, "codex", "#!/bin/sh\nexit 0\n");
    write_executable(&bin, "cargo-nextest", "#!/bin/sh\nexit 0\n");

    // 1. Rust with cargo-nextest + auto-detected claude (beats codex and OPENAI_API_KEY).
    let rust_repo = dir.path().join("rust-nextest");
    fs::create_dir_all(&rust_repo).unwrap();
    fs::write(rust_repo.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    let out = Command::new(BIN)
        .args(["init", "--no-baseline", "--repo"])
        .arg(&rust_repo)
        .env("PATH", &path_env)
        .env("OPENAI_API_KEY", "sk-test")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let rust_toml: toml::Value =
        toml::from_str(&fs::read_to_string(rust_repo.join("saboteur.toml")).unwrap()).unwrap();
    assert_eq!(
        rust_toml["generator"]["command"],
        toml::Value::Array(vec![
            "/usr/bin/env".into(),
            "saboteur".into(),
            "generate".into(),
            "--provider".into(),
            "claude".into(),
        ])
    );
    assert!(rust_toml["target"][0].get("narrow_test").is_some());
    assert_eq!(
        rust_toml["target"][0]["evidence"]["killed"],
        toml::Value::Array(vec![toml::Value::Integer(100)])
    );

    // 2. Rust without cargo-nextest + codex auto-detected when claude absent.
    fs::remove_file(bin.join("claude")).unwrap();
    fs::remove_file(bin.join("cargo-nextest")).unwrap();
    let rust_plain = dir.path().join("rust-plain");
    fs::create_dir_all(&rust_plain).unwrap();
    fs::write(rust_plain.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    let out = Command::new(BIN)
        .args(["init", "--no-baseline", "--model", "  ", "--repo"])
        .arg(&rust_plain)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let plain_toml: toml::Value =
        toml::from_str(&fs::read_to_string(rust_plain.join("saboteur.toml")).unwrap()).unwrap();
    assert_eq!(plain_toml["generator"]["command"][4], "codex".into());
    assert_eq!(
        plain_toml["generator"]["command"].as_array().unwrap().len(),
        5
    );
    assert!(plain_toml["target"][0].get("narrow_test").is_none());
    assert_eq!(
        plain_toml["target"][0]["evidence"]["killed"],
        toml::Value::Array(vec![toml::Value::Integer(101)])
    );

    // 3. OpenAI detected from OPENAI_API_KEY when no CLI installed, plus --model passed.
    fs::remove_file(bin.join("codex")).unwrap();
    let py_repo = dir.path().join("py-src");
    fs::create_dir_all(py_repo.join("src")).unwrap();
    fs::write(py_repo.join("pyproject.toml"), "[project]\nname=\"p\"\n").unwrap();
    let out = Command::new(BIN)
        .args(["init", "--no-baseline", "--model", "gpt-5.4", "--repo"])
        .arg(&py_repo)
        .env("PATH", &path_env)
        .env("OPENAI_API_KEY", "sk-test")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let py_toml: toml::Value =
        toml::from_str(&fs::read_to_string(py_repo.join("saboteur.toml")).unwrap()).unwrap();
    assert_eq!(py_toml["generator"]["command"][4], "openai".into());
    assert_eq!(py_toml["generator"]["command"][6], "gpt-5.4".into());
    assert_eq!(py_toml["target"][0]["env"]["PYTHONPATH"], "src".into());
    assert_eq!(py_toml["target"][0]["include"][0], "src/**/*.py".into());

    // 4. A directory named `claude` on PATH and whitespace-only OPENAI_API_KEY are ignored.
    fs::create_dir(bin.join("claude")).unwrap();
    let out = Command::new(BIN)
        .args(["init", "--no-baseline", "--repo"])
        .arg(&py_repo)
        .arg("--force")
        .env("PATH", &path_env)
        .env("OPENAI_API_KEY", "   ")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn init_detects_node_variants_go_and_multi_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let path_env = make_isolated_bin(&bin, &["sh"]);
    write_executable(&bin, "claude", "#!/bin/sh\nexit 0\n");

    // Node vitest + ts + esbuild + package-lock.json + src/.
    let web = dir.path().join("web");
    fs::create_dir_all(web.join("src")).unwrap();
    fs::write(
        web.join("package.json"),
        r#"{"devDependencies":{"vitest":"1","typescript":"5","esbuild":"0.20"}}"#,
    )
    .unwrap();
    fs::write(web.join("package-lock.json"), "{}").unwrap();
    let out = Command::new(BIN)
        .args(["init", "--no-baseline", "--repo"])
        .arg(&web)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let web_toml: toml::Value =
        toml::from_str(&fs::read_to_string(web.join("saboteur.toml")).unwrap()).unwrap();
    assert_eq!(
        web_toml["target"][0]["evidence"]["format"],
        "jest-json".into()
    );
    assert_eq!(web_toml["target"][0]["setup"][0]["run"][1], "ci".into());
    assert!(web_toml["target"][0].get("check").is_some());
    assert!(web_toml["target"][0].get("normalize").is_some());

    // Node jest + pnpm-lock.yaml + no src/.
    let jest_repo = dir.path().join("jest");
    fs::create_dir_all(&jest_repo).unwrap();
    fs::write(
        jest_repo.join("package.json"),
        r#"{"devDependencies":{"jest":"29"}}"#,
    )
    .unwrap();
    fs::write(jest_repo.join("pnpm-lock.yaml"), "").unwrap();
    let out = Command::new(BIN)
        .args(["init", "--no-baseline", "--repo"])
        .arg(&jest_repo)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let jest_toml: toml::Value =
        toml::from_str(&fs::read_to_string(jest_repo.join("saboteur.toml")).unwrap()).unwrap();
    assert_eq!(
        jest_toml["target"][0]["test"][0][0],
        "./node_modules/.bin/jest".into()
    );
    assert_eq!(jest_toml["target"][0]["setup"][0]["run"][0], "pnpm".into());

    // Multi-manifest repo (pyproject without src + go.mod + plain npm package.json + yarn.lock).
    let multi = dir.path().join("multi");
    fs::create_dir_all(&multi).unwrap();
    fs::write(multi.join("package.json"), r#"{"name":"m"}"#).unwrap();
    fs::write(multi.join("yarn.lock"), "").unwrap();
    fs::write(multi.join("pyproject.toml"), "[project]\nname=\"m\"\n").unwrap();
    fs::write(multi.join("go.mod"), "module example.com/m\n").unwrap();
    let out = Command::new(BIN)
        .args(["init", "--no-baseline", "--repo"])
        .arg(&multi)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let multi_toml: toml::Value =
        toml::from_str(&fs::read_to_string(multi.join("saboteur.toml")).unwrap()).unwrap();
    let names: Vec<_> = multi_toml["target"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["web", "python", "go"]);
    assert_eq!(
        multi_toml["target"][0]["test"][0],
        toml::Value::Array(vec!["npm".into(), "test".into()])
    );
    assert_eq!(multi_toml["target"][1]["env"]["PYTHONPATH"], ".".into());
}

#[test]
fn init_enforces_errors_force_and_git_baseline_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let path_env = make_isolated_bin(&bin, &["sh", "git", "python3"]);

    // Missing provider -> exit 2.
    let empty_repo = dir.path().join("empty");
    fs::create_dir_all(&empty_repo).unwrap();
    fs::write(empty_repo.join("go.mod"), "module example.com/g\n").unwrap();
    let out = Command::new(BIN)
        .args(["init", "--no-baseline", "--repo"])
        .arg(&empty_repo)
        .env("PATH", &path_env)
        .env_remove("OPENAI_API_KEY")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));

    // Missing manifest -> exit 2.
    let no_manifest = dir.path().join("no-manifest");
    fs::create_dir_all(&no_manifest).unwrap();
    let out = Command::new(BIN)
        .args(["init", "--no-baseline", "--provider", "claude", "--repo"])
        .arg(&no_manifest)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));

    // Non-git directory without --no-baseline keeps saboteur.toml and exits 2.
    let out = Command::new(BIN)
        .args(["init", "--provider", "openai", "--repo"])
        .arg(&empty_repo)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(empty_repo.join("saboteur.toml").is_file());

    // Overwrite guard requires --force.
    let out = Command::new(BIN)
        .args(["init", "--no-baseline", "--provider", "openai", "--repo"])
        .arg(&empty_repo)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));

    let out = Command::new(BIN)
        .args([
            "init",
            "--no-baseline",
            "--force",
            "--provider",
            "openai",
            "--repo",
        ])
        .arg(&empty_repo)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));

    // 0-commit and 1-commit git repos skip baseline cleanly with exit 0.
    let py = dir.path().join("py-git");
    fs::create_dir_all(py.join("src")).unwrap();
    git(&py, &["init", "-q", "-b", "main"]);
    fs::write(py.join("pyproject.toml"), "[project]\nname=\"p\"\n").unwrap();
    let out = Command::new(BIN)
        .args(["init", "--provider", "claude", "--repo"])
        .arg(&py)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no commits yet"));

    fs::write(py.join("src/mod.py"), "def f():\n    return 1\n").unwrap();
    git(&py, &["add", "-A"]);
    git(&py, &["commit", "-qm", "first"]);
    let out = Command::new(BIN)
        .args(["init", "--force", "--provider", "claude", "--repo"])
        .arg(&py)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stderr).contains("one commit"));
}

#[test]
fn init_runs_baseline_automatically_on_git_repo_and_is_repeatable() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    // Use package.json with npm test backed by a tiny sh script on PATH.
    let path_env = make_isolated_bin(&bin, &["sh", "git"]);
    write_executable(
        &bin,
        "npm",
        "#!/bin/sh\nif [ \"$1\" = \"test\" ]; then exit 0; fi\nexit 1\n",
    );
    write_executable(
        &bin,
        "node",
        "#!/bin/sh\nif [ \"$1\" = \"--check\" ]; then exit 0; fi\nexit 1\n",
    );

    let repo = dir.path().join("app");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("package.json"), r#"{"name":"app"}"#).unwrap();
    fs::write(repo.join("index.js"), "exports.x = 1;\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "initial"]);

    fs::write(repo.join("index.js"), "exports.x = 2;\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "second"]);

    let cache = dir.path().join("cache");
    for force in [false, true] {
        let mut cmd = Command::new(BIN);
        cmd.args(["init", "--provider", "openai", "--repo"])
            .arg(&repo)
            .arg("--cache-dir")
            .arg(&cache)
            .env("PATH", &path_env);
        if force {
            cmd.arg("--force");
        }
        let out = cmd.output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report_path = cache.join("baseline-report.json");
        let report: Value = serde_json::from_slice(&fs::read(report_path).unwrap()).unwrap();
        assert_eq!(report["verdict"], "READY");
    }

    // Feature branch uses fork point automatically, and explicit --out / --baseline-out / --base work.
    git(&repo, &["checkout", "-qb", "feat"]);
    fs::write(repo.join("index.js"), "exports.x = 3;\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "third"]);
    let custom_cfg = dir.path().join("custom.toml");
    let custom_report = dir.path().join("custom-baseline.json");
    let out = Command::new(BIN)
        .args(["init", "--provider", "openai", "--repo"])
        .arg(&repo)
        .arg("--out")
        .arg(&custom_cfg)
        .arg("--baseline-out")
        .arg(&custom_report)
        .arg("--cache-dir")
        .arg(&cache)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(custom_cfg.is_file());
    let report: Value = serde_json::from_slice(&fs::read(&custom_report).unwrap()).unwrap();
    assert_eq!(report["verdict"], "READY");

    // Explicit --base works too.
    let out = Command::new(BIN)
        .args([
            "init",
            "--force",
            "--provider",
            "openai",
            "--base",
            "main~1",
            "--repo",
        ])
        .arg(&repo)
        .arg("--out")
        .arg(&custom_cfg)
        .arg("--baseline-out")
        .arg(&custom_report)
        .arg("--cache-dir")
        .arg(&cache)
        .env("PATH", &path_env)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
}
