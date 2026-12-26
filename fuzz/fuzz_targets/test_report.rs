//! Only a clear report may count as a pass or a kill.
//!
//! An input that starts with `{` or `<` is read as a report. Anything else describes one to build.

#![no_main]

use arbitrary::{Arbitrary, Unstructured};
use libfuzzer_sys::fuzz_target;
use saboteur_fuzz::config::Evidence;
use saboteur_fuzz::evidence::{Outcome, read};
use saboteur_fuzz::{junit, rust_lang};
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
    /// Structured `JUnit` XML with nested suites, skipped cases and `system-out`.
    Xml { wrap: bool, suites: Vec<XmlSuite> },
    /// The same XML, cut off at an arbitrary byte.
    CutXml {
        wrap: bool,
        suites: Vec<XmlSuite>,
        at: u16,
    },
    /// Console output from `cargo test`.
    CargoTest(Vec<(bool, Vec<RustCase>)>),
    /// Console output from `cargo nextest`.
    Nextest(Vec<RustCase>),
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

#[derive(Arbitrary, Debug)]
struct XmlSuite {
    suite_name: Option<bool>,
    before: Vec<(bool, XmlCase)>,
    nested: Vec<(Option<bool>, Vec<(bool, XmlCase)>)>,
    after: Vec<(bool, XmlCase)>,
}

#[derive(Arbitrary, Debug, Clone, Copy)]
enum XmlCase {
    Passed,
    PassedBody,
    Skipped,
    SystemOut,
    Failure,
    DoubleFailure,
    Error,
}

#[derive(Arbitrary, Debug, Clone, Copy)]
enum RustCase {
    Passed,
    Skipped,
    Failed,
    Timeout,
    Aborted,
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

fn has_bytes(
    haystack: &[u8],
    needle: &[u8],
) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn is_clean_name(found: &str) -> bool {
    !found.is_empty()
        && !found.contains("pass_")
        && !found.contains("skip_")
        && !found.contains("out_")
        && !found.contains("fake_")
        && !found.contains("flaky_pass")
}

fn suite_attr(choice: Option<bool>) -> &'static str {
    match choice {
        None => "",
        Some(false) => " name=\"linux\"",
        Some(true) => " name=\"shop\"",
    }
}

fn push_xml_cases(
    cases: &[(bool, XmlCase)],
    next_id: &mut usize,
    xml: &mut String,
    expected: &mut Vec<String>,
) {
    for (with_class, kind) in cases {
        let id = *next_id;
        *next_id += 1;
        let class = if *with_class {
            " classname=\"shop.Cart\""
        } else {
            ""
        };
        match kind {
            XmlCase::Passed => xml.push_str(&format!("<testcase{class} name=\"pass_{id}\"/>")),
            XmlCase::PassedBody => {
                xml.push_str(&format!("<testcase{class} name=\"pass_{id}\"></testcase>"));
            },
            XmlCase::Skipped => {
                xml.push_str(&format!(
                    "<testcase{class} name=\"skip_{id}\"><skipped message=\"s\"/></testcase>"
                ));
            },
            XmlCase::SystemOut => {
                xml.push_str(&format!(
                    "<testcase{class} name=\"out_{id}\"><system-out><![CDATA[<testcase \
                     name=\"fake_fail\"><failure/></testcase>]]></system-out></testcase>"
                ));
            },
            XmlCase::Failure => {
                xml.push_str(&format!(
                    "<testcase{class} name=\"fail_{id}\"><failure message=\"x\">no</failure></testcase>"
                ));
                expected.push(format!("fail_{id}"));
            },
            XmlCase::DoubleFailure => {
                xml.push_str(&format!(
                    "<testcase{class} name=\"fail_{id}\"><failure/><error/></testcase>"
                ));
                expected.push(format!("fail_{id}"));
            },
            XmlCase::Error => {
                xml.push_str(&format!(
                    "<testcase{class} name=\"err_{id}\"><error message=\"y\"/></testcase>"
                ));
                expected.push(format!("err_{id}"));
            },
        }
    }
}

fn build_xml(
    wrap: bool,
    suites: &[XmlSuite],
) -> (Vec<u8>, Vec<String>) {
    let wrapped = wrap || suites.len() != 1;
    let mut xml = String::from("<?xml version=\"1.0\"?>");
    if wrapped {
        xml.push_str("<testsuites>");
    }
    let mut next_id = 0;
    let mut expected = Vec::new();
    for suite in suites {
        xml.push_str(&format!("<testsuite{}>", suite_attr(suite.suite_name)));
        push_xml_cases(&suite.before, &mut next_id, &mut xml, &mut expected);
        for (nested_name, nested_cases) in &suite.nested {
            xml.push_str(&format!("<testsuite{}>", suite_attr(*nested_name)));
            push_xml_cases(nested_cases, &mut next_id, &mut xml, &mut expected);
            xml.push_str("</testsuite>");
        }
        push_xml_cases(&suite.after, &mut next_id, &mut xml, &mut expected);
        xml.push_str("<system-out>ok</system-out><error message=\"suite\"/></testsuite>");
    }
    if wrapped {
        xml.push_str("</testsuites>");
    }
    (xml.into_bytes(), expected)
}

fn check_xml(
    wrap: bool,
    suites: &[XmlSuite],
) {
    let (bytes, expected) = build_xml(wrap, suites);
    let found = junit::failed_tests(&bytes);
    assert!(found.iter().all(|n| is_clean_name(n)), "{found:?}");
    assert_eq!(found.len(), expected.len(), "{found:?} vs {expected:?}");
    for (got, want) in found.iter().zip(&expected) {
        assert!(
            got == want || got.ends_with(&format!("::{want}")),
            "{got} did not end with {want}"
        );
    }
}

fn check_cargo_test(programs: &[(bool, Vec<RustCase>)]) {
    let mut output = String::new();
    let mut expected = Vec::new();
    for (i, (doctest, cases)) in programs.iter().enumerate() {
        if *doctest {
            output.push_str(&format!("   Doc-tests crate_{i}\n"));
        } else {
            output.push_str(&format!(
                "     Running unittests src/lib.rs (target/debug/deps/crate_{i}-ccd5514ba7ba7e0a)\n"
            ));
        }
        let noun = if cases.len() == 1 { "test" } else { "tests" };
        output.push_str(&format!("running {} {noun}\n", cases.len()));
        for (j, case) in cases.iter().enumerate() {
            match case {
                RustCase::Passed => output.push_str(&format!("test m::pass_{i}_{j} ... ok\n")),
                RustCase::Skipped => {
                    output.push_str(&format!("test m::skip_{i}_{j} ... ignored\n"));
                },
                RustCase::Failed | RustCase::Timeout | RustCase::Aborted => {
                    let case_name = format!("m::fail_{i}_{j}");
                    output.push_str(&format!("test {case_name} ... FAILED\n"));
                    expected.push((format!("crate_{i}"), case_name));
                },
            }
        }
        output.push_str("note: test m::fake_fail ... FAILED\n");
    }
    let found = rust_lang::failed_tests(&output);
    assert!(found.iter().all(|n| is_clean_name(n)), "{found:?}");
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for (got, (krate, want)) in found.iter().zip(&expected) {
        assert!(got.starts_with(krate) && got.ends_with(want), "{got}");
    }
}

fn check_nextest(cases: &[RustCase]) {
    let mut output = String::from(
        "   TRY 1 FAIL [   0.005s] (1/9) pkg::bin t::flaky_pass\n        \
         PASS [   0.002s] (2/9) pkg::bin t::pass_pre\n        \
         SKIP [   0.000s] (3/9) pkg::bin t::skip_pre\n",
    );
    output.push_str(&format!(
        "     Summary [   0.006s] {} tests run\n",
        cases.len()
    ));
    output.push_str("  FLAKY 2/3 [   0.005s] (1/9) pkg::bin t::flaky_pass\n");
    let mut expected = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        match case {
            RustCase::Passed => {
                output.push_str(&format!(
                    "        PASS [   0.001s] ({i}/9) pkg::bin t::pass_{i}\n"
                ));
            },
            RustCase::Skipped => {
                output.push_str(&format!(
                    "        SKIP [   0.000s] ({i}/9) pkg::bin t::skip_{i}\n"
                ));
            },
            RustCase::Failed => {
                output.push_str(&format!(
                    "        FAIL [   0.005s] ({i}/9) pkg::bin t::fail_{i}\n"
                ));
                expected.push(format!("pkg::bin t::fail_{i}"));
            },
            RustCase::Timeout => {
                output.push_str(&format!(
                    "     TIMEOUT [   1.005s] ({i}/9) pkg::bin t::fail_{i}\n"
                ));
                expected.push(format!("pkg::bin t::fail_{i}"));
            },
            RustCase::Aborted => {
                output.push_str(&format!("     SIGABRT [   0.005s] pkg::bin t::fail_{i}\n"));
                expected.push(format!("pkg::bin t::fail_{i}"));
            },
        }
    }
    let found = rust_lang::failed_tests(&output);
    assert!(found.iter().all(|n| is_clean_name(n)), "{found:?}");
    assert_eq!(found, expected);
}

fuzz_target!(|bytes: &[u8]| {
    if bytes.starts_with(b"{") {
        for code in [Some(0), Some(1), None] {
            check_jest(code, bytes);
        }
        return;
    }
    if bytes.starts_with(b"<") {
        let names = junit::failed_tests(bytes);
        assert!(names.iter().all(|name| !name.is_empty()), "{names:?}");
        if !has_bytes(bytes, b"failure") && !has_bytes(bytes, b"error") {
            assert!(names.is_empty(), "{names:?}");
        }
        return;
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        let _ = rust_lang::failed_tests(text);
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
        Report::Xml { wrap, suites } => check_xml(wrap, &suites),
        Report::CutXml { wrap, suites, at } => {
            let (bytes, _) = build_xml(wrap, &suites);
            let cut = &bytes[..usize::from(at) % bytes.len()];
            let found = junit::failed_tests(cut);
            assert!(found.iter().all(|n| is_clean_name(n)), "{found:?}");
        },
        Report::CargoTest(programs) => check_cargo_test(&programs),
        Report::Nextest(cases) => check_nextest(&cases),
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
