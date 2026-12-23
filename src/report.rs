//! The JSON report, and the dismissals a reviewer can pass in.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::plan::Mutant;
use crate::stop::{Failure, Result, Stop, internal};
use crate::verdict::{Counts, TargetResult, Verdict};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Killed,
    Survived,
    NoTests,
    TimedOut,
    CheckFailed,
    Rejected,
}

impl Status {
    /// The tests did not notice the mutant.
    pub fn is_gap(self) -> bool {
        matches!(self, Self::Survived | Self::NoTests)
    }

    /// Someone still has to look at it.
    pub fn is_open(self) -> bool {
        self.is_gap() || self == Self::TimedOut
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MutantResult {
    pub id: String,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reject_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dismissed: Option<Dismissal>,
    pub search: String,
    pub replace: String,
    pub rationale: String,
    pub failed_tests: Vec<String>,
    pub check_ms: u64,
    pub test_ms: u64,
}

impl MutantResult {
    pub fn new(mutant: &Mutant) -> Self {
        Self {
            id: String::new(),
            file: mutant.file.clone(),
            line: None,
            status: Status::Rejected,
            reject_reason: None,
            dismissed: None,
            search: mutant.search.clone(),
            replace: mutant.replace.clone(),
            rationale: mutant.rationale.clone(),
            failed_tests: Vec::new(),
            check_ms: 0,
            test_ms: 0,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Ignored {
    pub path: String,
    pub rule: String,
}

#[derive(Debug, Default, Serialize)]
pub struct ConfigInfo {
    pub source: String,
    pub sha256: String,
}

#[derive(Debug, Default, Serialize)]
pub struct PlanInfo {
    pub plan_reused: bool,
    /// Survivors of an earlier run that no longer fit the code. The generator was asked to write them again.
    pub outdated_survivors: Vec<Mutant>,
    pub generator: String,
    pub calls: usize,
}

#[derive(Debug, Default, Serialize)]
pub struct Timing {
    pub baseline: u64,
    pub generator: u64,
    pub total: u64,
}

/// What `advise` showed to the generator.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct TestsShown {
    pub shown: BTreeSet<String>,
    /// Only the parts closest to the change fitted.
    pub partly: BTreeSet<String>,
    pub left_out: BTreeSet<String>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: u32,
    pub tool: &'static str,
    pub base: String,
    pub head: String,
    pub commits: u64,
    pub config: ConfigInfo,
    pub plan: PlanInfo,
    pub jobs: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tests: Option<TestsShown>,
    pub verdict: Verdict,
    pub reason: String,
    pub failure: Option<Failure>,
    /// Pass this ID in a dismissal to state that the whole diff has nothing to test.
    pub diff_id: String,
    pub diff_dismissed: Option<Dismissal>,
    pub changed_lines: usize,
    pub ignored: Vec<Ignored>,
    pub targets: Vec<TargetResult>,
    pub counts: Counts,
    pub mutants: Vec<MutantResult>,
    pub timing_ms: Timing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dismissal {
    pub reason: String,
    pub by: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DismissalFile {
    schema: u32,
    dismissals: BTreeMap<String, Dismissal>,
}

pub type Dismissals = BTreeMap<String, Dismissal>;

pub fn read_dismissals(path: &Path) -> Result<Dismissals> {
    let bad = |why: String| Stop::Usage(format!("--dismissals {}: {why}", path.display()));
    let bytes = std::fs::read(path).map_err(|e| bad(e.to_string()))?;
    let file: DismissalFile = serde_json::from_slice(&bytes).map_err(|e| bad(e.to_string()))?;
    if file.schema != 1 {
        return Err(bad(format!("schema {} is not supported", file.schema)));
    }
    if file
        .dismissals
        .values()
        .any(|d| d.reason.trim().is_empty() || d.by.trim().is_empty())
    {
        return Err(bad("every dismissal needs a reason and a name".to_owned()));
    }
    Ok(file.dismissals)
}

/// Write through a temporary file, so a reader never sees half a document.
pub fn write_json(
    path: &Path,
    value: &impl Serialize,
) -> Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut file, value)?;
        file.write_all(b"\n")?;
        file.persist(path)?;
        Ok(())
    };
    write().map_err(|e| internal(&format!("cannot write {}", path.display()), e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dismissal_needs_a_known_schema_a_reason_and_a_name() {
        let read = |schema: u32, reason: &str, by: &str| {
            let file = tempfile::NamedTempFile::new().unwrap();
            let entry = serde_json::json!({"reason": reason, "by": by});
            let all = serde_json::json!({"schema": schema, "dismissals": {"id": entry}});
            write_json(file.path(), &all).unwrap();
            read_dismissals(file.path())
        };
        assert_eq!(read(1, "same", "me").unwrap().len(), 1);
        for (schema, reason, by) in [
            (0, "same", "me"),
            (2, "same", "me"),
            (1, " ", "me"),
            (1, "same", ""),
        ] {
            assert!(
                matches!(read(schema, reason, by), Err(Stop::Usage(_))),
                "{schema} {reason} {by}"
            );
        }
    }
}
