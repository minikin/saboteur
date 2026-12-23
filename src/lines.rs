//! Which lines a change touches. Lines end at `\n` only, as git counts them, and are numbered from 1.

use std::collections::BTreeSet;
use std::ops::Range;

use similar::{Algorithm, DiffTag, capture_diff_slices};

pub type Lines = BTreeSet<usize>;

pub fn split(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// Hidden lines look empty, so code that moves in or out of a test counts as added or removed.
fn visible<'a>(
    text: &'a str,
    hidden: &Lines,
) -> Vec<&'a str> {
    let hide = |(index, line)| if hidden.contains(&index) { "\n" } else { line };
    (1..).zip(split(text)).map(hide).collect()
}

/// New-side lines with code that were added or changed. Where code only went away, the nearest code on both sides
/// stands in for it. Blank and hidden lines are not code.
pub fn touched(
    (base, base_hidden): (&str, &Lines),
    (head, head_hidden): (&str, &Lines),
) -> Lines {
    let (old, new) = (visible(base, base_hidden), visible(head, head_hidden));
    let is_code = |line: &str| !line.trim().is_empty();
    let mut lines = Lines::new();
    for op in capture_diff_slices(Algorithm::Myers, &old, &new) {
        if op.tag() == DiffTag::Equal {
            continue;
        }
        let range = op.new_range();
        let changed: Vec<usize> = range.clone().filter(|&index| is_code(new[index])).collect();
        if changed.is_empty() && old[op.old_range()].iter().any(|line| is_code(line)) {
            lines.extend(neighbours(&new, range));
        }
        lines.extend(changed.into_iter().map(|index| index + 1));
    }
    lines
}

/// The nearest code around changed blank lines, which can be part of a string.
pub fn near_blank_changes(
    base: &str,
    (head, hidden): (&str, &Lines),
) -> Lines {
    let (old, new) = (split(base), visible(head, hidden));
    capture_diff_slices(Algorithm::Myers, &old, &new)
        .iter()
        .filter(|op| op.tag() != DiffTag::Equal)
        .flat_map(|op| neighbours(&new, op.new_range()))
        .collect()
}

fn neighbours(
    lines: &[&str],
    range: Range<usize>,
) -> impl Iterator<Item = usize> {
    let code = |index: &usize| !lines[*index].trim().is_empty();
    let before = (0..range.start).rev().find(code);
    let after = (range.end..lines.len()).find(code);
    before.into_iter().chain(after).map(|index| index + 1)
}

/// True when every line that `edited` changes in `head` is an allowed line. An insertion needs an allowed neighbour.
pub fn edit_stays_on(
    allowed: &Lines,
    head: &str,
    edited: &str,
) -> bool {
    let (old, new) = (split(head), split(edited));
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old, new) = (&old[start..old.len() - end], &new[start..new.len() - end]);
    capture_diff_slices(Algorithm::Myers, old, new)
        .iter()
        .all(|op| {
            let first = start + op.old_range().start + 1;
            match op.tag() {
                DiffTag::Equal => true,
                DiffTag::Insert => allowed.contains(&first) || allowed.contains(&(first - 1)),
                DiffTag::Delete | DiffTag::Replace => {
                    (first..first + op.old_range().len()).all(|l| allowed.contains(&l))
                },
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn touched(
        base: &str,
        head: &str,
    ) -> Lines {
        super::touched((base, &Lines::new()), (head, &Lines::new()))
    }

    #[test]
    fn a_removed_guard_leaves_its_neighbours_touched() {
        assert_eq!(touched("a\nguard\nb\n", "a\nb\n"), Lines::from([1, 2]));
        assert_eq!(touched("guard\nb\n", "b\n"), Lines::from([1]));
        assert_eq!(
            touched("a\n\nguard\n\nb\n", "a\n\n\nb\n"),
            Lines::from([1, 4])
        );
        assert_eq!(
            touched("a\nb\nguard\nc\n", "a\nb\nc\n"),
            Lines::from([2, 3])
        );
    }

    #[test]
    fn a_blank_line_beside_another_change_touches_nothing() {
        assert_eq!(touched("a\nb\nc\n", "a\n\nb\nx\n"), Lines::from([4]));
    }

    #[test]
    fn joining_the_next_line_counts_as_editing_it() {
        let allowed = Lines::from([1]);
        assert!(edit_stays_on(&allowed, "a\nb\n", "x\nb\n"));
        assert!(!edit_stays_on(&allowed, "a\nb\n", "xb\n"));
    }

    #[test]
    fn a_new_line_may_go_on_either_side_of_an_allowed_line() {
        let allowed = Lines::from([2]);
        assert!(edit_stays_on(&allowed, "a\nb\nc\n", "a\nx\nb\nc\n"));
        assert!(edit_stays_on(&allowed, "a\nb\nc\n", "a\nb\nx\nc\n"));
        assert!(!edit_stays_on(&allowed, "a\nb\nc\n", "x\na\nb\nc\n"));
    }

    #[test]
    fn only_line_feeds_end_a_line() {
        assert_eq!(
            touched("a\u{2028}b\u{c}c\nd\n", "a\u{2028}b\u{c}c\ne\n"),
            Lines::from([2])
        );
    }

    fn text() -> impl Strategy<Value = Vec<String>> {
        prop::collection::vec("[a-c]{0,2}", 0..12)
    }

    fn join(lines: &[String]) -> String {
        lines.iter().map(|l| format!("{l}\n")).collect()
    }

    proptest! {
        /// Untouched lines appear in the base in the same order, so none of them is new.
        #[test]
        fn untouched_lines_come_from_the_base(base in text(), head in text()) {
            let lines = touched(&join(&base), &join(&head));
            let mut rest = base.iter();
            for (index, line) in head.iter().enumerate() {
                if !lines.contains(&(index + 1)) && !line.is_empty() {
                    prop_assert!(rest.any(|b| b == line));
                }
            }
        }

        /// Accepted edits keep every line that is not allowed, in order.
        #[test]
        fn accepted_edits_keep_all_other_lines(
            head in text(), edited in text(), allowed in prop::collection::btree_set(1usize..13, 0..6),
        ) {
            if edit_stays_on(&allowed, &join(&head), &join(&edited)) {
                let mut rest = edited.iter();
                for (index, line) in head.iter().enumerate() {
                    if !allowed.contains(&(index + 1)) {
                        prop_assert!(rest.any(|e| e == line));
                    }
                }
            }
        }
    }
}
