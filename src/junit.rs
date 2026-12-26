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
    let mut suites: Vec<Option<String>> = Vec::new();
    loop {
        buffer.clear();
        match reader.read_event_into(&mut buffer).ok()? {
            Event::Start(tag) if tag.local_name().as_ref() == "testsuite" => {
                suites.push(value(&tag, "name").or_else(|| suites.last()?.clone()));
            },
            Event::End(tag) if tag.local_name().as_ref() == "testsuite" => {
                suites.pop();
            },
            Event::Start(tag) if tag.local_name().as_ref() == "testcase" => {
                current = name(&tag, suites.last().and_then(Option::as_deref));
            },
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

/// Two suites can have a test of the same class and name. The class often names the suite already.
fn name(
    tag: &BytesStart<'_>,
    suite: Option<&str>,
) -> Option<String> {
    let name = value(tag, "name").filter(|n| !n.is_empty())?;
    let class = value(tag, "classname").unwrap_or_default();
    let suite = suite.filter(|suite| !class.starts_with(suite));
    let parts = [suite.unwrap_or_default(), &class, &name];
    let parts: Vec<&str> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    Some(parts.join("::"))
}

fn value(
    tag: &BytesStart<'_>,
    key: &str,
) -> Option<String> {
    let found = tag.try_get_attribute(key).ok()??;
    let text = found.normalized_value(XmlVersion::Implicit1_0).ok()?;
    Some(text.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_class_that_starts_with_its_suite_names_it_once() {
        let named = |suite: &str| {
            let case = r#"<testcase classname="shop.Cart" name="adds"><failure/></testcase>"#;
            let report = format!(r#"<testsuite name="{suite}">{case}</testsuite>"#);
            failed_tests(report.as_bytes())
        };
        for suite in ["shop", "shop.Cart"] {
            assert_eq!(named(suite), ["shop.Cart::adds"]);
        }
        assert_eq!(named("linux"), ["linux::shop.Cart::adds"]);
    }

    #[test]
    fn only_failed_tests_are_named_and_each_one_once() {
        let report = br#"<?xml version="1.0"?><testsuites><testsuite name="s" failures="2">
            <testcase classname="a.b" name="passes" time="0.1"/>
            <testcase classname="a.b" name="says &lt;no&gt;"><failure message="x">text</failure><error/></testcase>
            <testcase classname="" name="breaks"><error message="y"/></testcase>
            <testcase classname="" name=""><failure/></testcase>
            <testcase name="is skipped"><skipped/></testcase>
            <testcase name="prints"><system-out><![CDATA[<testcase name="fake"><failure/>]]></system-out></testcase>
            <error message="not inside a test"/>
            </testsuite></testsuites>"#;
        assert_eq!(failed_tests(report), ["s::a.b::says <no>", "s::breaks"]);
    }

    #[test]
    fn nested_suites_restore_the_outer_suite_when_closed() {
        let report = br#"<testsuite name="outer">
            <testsuite name="empty"/>
            <testsuite name="inner">
                <testcase name="inside"><failure/></testcase>
            </testsuite>
            <testsuite>
                <testcase name="inherited"><failure/></testcase>
            </testsuite>
            <testcase name="after"><failure/></testcase>
        </testsuite>"#;
        assert_eq!(
            failed_tests(report),
            ["inner::inside", "outer::inherited", "outer::after"]
        );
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
