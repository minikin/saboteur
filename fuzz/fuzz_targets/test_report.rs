//! Only a clear report may count as a pass or a kill.
//!
//! An input that starts with `{` is read as a report. Anything else describes one to build.

#![no_main]

use arbitrary::{Arbitrary, Unstructured};
use libfuzzer_sys::fuzz_target;
use saboteur_fuzz::config::Evidence;
use saboteur_fuzz::evidence::{Outcome, read};
use serde_json::{Value, json};

#[derive(Arbitrary, Debug)]
struct Input {
    code: Option<i32>,
    report: Report,
}

#[derive(Arbitrary, Debug)]
enum Report {
    /// Suites by status, each with its cases by status.
    Built(Vec<(Status, Vec<Status>)>),
    /// The same, cut off as if the disk was full.
    Cut(Vec<(Status, Vec<Status>)>, u16),
    ExitCode {
        killed: Vec<i32>,
        no_tests: Vec<i32>,
    },
}

#[derive(Arbitrary, Debug, Clone, Copy)]
enum Status {
    Failed,
    Passed,
    Pending,
    Skipped,
    Unknown,
}

fn name(status: Status) -> &'static str {
    match status {
        Status::Failed => "failed",
        Status::Passed => "passed",
        Status::Pending => "pending",
        Status::Skipped => "skipped",
        Status::Unknown => "Failed",
    }
}

fn build(suites: &[(Status, Vec<Status>)]) -> Vec<u8> {
    let suites: Vec<Value> = suites
        .iter()
        .map(|(status, cases)| {
            let cases: Vec<Value> = cases
                .iter()
                .map(|case| json!({"fullName": "t", "status": name(*case)}))
                .collect();
            json!({"name": "s", "status": name(*status), "assertionResults": cases})
        })
        .collect();
    json!({"testResults": suites}).to_string().into_bytes()
}

/// Every `status` in the report at the places where Jest writes one.
fn statuses(report: &Value) -> Vec<&str> {
    let mut all = Vec::new();
    for suite in report["testResults"].as_array().into_iter().flatten() {
        all.extend(suite["status"].as_str());
        for case in suite["assertionResults"].as_array().into_iter().flatten() {
            all.extend(case["status"].as_str());
        }
    }
    all
}

fn check_jest(
    code: Option<i32>,
    bytes: &[u8],
) {
    let outcome = read(&Evidence::JestJson, code, bytes);
    let Ok(report) = serde_json::from_slice::<Value>(bytes) else {
        assert!(matches!(outcome, Outcome::Unclear(_)));
        return;
    };
    let statuses = statuses(&report);
    let (failed, passed) = (statuses.contains(&"failed"), statuses.contains(&"passed"));
    match outcome {
        Outcome::Passed => assert!(code == Some(0) && passed && !failed),
        Outcome::NoTests => assert!(code == Some(0) && !failed),
        Outcome::Failed(names) | Outcome::Crashed(names) => {
            assert!(code.is_some_and(|c| c != 0) && failed && !names.is_empty());
        },
        Outcome::Unclear(_) => {},
    }
}

fuzz_target!(|bytes: &[u8]| {
    if bytes.starts_with(b"{") {
        for code in [Some(0), Some(1), None] {
            check_jest(code, bytes);
        }
        return;
    }
    let Ok(input) = Input::arbitrary(&mut Unstructured::new(bytes)) else {
        return;
    };
    match input.report {
        Report::Built(suites) => check_jest(input.code, &build(&suites)),
        Report::Cut(suites, at) => {
            let bytes = build(&suites);
            let cut = &bytes[..usize::from(at) % bytes.len()];
            assert!(matches!(
                read(&Evidence::JestJson, input.code, cut),
                Outcome::Unclear(_)
            ));
        },
        Report::ExitCode { killed, no_tests } => {
            let expected = match input.code {
                None => None,
                Some(0) => Some(Outcome::Passed),
                Some(code) if killed.contains(&code) => Some(Outcome::Failed(Vec::new())),
                Some(code) if no_tests.contains(&code) => Some(Outcome::NoTests),
                Some(_) => None,
            };
            let outcome = read(&Evidence::ExitCode { killed, no_tests }, input.code, b"");
            match expected {
                Some(expected) => assert_eq!(outcome, expected),
                None => assert!(matches!(outcome, Outcome::Unclear(_))),
            }
        },
    }
});
