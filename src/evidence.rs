//! What a finished test command proves. Anything unclear is an error, never a kill.

use serde::Deserialize;

use crate::config::Evidence;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Tests ran and failed. The names are empty when the format cannot give them.
    Failed(Vec<String>),
    /// A test file broke before any test in it could fail.
    Crashed(Vec<String>),
    Passed,
    NoTests,
    Unclear(&'static str),
}

pub fn read(
    format: &Evidence,
    code: Option<i32>,
    report: &[u8],
) -> Outcome {
    let Some(code) = code else {
        return Outcome::Unclear("the test command was killed by a signal");
    };
    match format {
        Evidence::ExitCode { killed, no_tests } => match code {
            0 => Outcome::Passed,
            code if killed.contains(&code) => Outcome::Failed(Vec::new()),
            code if no_tests.contains(&code) => Outcome::NoTests,
            _ => Outcome::Unclear("the exit code is not listed in the config"),
        },
        Evidence::JestJson => read_jest(code, report),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JestReport {
    test_results: Vec<Suite>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Suite {
    name: String,
    status: String,
    assertion_results: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    full_name: String,
    status: String,
}

fn read_jest(
    code: i32,
    report: &[u8],
) -> Outcome {
    let Ok(report) = serde_json::from_slice::<JestReport>(report) else {
        return Outcome::Unclear("the test report is missing or not valid");
    };
    let mut failed = Vec::new();
    let mut crashed = Vec::new();
    let mut passed = false;
    for suite in &report.test_results {
        let before = failed.len();
        for case in &suite.assertion_results {
            match case.status.as_str() {
                "failed" => failed.push(format!("{}::{}", suite.name, case.full_name)),
                "passed" => passed = true,
                _ => {},
            }
        }
        if suite.status == "failed" && failed.len() == before {
            crashed.push(suite.name.clone());
        }
    }
    match (code, failed.is_empty() && crashed.is_empty()) {
        (0, true) if passed => Outcome::Passed,
        (0, true) => Outcome::NoTests,
        (0, false) => Outcome::Unclear("the report names failed tests, but the command exited 0"),
        (_, false) if failed.is_empty() => Outcome::Crashed(crashed),
        (_, false) => Outcome::Failed(failed),
        (_, true) => Outcome::Unclear("the test command failed without naming a failed test"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jest(
        code: i32,
        suite: &str,
        cases: &[&str],
    ) -> Outcome {
        let cases: Vec<_> = cases
            .iter()
            .map(|s| serde_json::json!({"fullName": "t", "status": s}))
            .collect();
        let report = serde_json::json!({"testResults": [{"name": "f", "status": suite, "assertionResults": cases}]});
        read(
            &Evidence::JestJson,
            Some(code),
            report.to_string().as_bytes(),
        )
    }

    #[test]
    fn a_jest_kill_needs_a_named_failure_and_a_failing_exit_code() {
        assert_eq!(
            jest(1, "failed", &["failed", "passed"]),
            Outcome::Failed(vec!["f::t".into()])
        );
        assert_eq!(jest(1, "failed", &[]), Outcome::Crashed(vec!["f".into()]));
        assert_eq!(jest(0, "passed", &["passed"]), Outcome::Passed);
        assert_eq!(jest(0, "passed", &["skipped"]), Outcome::NoTests);
        let two = br#"{"testResults": [
            {"name": "f", "status": "failed", "assertionResults": [{"fullName": "t", "status": "failed"}]},
            {"name": "crashed", "status": "failed", "assertionResults": []}]}"#;
        assert_eq!(
            read(&Evidence::JestJson, Some(1), two),
            Outcome::Failed(vec!["f::t".into()])
        );
        assert!(matches!(
            jest(1, "passed", &["passed"]),
            Outcome::Unclear(_)
        ));
        assert!(matches!(
            jest(0, "failed", &["failed"]),
            Outcome::Unclear(_)
        ));
        assert!(matches!(
            read(&Evidence::JestJson, Some(1), b"{}"),
            Outcome::Unclear(_)
        ));
    }

    #[test]
    fn unlisted_exit_codes_and_signals_are_unclear() {
        let format = Evidence::ExitCode {
            killed: vec![100],
            no_tests: vec![4],
        };
        assert_eq!(read(&format, Some(100), b""), Outcome::Failed(vec![]));
        assert_eq!(read(&format, Some(4), b""), Outcome::NoTests);
        assert_eq!(read(&format, Some(0), b""), Outcome::Passed);
        assert!(matches!(read(&format, Some(101), b""), Outcome::Unclear(_)));
        assert!(matches!(read(&format, None, b""), Outcome::Unclear(_)));
    }
}
