//! Every change of code must leave a line that can carry a mutant, or the run would call it "not applicable".

#![no_main]

use libfuzzer_sys::fuzz_target;
use saboteur_fuzz::lines::{Lines, split, touched};
use saboteur_fuzz::{is_subsequence, numbers, plan, text};

/// The numbers of the lines that hold code.
fn code(
    text: &[&str],
    hidden: &Lines,
) -> Lines {
    (1..=text.len())
        .filter(|line| !text[line - 1].trim().is_empty() && !hidden.contains(line))
        .collect()
}

fuzz_target!(|input: (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>, u16)| {
    let (base, head) = (text(&input.0), text(&input.1));
    let (base_hidden, hidden) = (numbers(&input.2), numbers(&input.3));
    let (old, new) = (split(&base), split(&head));
    let (old_code, new_code) = (code(&old, &base_hidden), code(&new, &hidden));
    let lines = touched((&base, &base_hidden), (&head, &hidden));

    assert!(lines.is_subset(&new_code), "a line without code is touched");
    let untouched = new_code.difference(&lines).map(|line| new[line - 1]);
    assert!(is_subsequence(untouched, &old), "a new line is not touched");

    let kept: Vec<&str> = new_code.iter().map(|line| new[line - 1]).collect();
    let was: Vec<&str> = old_code.iter().map(|line| old[line - 1]).collect();
    if !is_subsequence(was, &new) && !kept.is_empty() {
        assert!(!lines.is_empty(), "removed code has no line to mutate");
    }

    // The request shows every touched line, or names one that does not fit.
    match plan::segments("f", &head, &lines, &hidden, usize::from(input.4)) {
        Ok(pieces) => {
            let changed: Vec<&str> = pieces
                .iter()
                .filter_map(|piece| piece.text.split_once("--- CHANGED LINES ---\n"))
                .filter_map(|(_, rest)| rest.strip_suffix("\n=== END ===\n"))
                .flat_map(|lines| lines.split('\n'))
                .collect();
            let wanted: Vec<&str> = lines
                .iter()
                .map(|line| new[line - 1].trim_end_matches(['\n', '\r']))
                .collect();
            assert_eq!(changed, wanted);
        },
        Err(line) => assert!(lines.contains(&line)),
    }
});
