//! Why a run ended without a result.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Baseline,
    Diff,
    Uncovered,
    TooLarge,
    /// Production files changed, but no line in them can carry a mutant.
    NothingToMutate,
    /// `advise` has no test to show.
    NoTestFiles,
    Generator,
    /// `check --replay-only` found no mutants for this code.
    Plan,
    Check,
    Test,
    TooFewKills,
    Budget,
    Interrupted,
    Internal,
}

/// Enough detail to repair the cause without rerunning the tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Failure {
    pub stage: Stage,
    pub message: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub output_tail: String,
}

impl Failure {
    pub fn new(
        stage: Stage,
        message: impl Into<String>,
    ) -> Self {
        Self {
            stage,
            message: message.into(),
            command: Vec::new(),
            exit_code: None,
            output_tail: String::new(),
        }
    }
}

#[derive(Debug)]
pub enum Stop {
    /// Bad arguments or config: exit 2, no report.
    Usage(String),
    /// No verdict is possible: BLOCKED, or TIMEOUT for `Stage::Budget`.
    Failed(Box<Failure>),
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Self::Failed(Box::new(failure))
    }
}

pub type Result<T> = std::result::Result<T, Stop>;

pub fn internal(
    what: &str,
    error: impl std::fmt::Display,
) -> Stop {
    Failure::new(Stage::Internal, format!("{what}: {error}")).into()
}
