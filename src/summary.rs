//! What a run prints for a person. The report holds everything else.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::report::{MutantResult, Report, Status};
use crate::stop::{Failure, Stage};
use crate::verdict::Verdict;

const MAX_FILES: usize = 10;
const MAX_OUTPUT_LINES: usize = 15;

pub fn write(
    report: &Report,
    out: &Path,
) -> String {
    let mut text = format!("{}: {}\n", report.verdict.name(), one_line(&report.reason));
    for mutant in report.mutants.iter().filter(|m| m.is_unsettled()) {
        text.push_str(&open_mutant(mutant));
    }
    if let Some(failure) = &report.failure {
        text.push_str(&what_failed(failure, report.verdict));
    }
    if report.verdict == Verdict::Pass {
        text.push_str(&limits_of_a_pass(report));
    }
    if let Some(next) = &report.next {
        text.push_str(&format!("\nNext: {}\n", next.action));
    }
    text.push_str(&format!("Report: {}\n", out.display()));
    text
}

/// A few names, and how many more there are.
pub fn list<'a>(names: impl ExactSizeIterator<Item = &'a str>) -> String {
    let more = names.len().saturating_sub(MAX_FILES);
    let mut text = names.take(MAX_FILES).collect::<Vec<_>>().join(", ");
    if more > 0 {
        text.push_str(&format!(" and {more} more"));
    }
    one_line(&text)
}

/// The behavior comes first, because that is what a new test has to pin down.
fn open_mutant(mutant: &MutantResult) -> String {
    let how = match mutant.status {
        Status::NoTests => "no test ran",
        Status::TimedOut => "the tests ran out of time",
        Status::Unclear => "no clear result",
        _ if mutant.flaky => "survived, the tests failed once and passed once",
        _ => "survived",
    };
    let mut text = format!(
        "\n{}: {how}\n  {}\n",
        one_line(&mutant.place()),
        one_line(&mutant.rationale)
    );
    for (sign, code) in [("-", &mutant.search), ("+", &mutant.replace)] {
        text.extend(
            code.lines()
                .map(|line| format!("  {sign} {}\n", plain(line))),
        );
    }
    text
}

fn what_failed(
    failure: &Failure,
    verdict: Verdict,
) -> String {
    let mut text = String::new();
    if verdict == Verdict::Survivors {
        text.push_str(&format!("\nAlso: {}\n", one_line(&failure.message)));
    }
    if !failure.command.is_empty() {
        text.push_str(&format!(
            "\nCommand: {}\n",
            one_line(&failure.command.join(" "))
        ));
    }
    let output = plain(&failure.output_tail);
    let lines: Vec<&str> = output.lines().collect();
    for line in &lines[lines.len().saturating_sub(MAX_OUTPUT_LINES)..] {
        text.push_str(&format!("  | {line}\n"));
    }
    text
}

/// A green line must not hide what it does not cover.
fn limits_of_a_pass(report: &Report) -> String {
    let mut text = String::new();
    if report.counts.dismissed > 0 {
        let count = report.counts.dismissed;
        text.push_str(&format!("Dismissed by a reviewer: {count} mutant(s)\n"));
    }
    let files: Vec<&str> = report
        .targets
        .iter()
        .flat_map(|t| t.files_without_kill.iter().map(String::as_str))
        .collect();
    if !files.is_empty() {
        let files = list(files.into_iter());
        text.push_str(&format!("Changed files without a killed mutant: {files}\n"));
    }
    text
}

pub fn next_step(report: &Report) -> Option<String> {
    let is_flaky = |m: &MutantResult| m.is_open_gap() && m.flaky;
    let text = match (report.verdict, &report.failure) {
        (Verdict::Survivors, _) if report.mutants.iter().any(is_flaky) => {
            "one of your tests fails only some of the time. Make it reliable, commit that, and run the same command again"
        },
        // A name such as HEAD~1 means another commit after the new test.
        (Verdict::Survivors, _) => {
            return Some(format!(
                "write a test that fails on each of these bugs, commit it, and run the same command again with the same \
                 --plan and with --base {}",
                report.base
            ));
        },
        (Verdict::Planned, _) => {
            "test the mutants with --replay-only and the same --plan. Nothing was tested yet"
        },
        (Verdict::Gaps, _) => "add tests for the gaps that matter",
        _ if report.counts.timed_out > 0 => {
            "add a test that fails fast on this mutant and runs before the one that hangs"
        },
        (_, Some(failure)) => repair(failure)?,
        _ => return None,
    };
    Some(text.to_owned())
}

fn repair(failure: &Failure) -> Option<&'static str> {
    Some(match failure.stage {
        Stage::Baseline if !failure.command.is_empty() => {
            "run the command in a fresh clone of this commit. The code can be broken, a file can be missing from the commit, or \
             the config needs a `setup` command"
        },
        Stage::Uncovered => {
            "add each file to `include` of a target if it is code, or to `ignore` if it is not. The config is read from the \
             base commit, so pass --config until the new rule is there"
        },
        Stage::TooLarge => {
            "split the change into smaller commits, or raise the limit in the config"
        },
        Stage::NothingToMutate => {
            "a reviewer can dismiss the whole change with `diff_id` from the report"
        },
        Stage::NoTestFiles => "list the test files in `tests` of the target",
        Stage::Generator if failure.exit_code == Some(127) => {
            "put the generator and what it calls in a folder on PATH, and PATH in `pass_env` in the config"
        },
        Stage::Plan => {
            "write the mutants for this code with --plan-only and the same config, then pass that file as --plan"
        },
        Stage::Generator => {
            "run the generator by hand, and check its login and `pass_env` in the config"
        },
        Stage::Check => "extend `check_rejects` only if the mutant caused this output",
        Stage::Test => {
            "add this exit code to `killed` only if it always means that a test failed, and to `no_tests` if no test ran"
        },
        Stage::TooFewKills => {
            "read `status` and `reject_reason` of the mutants in the report. Each target needs `min_killed` killed mutants, and \
             dismissed ones do not count"
        },
        Stage::Budget => "raise `total_secs` in the config, or make the tests faster",
        Stage::Baseline | Stage::Diff | Stage::Interrupted | Stage::Internal => return None,
    })
}

/// Text from an LLM or a command must not control the terminal.
pub fn plain(text: &str) -> String {
    static COLORS: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"\x1b\[[0-9;:?]*[A-Za-z]").ok());
    let text = match &*COLORS {
        Some(colors) => colors.replace_all(text, ""),
        None => text.into(),
    };
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        // These change the order of the letters around them.
        .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect()
}

/// A line break would let a file name or an LLM write a verdict of its own.
pub fn one_line(text: &str) -> String {
    plain(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_from_outside_cannot_control_the_terminal() {
        assert_eq!(
            plain("\x1b[1;31mred\x1b[0m\r\x07 a\tb\nc\x1b]0;x"),
            "red a\tb\nc]0;x"
        );
    }

    #[test]
    fn a_long_list_says_how_much_it_leaves_out() {
        let names: Vec<String> = (0..12).map(|n| format!("f{n}")).collect();
        let shown = list(names.iter().map(String::as_str));
        assert!(shown.ends_with("f8, f9 and 2 more"), "{shown}");
        assert_eq!(
            list(names[..10].iter().map(String::as_str))
                .matches("more")
                .count(),
            0
        );
    }
}
