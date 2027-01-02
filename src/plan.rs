//! Saved mutants, and the request that asks the generator for new ones.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::lines::{Lines, split};
use crate::repo::sha256;
use crate::stop::Stop;

pub const PROMPT_VERSION: u32 = 1;
const CONTEXT_LINES: usize = 20;
const MAX_EDIT_LINES: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mutant {
    pub file: String,
    pub search: String,
    pub replace: String,
    #[serde(default)]
    pub rationale: String,
}

impl Mutant {
    /// The same change, whatever the reason given for it.
    pub fn is_same_edit(
        &self,
        other: &Self,
    ) -> bool {
        self.search == other.search && self.replace == other.replace
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedMutant {
    #[serde(flatten)]
    pub mutant: Mutant,
    /// It survived the last run, so it stays in the plan even when the file changes.
    #[serde(default)]
    pub open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killer_test: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killer_command: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killer_tests_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected_narrow: Option<String>,
}

impl SavedMutant {
    pub fn clear_killer(&mut self) {
        self.killer_test = None;
        self.killer_command = None;
        self.killer_tests_hash = None;
        self.rejected_narrow = None;
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SavedFile {
    /// Hash of everything that decided which mutants were asked for.
    pub key: String,
    pub mutants: Vec<SavedMutant>,
}

impl SavedFile {
    /// Take in survivors of another version of this file, or of another file.
    pub fn add_open(
        &mut self,
        survivors: impl IntoIterator<Item = SavedMutant>,
    ) {
        for mut saved in survivors {
            if let Some(known) = self
                .mutants
                .iter_mut()
                .find(|m| m.mutant.is_same_edit(&saved.mutant))
            {
                known.open = true;
                known.clear_killer();
            } else {
                saved.clear_killer();
                self.mutants.push(saved);
            }
        }
    }
}

/// The command that asked for the mutants. Advice is written with the tests in view, so it must never count in a check.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Check,
    Advise,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Plan {
    pub schema: u32,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub generator: String,
    pub files: BTreeMap<String, SavedFile>,
}

impl Plan {
    /// Only a missing or empty file starts a new plan. Anything else that is not a plan is refused and stays as it is,
    /// because the survivors in a damaged plan would be forgotten.
    pub fn load(
        path: &Path,
        kind: Kind,
    ) -> Result<Self, Stop> {
        let refuse = |why: String| {
            let message = format!(
                "--plan {} is not a plan that can be used ({why}), repair it or name another file",
                path.display()
            );
            Err(Stop::Usage(message))
        };
        let bytes = match std::fs::read(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return refuse(e.to_string()),
            bytes => bytes.unwrap_or_default(),
        };
        if bytes.is_empty() {
            return Ok(Self {
                schema: 1,
                kind,
                ..Self::default()
            });
        }
        let plan: Self = match serde_json::from_slice(&bytes) {
            Ok(plan) => plan,
            Err(e) => return refuse(e.to_string()),
        };
        if plan.schema != 1 {
            return refuse(format!("schema {} is not supported", plan.schema));
        }
        if plan.kind != kind {
            return Err(Stop::Usage(format!(
                "--plan {} was made by the other command, check and advise need their own files",
                path.display()
            )));
        }
        Ok(plan)
    }
}

/// The identity of a mutant: the edit and the exact file it applies to.
pub fn mutant_id(
    mutant: &Mutant,
    head_text: &str,
) -> String {
    sha256(&[&mutant.file, head_text, &mutant.search, &mutant.replace].map(str::as_bytes))
}

/// Models often answer with `\n`. The file decides which line ending is right.
fn in_line_endings_of(
    text: &str,
    mutant: &Mutant,
) -> (String, String) {
    let (mut search, mut replace) = (mutant.search.clone(), mutant.replace.clone());
    // Without its last line break, the edit would join two lines.
    if search.ends_with('\n') && !replace.ends_with('\n') && !replace.is_empty() {
        replace.push('\n');
    }
    if text.contains("\r\n") {
        let adapt = |part: &str| part.replace("\r\n", "\n").replace('\n', "\r\n");
        replace = adapt(&replace);
        if !search.contains('\r') {
            search = adapt(&search);
        }
    }
    (search, replace)
}

/// Every start of the text, also where two of them overlap.
fn starts(
    text: &str,
    search: &str,
) -> Vec<usize> {
    let mut all = Vec::new();
    let mut from = 0;
    while let Some(found) = text[from..].find(search) {
        all.push(from + found);
        from += found
            + text[from + found..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
    }
    all
}

fn is_visible(
    text: &str,
    at: usize,
    hidden: &Lines,
) -> bool {
    !hidden.contains(&(text[..at].matches('\n').count() + 1))
}

/// Where the text occurs. A copy in hidden lines does not count, because a new test may repeat the code.
fn place(
    text: &str,
    search: &str,
    hidden: &Lines,
) -> Result<usize, &'static str> {
    let all = starts(text, search);
    let visible: Vec<usize> = all
        .iter()
        .copied()
        .filter(|&at| is_visible(text, at, hidden))
        .collect();
    match (visible.as_slice(), all.as_slice()) {
        ([at], _) => Ok(*at),
        ([], [_]) => Err("outside_changed_lines"),
        ([], []) => Err("search_not_found"),
        _ => Err("search_not_unique"),
    }
}

/// Whether the text of an edit is nowhere outside the hidden lines. An edit that is wrong in itself is never gone.
pub fn is_gone(
    mutant: &Mutant,
    text: &str,
    hidden: &Lines,
) -> bool {
    match apply(mutant, text, hidden) {
        Err("search_not_found" | "outside_changed_lines") => true,
        Err("search_not_unique") => {
            let (search, _) = in_line_endings_of(text, mutant);
            !starts(text, &search)
                .into_iter()
                .any(|at| is_visible(text, at, hidden))
        },
        _ => false,
    }
}

/// Apply an exact edit. The text must occur once, so there is never a guess about the place.
pub fn apply(
    mutant: &Mutant,
    text: &str,
    hidden: &Lines,
) -> Result<(String, usize), &'static str> {
    if mutant.search.is_empty() || mutant.search == mutant.replace {
        return Err("empty_edit");
    }
    if mutant
        .search
        .lines()
        .count()
        .max(mutant.replace.lines().count())
        > MAX_EDIT_LINES
    {
        return Err("too_large");
    }
    let (search, replace) = in_line_endings_of(text, mutant);
    let at = place(text, &search, hidden)?;
    let mutated = format!("{}{replace}{}", &text[..at], &text[at + search.len()..]);
    if mutated == text {
        return Err("empty_edit");
    }
    Ok((mutated, text[..at].matches('\n').count() + 1))
}

/// A piece of one file, small enough for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub file: String,
    pub text: String,
}

/// Show every touched line with some context. Test code is left out. `Err` names a line that cannot fit.
pub fn segments(
    file: &str,
    text: &str,
    touched: &Lines,
    hidden: &Lines,
    cap: usize,
) -> Result<Vec<Segment>, usize> {
    let source = split(text);
    let mut shown = Lines::new();
    for &line in touched {
        let first = line.saturating_sub(CONTEXT_LINES).max(1);
        shown.extend(
            (first..=(line + CONTEXT_LINES).min(source.len())).filter(|l| !hidden.contains(l)),
        );
    }
    let cost =
        |line: usize| source[line - 1].len() * if touched.contains(&line) { 2 } else { 1 } + 2;
    let mut pieces: Vec<Vec<usize>> = Vec::new();
    let mut size = 0;
    for &line in &shown {
        let follows = pieces
            .last()
            .and_then(|p| p.last())
            .is_some_and(|&last| last + 1 == line);
        if !follows || size + cost(line) > cap {
            pieces.push(Vec::new());
            size = 0;
        }
        if cost(line) > cap && touched.contains(&line) {
            return Err(line);
        }
        size += cost(line);
        if let Some(piece) = pieces.last_mut() {
            piece.push(line);
        }
    }
    let pick = |lines: &[usize]| {
        lines
            .iter()
            .map(|&l| source[l - 1].trim_end_matches(['\n', '\r']))
            .collect::<Vec<_>>()
            .join("\n")
    };
    Ok(pieces
        .into_iter()
        .filter_map(|piece| {
            let changed: Vec<usize> = piece.iter().copied().filter(|l| touched.contains(l)).collect();
            (!changed.is_empty()).then(|| Segment {
                file: file.to_owned(),
                text: format!(
                    "=== FILE {file} ===\n--- CODE ---\n{}\n--- CHANGED LINES ---\n{}\n=== END ===\n",
                    pick(&piece),
                    pick(&changed)
                ),
            })
        })
        .collect())
}

/// Pack segments into requests in order. A segment that is over the limit alone still gets its own request.
pub fn batches(
    segments: Vec<Segment>,
    cap: usize,
) -> Vec<Vec<Segment>> {
    let mut out: Vec<Vec<Segment>> = Vec::new();
    let mut size = 0;
    for segment in segments {
        if out.is_empty() || size + segment.text.len() > cap {
            out.push(Vec::new());
            size = 0;
        }
        size += segment.text.len();
        if let Some(batch) = out.last_mut() {
            batch.push(segment);
        }
    }
    out
}

#[derive(Serialize)]
pub struct Request {
    schema: u32,
    prompt: String,
    max_mutants: usize,
    response_schema: serde_json::Value,
}

#[derive(Deserialize)]
pub struct Response {
    pub schema: u32,
    #[serde(default)]
    pub generator: String,
    pub mutants: Vec<Mutant>,
}

const INTRO: &str = "\
You write mutants for mutation testing. Each mutant is one small, realistic bug in the changed code below. A good test \
suite must fail on it. ";

const HIDDEN_TESTS: &str = "The tests are hidden from you on purpose.";

const SHOWN_TESTS: &str = "\
The existing tests are listed at the end, after CODE. Read them and write bugs that they do NOT catch: every existing \
test must still pass, but the behavior for a real user must be wrong. Say in `rationale` which input goes wrong and how.";

const TASK: &str = "\n\n\
Good mutants change what the code does for some input:
- a check, permission or early return that is skipped
- a condition or boundary that is slightly wrong
- a wrong branch, state, variant or fallback
- an index, limit or count that is off by one
- a step that is lost, such as a validation or an update

Rules:
- Every mutant must compile. Keep types, signatures and imports valid.
- Change only lines listed under CHANGED LINES. `search` may contain other lines, but `replace` must repeat them exactly.
- `search` is copied character by character from CODE, and it must occur exactly once in the whole file. Use enough lines.
- Never change only comments, names, formatting, types, or the text of messages and logs.
- Never write a mutant that behaves the same as the original, loops forever or waits forever.
- Answer in one turn without using tools.
";

pub fn request(
    batch: &[Segment],
    hints: &[String],
    tried: &[&Mutant],
    outdated: &[&Mutant],
    max_mutants: usize,
    tests: Option<&str>,
) -> Request {
    let about_tests = if tests.is_some() {
        SHOWN_TESTS
    } else {
        HIDDEN_TESTS
    };
    let mut prompt = format!(
        "{INTRO}{about_tests}{TASK}- Return up to {max_mutants} mutants, each with a different kind of bug.\n"
    );
    for hint in hints {
        prompt.push_str(&format!("- {hint}\n"));
    }
    let tried_title = "These were tried already. Write different ones:";
    let outdated_title = "The tests missed these bugs in an earlier version of this code. Write each of them again, in the \
                          code as it is now, unless it cannot exist any more:";
    for (title, mutants) in [(tried_title, tried), (outdated_title, outdated)] {
        if !mutants.is_empty() {
            prompt.push_str(&format!("\n{title}\n"));
        }
        for mutant in mutants {
            prompt.push_str(&format!(
                "- {}: {:?} -> {:?}\n",
                mutant.file, mutant.search, mutant.replace
            ));
        }
    }
    prompt.push_str(
        "\nAnswer with JSON only: {\"schema\": 1, \"generator\": \"<your model name>\", \"mutants\": \
         [{\"file\": \"\", \"search\": \"\", \"replace\": \"\", \"rationale\": \"one sentence\"}]}\n\n",
    );
    prompt.extend(batch.iter().map(|segment| segment.text.as_str()));
    if let Some(tests) = tests {
        prompt.push_str(&format!(
            "=== EXISTING TESTS (read only, never mutate them) ===\n{tests}=== END OF TESTS ===\n"
        ));
    }
    let text = serde_json::json!({"type": "string"});
    Request {
        schema: 1,
        prompt,
        max_mutants,
        response_schema: serde_json::json!({
            "type": "object", "additionalProperties": false, "required": ["schema", "generator", "mutants"],
            "properties": {
                "schema": {"type": "integer"}, "generator": text,
                "mutants": {"type": "array", "items": {
                    "type": "object", "additionalProperties": false,
                    "required": ["file", "search", "replace", "rationale"],
                    "properties": {"file": text, "search": text, "replace": text, "rationale": text},
                }},
            },
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn edit(
        search: &str,
        replace: &str,
    ) -> Mutant {
        Mutant {
            file: "f".into(),
            search: search.into(),
            replace: replace.into(),
            rationale: String::new(),
        }
    }

    #[test]
    fn an_edit_is_gone_when_only_hidden_lines_hold_it() {
        let mutant = edit("a", "b");
        let text = "a\na\na\n";
        assert!(is_gone(&mutant, "c", &Lines::new()));
        assert!(is_gone(&mutant, text, &Lines::from([1, 2, 3])));
        assert!(!is_gone(&mutant, text, &Lines::from([1])));
        assert!(!is_gone(&mutant, text, &Lines::from([1, 2])));
        assert!(!is_gone(&edit("a", "a"), "c", &Lines::new()));
        // The copies overlap, and only the first and the last start on hidden lines.
        let overlapping = edit("a\na\na", "b");
        assert!(!is_gone(
            &overlapping,
            "a\na\na\na\na\na\n",
            &Lines::from([1, 4])
        ));
    }

    #[test]
    fn a_second_copy_never_closes_a_survivor() {
        let copy = |open| SavedMutant {
            mutant: edit("a", "b"),
            open,
            killer_test: Some("t::a".into()),
            killer_command: Some(0),
            killer_tests_hash: Some("h".into()),
            rejected_narrow: Some("t::bad".into()),
        };
        for (first, second) in [(false, true), (true, false)] {
            let mut file = SavedFile::default();
            file.mutants.push(copy(first));
            file.add_open([copy(second)]);
            let open: Vec<bool> = file.mutants.iter().map(|m| m.open).collect();
            assert_eq!(open, [true]);
            assert_eq!(file.mutants[0].killer_test, None);
            assert_eq!(file.mutants[0].killer_command, None);
            assert_eq!(file.mutants[0].killer_tests_hash, None);
            assert_eq!(file.mutants[0].rejected_narrow, None);
        }
    }

    #[test]
    fn old_mutants_json_without_killer_fields_deserializes_and_skips_none_fields() {
        let old = r#"{"schema":1,"kind":"check","generator":"g","files":{"f":{"key":"k","mutants":[{"file":"f","search":"a","replace":"b","rationale":"r","open":false}]}}}"#;
        let plan: Plan = serde_json::from_str(old).unwrap();
        let saved = &plan.files["f"].mutants[0];
        assert_eq!(saved.killer_test, None);
        assert_eq!(saved.killer_command, None);
        assert_eq!(serde_json::to_string(&plan).unwrap(), old);
    }

    #[test]
    fn an_edit_must_match_exactly_once() {
        assert_eq!(
            apply(&edit("b", "x"), "a\nb\n", &Lines::new()),
            Ok(("a\nx\n".into(), 2))
        );
        assert_eq!(
            apply(&edit("z", "x"), "a\n", &Lines::new()),
            Err("search_not_found")
        );
        assert_eq!(
            apply(&edit("aa", "x"), "aaa", &Lines::new()),
            Err("search_not_unique")
        );
        assert_eq!(
            apply(&edit("a", "a"), "a", &Lines::new()),
            Err("empty_edit")
        );
        assert_eq!(
            apply(&edit("é", "x"), "éa", &Lines::new()),
            Ok(("xa".into(), 1))
        );
    }

    #[test]
    fn a_copy_in_hidden_lines_does_not_count() {
        let hidden = Lines::from([3]);
        assert_eq!(
            apply(&edit("b", "x"), "a\nb\nb\n", &hidden),
            Ok(("a\nx\nb\n".into(), 2))
        );
        assert_eq!(
            apply(&edit("c", "x"), "a\nb\nc\n", &hidden),
            Err("outside_changed_lines")
        );
    }

    #[test]
    fn line_endings_and_final_newlines_are_kept() {
        assert_eq!(
            apply(&edit("a\nb", "x\ny"), "a\r\nb\r\n", &Lines::new()),
            Ok(("x\r\ny\r\n".into(), 1))
        );
        assert_eq!(
            apply(&edit("a\n", "x"), "a\nb\n", &Lines::new()),
            Ok(("x\nb\n".into(), 1))
        );
        assert_eq!(
            apply(&edit("a\n", ""), "a\nb\n", &Lines::new()),
            Ok(("b\n".into(), 1))
        );
    }

    #[test]
    fn an_answer_with_mixed_line_endings_follows_the_file() {
        assert_eq!(
            apply(&edit("a", "x\r\ny"), "a\r\nb\r\n", &Lines::new()),
            Ok(("x\r\ny\r\nb\r\n".into(), 1))
        );
        assert_eq!(
            apply(&edit("a\r\nb", "x\ny"), "a\r\nb\r\n", &Lines::new()),
            Ok(("x\r\ny\r\n".into(), 1))
        );
    }

    #[test]
    fn pieces_are_filled_up_to_the_limit_and_context_is_twenty_lines() {
        let text = |count: usize| -> String { (1..=count).map(|l| format!("line{l}\n")).collect() };
        // A changed line of 6 bytes costs 14, so two fit in 30.
        let all = segments("f", &text(6), &(1..=6).collect(), &Lines::new(), 30).unwrap();
        assert_eq!(all.len(), 3);

        let one = segments("f", &text(60), &Lines::from([30]), &Lines::new(), 9999).unwrap();
        let has = |line: &str| one[0].text.lines().any(|l| l == line);
        assert!(!has("line9") && has("line10") && has("line50") && !has("line51"));
    }

    proptest! {
        #[test]
        fn every_touched_line_is_offered_and_hidden_lines_never_are(
            count in 1usize..120, picks in prop::collection::btree_set(1usize..120, 1..10), cap in 60usize..600,
        ) {
            let text: String = (1..=count).map(|l| format!("line{l};\n")).collect();
            let touched: Lines = picks.iter().copied().filter(|l| *l <= count && l % 7 != 0).collect();
            let hidden: Lines = (1..=count).filter(|l| l % 7 == 0).collect();
            let all: String = segments("f", &text, &touched, &hidden, cap).unwrap()
                .into_iter().map(|s| s.text).collect();
            for line in &touched {
                prop_assert_eq!(all.matches(&format!("line{line};")).count(), 2);
            }
            for line in hidden {
                let needle = format!("line{line};");
                prop_assert!(!all.contains(&needle));
            }
        }

        #[test]
        fn batching_keeps_every_segment_in_order(sizes in prop::collection::vec(1usize..50, 0..20), cap in 1usize..80) {
            let all: Vec<_> = sizes.iter().enumerate()
                .map(|(i, n)| Segment { file: i.to_string(), text: "x".repeat(*n) }).collect();
            let packed = batches(all.clone(), cap);
            prop_assert!(packed.iter().all(|b| b.len() == 1 || b.iter().map(|s| s.text.len()).sum::<usize>() <= cap));
            prop_assert_eq!(packed.concat(), all);
        }

        #[test]
        fn saved_mutant_roundtrips_and_omits_empty_killer_fields(
            file in ".*",
            search in ".*",
            replace in ".*",
            rationale in ".*",
            open in any::<bool>(),
            killer_test in prop::option::of(".*"),
            killer_command in prop::option::of(0usize..16),
            killer_tests_hash in prop::option::of("[0-9a-f]{8}"),
            rejected_narrow in prop::option::of(".*"),
        ) {
            let saved = SavedMutant {
                mutant: Mutant { file, search, replace, rationale },
                open,
                killer_test,
                killer_command,
                killer_tests_hash,
                rejected_narrow,
            };
            let json = serde_json::to_string(&saved).unwrap();
            prop_assert_eq!(json.contains("\"killer_test\""), saved.killer_test.is_some());
            prop_assert_eq!(json.contains("\"killer_command\""), saved.killer_command.is_some());
            prop_assert_eq!(json.contains("\"killer_tests_hash\""), saved.killer_tests_hash.is_some());
            prop_assert_eq!(json.contains("\"rejected_narrow\""), saved.rejected_narrow.is_some());
            let decoded: SavedMutant = serde_json::from_str(&json).unwrap();
            prop_assert_eq!(decoded, saved);
        }
    }
}
