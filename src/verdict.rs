//! The decision, as a pure function of the results.

use serde::Serialize;

use crate::stop::{Failure, Stage};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Verdict {
    Pass,
    NotApplicable,
    /// Only from the `baseline` command: the clean build and tests pass.
    Ready,
    /// Only from `check --plan-only`: the mutants are saved and none was tested.
    Planned,
    /// Only from `advise`: some mutants got past the tests.
    Gaps,
    /// Only from `advise`. It says nothing about bugs the generator did not think of.
    NoGapsFound,
    Survivors,
    Timeout,
    Blocked,
}

impl Verdict {
    /// The same word as in the report.
    pub fn name(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::NotApplicable => "NOT_APPLICABLE",
            Self::Ready => "READY",
            Self::Planned => "PLANNED",
            Self::Gaps => "GAPS",
            Self::NoGapsFound => "NO_GAPS_FOUND",
            Self::Survivors => "SURVIVORS",
            Self::Timeout => "TIMEOUT",
            Self::Blocked => "BLOCKED",
        }
    }

    pub fn exit_code(self) -> u8 {
        match self {
            Self::Pass
            | Self::NotApplicable
            | Self::Ready
            | Self::Planned
            | Self::Gaps
            | Self::NoGapsFound => 0,
            Self::Survivors => 1,
            Self::Timeout => 3,
            Self::Blocked => 4,
        }
    }
}

/// Counts leave out dismissed mutants, except in `dismissed`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub killed: usize,
    pub survived: usize,
    pub no_tests: usize,
    pub timed_out: usize,
    pub dismissed: usize,
    pub check_failed: usize,
    pub unclear: usize,
    pub rejected: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TargetResult {
    pub name: String,
    pub killed: usize,
    pub needed: usize,
    pub files_without_kill: Vec<String>,
}

pub struct Results<'a> {
    pub counts: &'a Counts,
    pub targets: &'a [TargetResult],
    pub failure: Option<Failure>,
    pub diff_dismissed: bool,
}

/// Survivors win over a later failure, because no repair of the environment makes them go away.
pub fn decide(results: Results<'_>) -> (Verdict, String, Option<Failure>) {
    let Results {
        counts,
        targets,
        failure,
        diff_dismissed,
    } = results;
    let open = counts.survived + counts.no_tests;
    if open > 0 {
        let mut reason = format!(
            "{} mutant(s) survived, {} had no test",
            counts.survived, counts.no_tests
        );
        if counts.timed_out > 0 {
            reason.push_str(&format!(", {} ran out of time", counts.timed_out));
        }
        return (Verdict::Survivors, reason, failure);
    }
    if let Some(failure) = failure {
        let verdict = if failure.stage == Stage::Budget {
            Verdict::Timeout
        } else {
            Verdict::Blocked
        };
        return (verdict, failure.message.clone(), Some(failure));
    }
    if counts.timed_out > 0 {
        return (
            Verdict::Timeout,
            format!("{} mutant(s) ran out of time", counts.timed_out),
            None,
        );
    }
    let short: Vec<_> = targets.iter().filter(|t| t.killed < t.needed).collect();
    if targets.is_empty() || !short.is_empty() {
        if diff_dismissed {
            return (
                Verdict::NotApplicable,
                "a reviewer dismissed the whole diff".to_owned(),
                None,
            );
        }
        let list: Vec<_> = short
            .iter()
            .map(|t| format!("{} {}/{}", t.name, t.killed, t.needed))
            .collect();
        let message = format!("too few killed mutants: {}", list.join(", "));
        return (
            Verdict::Blocked,
            message.clone(),
            Some(Failure::new(Stage::TooFewKills, message)),
        );
    }
    (
        Verdict::Pass,
        format!("{} mutant(s) killed", counts.killed),
        None,
    )
}

/// `advise` never fails a change, but it also never calls a broken run a result.
pub fn advice(
    counts: &Counts,
    failure: Option<Failure>,
) -> (Verdict, String, Option<Failure>) {
    let gaps = counts.survived + counts.no_tests;
    let tested = gaps + counts.killed;
    let failure = failure.or_else(|| {
        (tested + counts.timed_out == 0)
            .then(|| Failure::new(Stage::TooFewKills, "no mutant gave a clear result"))
    });
    let late = counts.timed_out;
    let late_too = if late > 0 {
        format!(", and {late} mutant(s) ran out of time")
    } else {
        String::new()
    };
    // A mutant that hangs is not caught and not missed, so silence about gaps would be wrong.
    let failure = failure.or_else(|| {
        (gaps == 0 && late > 0)
            .then(|| Failure::new(Stage::Budget, format!("{late} mutant(s) ran out of time")))
    });
    match failure {
        Some(failure) => (Verdict::Blocked, failure.message.clone(), Some(failure)),
        None if gaps > 0 => (
            Verdict::Gaps,
            format!("the tests missed {gaps} of {tested} mutant(s){late_too}"),
            None,
        ),
        None => (
            Verdict::NoGapsFound,
            format!(
                "the tests caught all {tested} mutant(s), which does not prove that they are complete"
            ),
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn pass_needs_enough_kills_everywhere_and_nothing_open(
            survived in 0usize..2, no_tests in 0usize..2, timed_out in 0usize..2, dismissed in 0usize..3,
            check_failed in 0usize..3, rejected in 0usize..3,
            kills in prop::collection::vec((0usize..4, 1usize..3), 0..3),
            stage in prop::option::of(prop::sample::select(vec![Stage::Budget, Stage::Test, Stage::Generator])),
            diff_dismissed: bool,
        ) {
            let killed = kills.iter().map(|k| k.0).sum();
            let counts = Counts { killed, survived, no_tests, timed_out, dismissed, check_failed, rejected, unclear: 0 };
            let targets: Vec<_> = kills.iter().map(|&(killed, needed)| TargetResult {
                name: "t".into(), killed, needed, files_without_kill: vec![],
            }).collect();
            let failure = stage.map(|s| Failure::new(s, "x"));
            let (verdict, _, reported) =
                decide(Results { counts: &counts, targets: &targets, failure, diff_dismissed });
            let clean = survived + no_tests + timed_out == 0 && stage.is_none();
            let enough = !kills.is_empty() && kills.iter().all(|k| k.0 >= k.1);
            prop_assert_eq!(verdict == Verdict::Pass, clean && enough);
            prop_assert_eq!(verdict == Verdict::NotApplicable, clean && !enough && diff_dismissed);
            prop_assert_eq!(verdict == Verdict::Survivors, survived + no_tests > 0);
            prop_assert_eq!(verdict.exit_code() == 0, matches!(verdict, Verdict::Pass | Verdict::NotApplicable));
            prop_assert!(verdict != Verdict::Blocked || reported.is_some());
        }
    }

    #[test]
    fn advice_names_what_is_missing_and_hides_nothing() {
        for ((killed, survived, no_tests, timed_out), verdict, stage, says) in [
            ((2, 0, 0, 0), Verdict::NoGapsFound, None, "all 2"),
            ((1, 1, 1, 0), Verdict::Gaps, None, "missed 2 of 3 mutant(s)"),
            ((0, 0, 1, 0), Verdict::Gaps, None, "missed 1 of 1"),
            (
                (0, 1, 0, 1),
                Verdict::Gaps,
                None,
                "1 mutant(s) ran out of time",
            ),
            (
                (1, 0, 0, 1),
                Verdict::Blocked,
                Some(Stage::Budget),
                "1 mutant(s) ran out of time",
            ),
            (
                (2, 0, 0, 1),
                Verdict::Blocked,
                Some(Stage::Budget),
                "1 mutant(s) ran out of time",
            ),
            (
                (0, 0, 0, 1),
                Verdict::Blocked,
                Some(Stage::Budget),
                "1 mutant(s) ran out of time",
            ),
            (
                (0, 0, 0, 0),
                Verdict::Blocked,
                Some(Stage::TooFewKills),
                "no mutant",
            ),
        ] {
            let counts = Counts {
                killed,
                survived,
                no_tests,
                timed_out,
                ..Counts::default()
            };
            let (got, reason, failure) = advice(&counts, None);
            assert_eq!(
                (got, failure.map(|f| f.stage)),
                (verdict, stage),
                "{reason}"
            );
            assert!(reason.contains(says), "{reason}");
            let (got, ..) = advice(&counts, Some(Failure::new(Stage::Test, "x")));
            assert_eq!(got, Verdict::Blocked);
        }
    }
}
