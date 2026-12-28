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
    /// The commands gave no answer that the config explains. The run goes on and cannot pass.
    Unclear,
    Rejected,
}

impl Status {
    /// The tests did not notice the mutant.
    pub fn is_gap(self) -> bool {
        matches!(self, Self::Survived | Self::NoTests)
    }

    /// Someone still has to look at it.
    pub fn is_open(self) -> bool {
        self.is_gap() || matches!(self, Self::TimedOut | Self::Unclear)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Killed => "killed",
            Self::Survived => "survived",
            Self::NoTests => "no test ran",
            Self::TimedOut => "ran out of time",
            Self::CheckFailed => "does not build",
            Self::Unclear => "no clear result",
            Self::Rejected => "rejected",
        }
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
    /// Why the status is `unclear`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unclear: Option<Failure>,
    /// The same test command failed and then passed on this mutant, so its failure proves nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub flaky: bool,
    pub check_ms: u64,
    pub test_ms: u64,
    #[serde(skip)]
    pub killer_command: Option<usize>,
    #[serde(skip)]
    pub killed_by_narrow: bool,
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
            unclear: None,
            flaky: false,
            check_ms: 0,
            test_ms: 0,
            killer_command: None,
            killed_by_narrow: false,
        }
    }

    pub fn place(&self) -> String {
        format!("{}:{}", self.file, self.line.unwrap_or_default())
    }

    /// For the progress on stderr.
    pub fn in_short(&self) -> String {
        let is_kill = self.status == Status::Killed;
        let by = self.failed_tests.first().filter(|_| is_kill);
        let by = by.map_or(String::new(), |test| format!(" by {test}"));
        format!("{} {}{by}", self.place(), self.status.name())
    }

    /// A reviewer or a new test still has to settle it.
    pub fn is_unsettled(&self) -> bool {
        self.status.is_open() && self.dismissed.is_none()
    }

    /// A gap that nobody has dismissed.
    pub fn is_open_gap(&self) -> bool {
        self.status.is_gap() && self.dismissed.is_none()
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

/// What to do now, for a program that reads only the report.
#[derive(Debug, Serialize)]
pub struct Next {
    pub action: String,
    /// The IDs of the mutants that a test or a reviewer still has to settle.
    pub open_mutants: Vec<String>,
    /// Run it after the action is done and committed. `--base` is pinned, so the whole change is tested again.
    pub command: Vec<String>,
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
    /// Missing when there is nothing to do.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<Next>,
    pub failure: Option<Failure>,
    /// Pass this ID in a dismissal to state that the whole diff has nothing to test.
    pub diff_id: String,
    pub diff_dismissed: Option<Dismissal>,
    pub changed_lines: usize,
    pub ignored: Vec<Ignored>,
    pub targets: Vec<TargetResult>,
    pub counts: Counts,
    /// The clean tests passed again after the last kill. `check` skips that run when a mutant survived.
    pub kills_confirmed: bool,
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

/// Find out before the work starts whether `--out` can take a report. A typing error must not cost the user a file.
pub fn prepare_out(path: &Path) -> std::result::Result<(), String> {
    #[derive(Deserialize)]
    struct Old {
        tool: String,
    }
    let shown = path.display();
    if path.as_os_str().as_encoded_bytes().ends_with(b"/") {
        return Err(format!("--out {shown} names a folder"));
    }
    tempfile_beside(path).map_err(|e| format!("cannot write --out {shown}: {e}"))?;
    let is_ours = match std::fs::symlink_metadata(path) {
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        Ok(found) if !found.is_file() => false,
        Ok(_) => std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Old>(&bytes).ok())
            .is_some_and(|old| old.tool.starts_with("saboteur ")),
    };
    if !is_ours {
        return Err(format!(
            "--out {shown} exists and is not a saboteur report, choose another path"
        ));
    }
    Ok(())
}

fn tempfile_beside(path: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    tempfile::NamedTempFile::new_in(dir)
}

/// Write through a temporary file, so a reader never sees half a document.
pub fn write_json(
    path: &Path,
    value: &impl Serialize,
) -> Result<()> {
    let write = || -> std::io::Result<()> {
        let mut file = tempfile_beside(path)?;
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
