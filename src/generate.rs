//! Built-in generator subcommand (`saboteur generate`).

use std::io::{Read, Seek, SeekFrom, Write};
use std::process::{Command, ExitCode};

use serde::Deserialize;
use serde_json::Value;

use crate::Provider;
use crate::plan::Response;

const TAIL_LIMIT: usize = 2000;

#[derive(Deserialize)]
struct GeneratorRequest {
    schema: u32,
    prompt: String,
    response_schema: Value,
}

pub fn run(
    provider: Provider,
    model: Option<&str>,
) -> ExitCode {
    let mut input = Vec::new();
    if let Err(error) = std::io::stdin().lock().read_to_end(&mut input) {
        eprintln!("error: cannot read stdin: {error}");
        return ExitCode::from(2);
    }
    let request = match parse_request(&input) {
        Ok(request) => request,
        Err(why) => {
            eprintln!("error: {why}");
            return ExitCode::from(2);
        },
    };
    let output = match call_provider(provider, model, &request) {
        Ok(output) => output,
        Err(why) => {
            eprintln!("error: {why}");
            return ExitCode::from(4);
        },
    };
    if let Err(error) = write_stdout(&output) {
        eprintln!("error: cannot write generator response: {error}");
        return ExitCode::from(4);
    }
    ExitCode::SUCCESS
}

fn parse_request(bytes: &[u8]) -> Result<GeneratorRequest, String> {
    let request: GeneratorRequest = serde_json::from_slice(bytes)
        .map_err(|e| format!("invalid generator request JSON: {e}"))?;
    if request.schema != 1 {
        return Err(format!(
            "unsupported generator request schema {}",
            request.schema
        ));
    }
    Ok(request)
}

fn write_stdout(value: &Value) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, value)?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

fn call_provider(
    provider: Provider,
    model: Option<&str>,
    request: &GeneratorRequest,
) -> Result<Value, String> {
    match provider {
        Provider::Claude => run_claude(model, request),
        Provider::Codex => run_codex(model, request),
        Provider::Openai => run_openai(model, request),
    }
}

fn run_claude(
    model: Option<&str>,
    request: &GeneratorRequest,
) -> Result<Value, String> {
    let model = model.unwrap_or("sonnet");
    let schema_json = serde_json::to_string(&request.response_schema)
        .map_err(|e| format!("serialize response schema: {e}"))?;
    let mut cmd = Command::new("claude");
    cmd.args([
        "-p",
        "--model",
        model,
        "--safe-mode",
        "--tools",
        "",
        "--no-session-persistence",
        "--output-format",
        "json",
        "--json-schema",
        &schema_json,
    ]);
    if let Some(user) = fallback_user() {
        cmd.env("USER", user);
    }
    let stdout = run_subcommand(cmd, request.prompt.as_bytes(), "claude")?;
    let envelope: Value =
        serde_json::from_slice(&stdout).map_err(|e| format!("invalid claude JSON output: {e}"))?;
    extract_claude_output(&envelope)
}

fn fallback_user() -> Option<String> {
    if std::env::var_os("USER").is_some_and(|v| !v.to_string_lossy().trim().is_empty()) {
        return None;
    }
    let out = Command::new("id").arg("-un").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let user = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!user.is_empty()).then_some(user)
}

fn extract_claude_output(envelope: &Value) -> Result<Value, String> {
    if envelope.get("is_error").and_then(Value::as_bool) == Some(true) {
        let detail = envelope
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("claude returned is_error=true");
        return Err(format!("claude failed: {detail}"));
    }
    let output = envelope
        .get("structured_output")
        .filter(|value| !value.is_null())
        .ok_or_else(|| "claude response missing structured_output".to_owned())?;
    validate_response_value(output.clone())
}

fn run_codex(
    model: Option<&str>,
    request: &GeneratorRequest,
) -> Result<Value, String> {
    let schema_file = write_temp_json(&request.response_schema)?;
    let out_file =
        tempfile::NamedTempFile::new().map_err(|e| format!("create output temp file: {e}"))?;
    let mut cmd = Command::new("codex");
    cmd.args([
        "exec",
        "--skip-git-repo-check",
        "--ephemeral",
        "-s",
        "read-only",
        "--color",
        "never",
        "--output-schema",
    ])
    .arg(schema_file.path())
    .arg("-o")
    .arg(out_file.path());
    if let Some(model) = model {
        cmd.args(["-m", model]);
    }
    cmd.arg("-");
    let stdout = run_subcommand(cmd, request.prompt.as_bytes(), "codex")?;
    let file_text = std::fs::read_to_string(out_file.path())
        .map_err(|e| format!("read codex output file: {e}"))?;
    let text = if file_text.trim().is_empty() {
        String::from_utf8_lossy(&stdout).into_owned()
    } else {
        file_text
    };
    parse_response_text(&text)
}

fn run_openai(
    model: Option<&str>,
    request: &GeneratorRequest,
) -> Result<Value, String> {
    let api_key = read_openai_key()?;
    let base_url = openai_base_url()?;
    let model = model.unwrap_or("gpt-5.4");
    let payload = openai_payload(model, request);
    let payload_bytes =
        serde_json::to_vec(&payload).map_err(|e| format!("serialize OpenAI request: {e}"))?;
    let payload_file = write_payload_file(&payload_bytes)?;
    let curl_config = format!(
        "header = \"Authorization: Bearer {}\"\n",
        escape_curl_string(&api_key)
    );
    let url = format!("{base_url}/chat/completions");
    let mut cmd = Command::new("curl");
    cmd.args(["-q", "--fail-with-body", "-sS", "-K", "-", "--url"])
        .arg(&url)
        .args(["-H", "Content-Type: application/json", "--data-binary"])
        .arg(format!("@{}", payload_file.path().display()));
    let stdout = run_subcommand(cmd, curl_config.as_bytes(), "curl")?;
    extract_openai_output(&stdout)
}

fn read_openai_key() -> Result<String, String> {
    let key =
        std::env::var("OPENAI_API_KEY").map_err(|_| "OPENAI_API_KEY is not set".to_owned())?;
    if key.trim().is_empty() || key.contains(['\r', '\n']) {
        return Err("OPENAI_API_KEY is empty or contains invalid characters".to_owned());
    }
    Ok(key)
}

fn openai_base_url() -> Result<String, String> {
    let raw = std::env::var("OPENAI_BASE_URL").unwrap_or_default();
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok("https://api.openai.com/v1".to_owned());
    }
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("OPENAI_BASE_URL must start with http:// or https://".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn openai_payload(
    model: &str,
    request: &GeneratorRequest,
) -> Value {
    serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": request.prompt}],
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "mutants",
                "strict": true,
                "schema": request.response_schema,
            },
        },
    })
}

fn extract_openai_output(stdout: &[u8]) -> Result<Value, String> {
    let envelope: Value =
        serde_json::from_slice(stdout).map_err(|e| format!("invalid OpenAI response JSON: {e}"))?;
    let content = envelope
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .ok_or_else(|| "OpenAI response missing choices[0].message.content".to_owned())?;
    parse_response_text(content)
}

fn write_payload_file(payload: &[u8]) -> Result<tempfile::NamedTempFile, String> {
    let mut file =
        tempfile::NamedTempFile::new().map_err(|e| format!("create request payload file: {e}"))?;
    file.write_all(payload)
        .and_then(|()| file.flush())
        .map_err(|e| format!("write request payload file: {e}"))?;
    Ok(file)
}

fn escape_curl_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out
}

fn write_temp_json(value: &Value) -> Result<tempfile::NamedTempFile, String> {
    let mut file =
        tempfile::NamedTempFile::new().map_err(|e| format!("create schema temp file: {e}"))?;
    serde_json::to_writer(&mut file, value).map_err(|e| format!("write schema temp file: {e}"))?;
    file.flush()
        .map_err(|e| format!("write schema temp file: {e}"))?;
    Ok(file)
}

fn run_subcommand(
    mut cmd: Command,
    stdin_bytes: &[u8],
    name: &str,
) -> Result<Vec<u8>, String> {
    let mut stdin_file =
        tempfile::tempfile().map_err(|e| format!("create stdin temp file: {e}"))?;
    stdin_file
        .write_all(stdin_bytes)
        .and_then(|()| stdin_file.seek(SeekFrom::Start(0)))
        .map_err(|e| format!("write stdin temp file: {e}"))?;
    cmd.stdin(stdin_file);
    let out = cmd
        .output()
        .map_err(|e| format!("failed to start {name}: {e}"))?;
    if !out.status.success() {
        let code = out
            .status
            .code()
            .map_or_else(|| "signal".to_owned(), |c| c.to_string());
        let detail = output_tail(&out.stderr, &out.stdout);
        return if detail.is_empty() {
            Err(format!("{name} failed with exit {code}"))
        } else {
            Err(format!("{name} failed with exit {code}: {detail}"))
        };
    }
    Ok(out.stdout)
}

fn output_tail(
    stderr: &[u8],
    stdout: &[u8],
) -> String {
    let raw = if stderr.is_empty() { stdout } else { stderr };
    let text = String::from_utf8_lossy(raw);
    let trimmed = text.trim();
    let total = trimmed.chars().count();
    if total <= TAIL_LIMIT {
        trimmed.to_owned()
    } else {
        trimmed.chars().skip(total - TAIL_LIMIT).collect()
    }
}

fn parse_response_text(raw: &str) -> Result<Value, String> {
    let stripped = strip_code_fences(raw);
    let value: Value = serde_json::from_str(stripped)
        .map_err(|e| format!("invalid generator response JSON: {e}"))?;
    validate_response_value(value)
}

fn validate_response_value(value: Value) -> Result<Value, String> {
    let response: Response = serde_json::from_value(value.clone())
        .map_err(|e| format!("generator response does not match schema: {e}"))?;
    if response.schema != 1 {
        return Err(format!(
            "unsupported generator response schema {}",
            response.schema
        ));
    }
    Ok(value)
}

fn strip_code_fences(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(after_open) = trimmed.strip_prefix("```")
        && let Some(newline) = after_open.find('\n')
        && let Some(body) = after_open[newline + 1..].trim_end().strip_suffix("```")
    {
        return body.trim();
    }
    trimmed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_parsing_checks_schema_and_json() {
        let valid = br#"{"schema":1,"prompt":"hi","response_schema":{"type":"object"}}"#;
        let req = parse_request(valid).unwrap();
        assert_eq!(req.schema, 1);
        assert_eq!(req.prompt, "hi");

        assert!(parse_request(br#"{"schema":2,"prompt":"hi","response_schema":{}}"#).is_err());
        assert!(parse_request(b"not json").is_err());
    }

    #[test]
    fn code_fences_are_stripped_only_when_complete() {
        let json = r#"{"schema":1,"generator":"g","mutants":[]}"#;
        assert_eq!(strip_code_fences(json), json);
        assert_eq!(
            strip_code_fences(&format!("  ```json\n{json}\n```  ")),
            json
        );
        assert_eq!(strip_code_fences(&format!("```\r\n{json}\r\n```")), json);
        assert_eq!(
            strip_code_fences("```json\n{\"a\":1}"),
            "```json\n{\"a\":1}"
        );
    }

    #[test]
    fn claude_and_openai_envelopes_are_validated() {
        let ok = serde_json::json!({
            "is_error": false,
            "structured_output": {"schema": 1, "generator": "claude", "mutants": []}
        });
        assert!(extract_claude_output(&ok).is_ok());
        assert!(
            extract_claude_output(&serde_json::json!({"is_error": true, "result": "bad"})).is_err()
        );
        assert!(extract_claude_output(&serde_json::json!({"is_error": false})).is_err());
        assert!(
            extract_claude_output(&serde_json::json!({
                "is_error": true,
                "structured_output": {"schema": 1, "generator": "c", "mutants": []}
            }))
            .is_err()
        );
        assert!(
            validate_response_value(serde_json::json!({
                "schema": 0,
                "generator": "g",
                "mutants": []
            }))
            .is_err()
        );

        let openai_ok = serde_json::json!({
            "choices": [{"message": {"content": "```json\n{\"schema\":1,\"generator\":\"gpt\",\"mutants\":[]}\n```"}}]
        });
        assert!(extract_openai_output(&serde_json::to_vec(&openai_ok).unwrap()).is_ok());
        assert!(extract_openai_output(b"{}").is_err());
    }

    #[test]
    fn curl_config_escaping_and_payload_file_work() {
        assert_eq!(escape_curl_string(r#"a\b"c"#), r#"a\\b\"c"#);
        let file = write_payload_file(br#"{"model":"gpt"}"#).unwrap();
        let content = std::fs::read_to_string(file.path()).unwrap();
        assert_eq!(content, r#"{"model":"gpt"}"#);
    }

    #[test]
    fn output_tail_truncates_safely_on_utf8() {
        let long = format!("{}TAIL", "é".repeat(TAIL_LIMIT + 50));
        let tail = output_tail(long.as_bytes(), b"");
        assert_eq!(tail.chars().count(), TAIL_LIMIT);
        assert!(tail.ends_with("TAIL"), "{tail}");
        assert_eq!(output_tail(b"", b"stdout err"), "stdout err");
    }
}
