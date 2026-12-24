//! A generator can answer anything. Only an exact edit on allowed lines may become a mutant.
//!
//! An input that starts with `{` is read as an answer. Anything else describes one edit.

#![no_main]

use arbitrary::{Arbitrary, Unstructured};
use libfuzzer_sys::fuzz_target;
use saboteur_fuzz::lines::{Lines, edit_stays_on, split};
use saboteur_fuzz::plan::{Mutant, Response, apply};
use saboteur_fuzz::{is_subsequence, numbers, text};

#[derive(Arbitrary, Debug)]
enum Input {
    Edit {
        head: Vec<u8>,
        /// Where `search` starts and how long it is, in characters.
        at: (u8, u8),
        /// The model writes `\n` where the file has `\r\n`.
        plain_ends: bool,
        replace: Vec<u8>,
        allowed: Vec<u8>,
    },
    /// The two texts without an edit between them.
    Texts(Vec<u8>, Vec<u8>, Vec<u8>),
}

fn check_scope(
    allowed: &Lines,
    head: &str,
    edited: &str,
) {
    if !edit_stays_on(allowed, head, edited) {
        return;
    }
    let (old, new) = (split(head), split(edited));
    let others = (1..=old.len()).filter(|line| !allowed.contains(line));
    assert!(
        is_subsequence(others.map(|line| old[line - 1]), &new),
        "an edit changed a line outside the change"
    );
}

fn check_edit(
    mutant: &Mutant,
    head: &str,
    allowed: &Lines,
) {
    let Ok((edited, line)) = apply(mutant, head, &Lines::new()) else {
        return;
    };
    assert_ne!(edited, head);
    let (old, new) = (split(head), split(&edited));
    assert!(line <= old.len());
    assert!(
        old[..line - 1] == new[..line - 1],
        "the edit starts before the line in the report"
    );
    // A model may answer with either line ending, but not with a mix of both.
    let crlf = |text: &str| !text.replace("\r\n", "").contains(['\r', '\n']);
    let one_kind = |text: &str| crlf(text) || !text.contains('\r');
    if head.contains("\r\n") && crlf(head) && one_kind(&mutant.search) && one_kind(&mutant.replace)
    {
        assert!(crlf(&edited), "the edit mixes line endings");
    }
    check_scope(allowed, head, &edited);
}

fuzz_target!(|bytes: &[u8]| {
    if bytes.starts_with(b"{") {
        let Ok(response) = serde_json::from_slice::<Response>(bytes) else {
            return;
        };
        for mutant in &response.mutants {
            let head = format!("a\n{}\nb\n", mutant.search);
            check_edit(mutant, &head, &Lines::from([2]));
        }
        return;
    }
    let Ok(input) = Input::arbitrary(&mut Unstructured::new(bytes)) else {
        return;
    };
    match input {
        Input::Edit {
            head,
            at,
            plain_ends,
            replace,
            allowed,
        } => {
            let head = text(&head);
            let search: String = head
                .chars()
                .skip(usize::from(at.0))
                .take(usize::from(at.1))
                .collect();
            let mutant = Mutant {
                file: "f".to_owned(),
                search: if plain_ends {
                    search.replace("\r\n", "\n")
                } else {
                    search
                },
                replace: text(&replace),
                rationale: String::new(),
            };
            check_edit(&mutant, &head, &numbers(&allowed));
        },
        Input::Texts(head, edited, allowed) => {
            check_scope(&numbers(&allowed), &text(&head), &text(&edited));
        },
    }
});
