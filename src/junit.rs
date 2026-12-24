//! The names of failed tests from a `JUnit` XML report. The exit code alone decides what a run proves, so a damaged report
//! costs only the names.

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

pub fn failed_tests(report: &[u8]) -> Vec<String> {
    read(report).unwrap_or_default()
}

fn read(report: &[u8]) -> Option<Vec<String>> {
    let mut reader = Reader::from_reader(report);
    let mut buffer = Vec::new();
    let mut failed = Vec::new();
    // The test case that is open now and has no failure yet.
    let mut current = None;
    loop {
        buffer.clear();
        match reader.read_event_into(&mut buffer).ok()? {
            Event::Start(tag) if tag.local_name().as_ref() == "testcase" => current = name(&tag),
            Event::End(tag) if tag.local_name().as_ref() == "testcase" => current = None,
            Event::Start(tag) | Event::Empty(tag)
                if matches!(tag.local_name().as_ref(), "failure" | "error") =>
            {
                failed.extend(current.take());
            },
            Event::Eof => return Some(failed),
            _ => {},
        }
    }
}

fn name(tag: &BytesStart<'_>) -> Option<String> {
    let value = |key: &str| {
        let found = tag.try_get_attribute(key).ok()??;
        Some(
            found
                .normalized_value(XmlVersion::Implicit1_0)
                .ok()?
                .into_owned(),
        )
    };
    let name = value("name")?;
    match value("classname") {
        Some(class) if !class.is_empty() => Some(format!("{class}::{name}")),
        _ => Some(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_failed_tests_are_named_and_each_one_once() {
        let report = br#"<?xml version="1.0"?><testsuites><testsuite name="s" failures="2">
            <testcase classname="a.b" name="passes" time="0.1"/>
            <testcase classname="a.b" name="says &lt;no&gt;"><failure message="x">text</failure><error/></testcase>
            <testcase classname="" name="breaks"><error message="y"/></testcase>
            <testcase name="is skipped"><skipped/></testcase>
            <testcase name="prints"><system-out><![CDATA[<testcase name="fake"><failure/>]]></system-out></testcase>
            <error message="not inside a test"/>
            </testsuite></testsuites>"#;
        assert_eq!(failed_tests(report), ["a.b::says <no>", "breaks"]);
    }

    #[test]
    fn a_damaged_report_names_nothing() {
        for report in [
            &b""[..],
            b"{}",
            b"<a><testcase name=\"t\"><failure/></b>",
            b"\xff\xfe",
        ] {
            assert_eq!(failed_tests(report), Vec::<String>::new());
        }
    }
}
