//! Find an earlier survivor again when only the spacing of its code changed.

use crate::lines::Lines;
use crate::plan::{self, Mutant};

/// The characters of a text without its whitespace, and where each of them stands.
struct Dense<'a> {
    text: &'a str,
    chars: Vec<(usize, char)>,
}

impl<'a> Dense<'a> {
    fn new(text: &'a str) -> Self {
        let chars = text
            .char_indices()
            .filter(|(_, c)| !c.is_whitespace())
            .collect();
        Self { text, chars }
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    fn at(
        &self,
        index: usize,
    ) -> char {
        self.chars[index].1
    }

    fn start(
        &self,
        index: usize,
    ) -> usize {
        self.chars[index].0
    }

    fn end(
        &self,
        index: usize,
    ) -> usize {
        let (at, c) = self.chars[index];
        at + c.len_utf8()
    }

    /// The whitespace in front of a character.
    fn gap(
        &self,
        index: usize,
    ) -> &'a str {
        let from = index.checked_sub(1).map_or(0, |before| self.end(before));
        let to = self.chars.get(index).map_or(self.text.len(), |c| c.0);
        &self.text[from..to]
    }

    /// Whether `other` stands here. Whitespace between two words must stay, or `in put` would match `input`.
    fn holds(
        &self,
        from: usize,
        other: &Self,
    ) -> bool {
        (0..other.len()).all(|i| {
            self.at(from + i) == other.at(i)
                && (i == 0
                    || !is_word(other.at(i - 1))
                    || !is_word(other.at(i))
                    || self.gap(from + i).is_empty() == other.gap(i).is_empty())
        })
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The one visible place of `search`, whatever its spacing.
fn find(
    file: &Dense<'_>,
    search: &Dense<'_>,
    hidden: &Lines,
) -> Option<usize> {
    let last = file.len().checked_sub(search.len())?;
    let breaks: Vec<usize> = if hidden.is_empty() {
        Vec::new()
    } else {
        file.text.match_indices('\n').map(|(at, _)| at).collect()
    };
    let line = |from: usize| breaks.partition_point(|&at| at < file.start(from)) + 1;
    let mut found =
        (0..=last).filter(|&from| file.holds(from, search) && !hidden.contains(&line(from)));
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// The same edit for code whose spacing changed. `None` when the code is not there exactly once.
pub fn respace(
    mutant: &Mutant,
    text: &str,
    hidden: &Lines,
) -> Option<Mutant> {
    if !plan::is_gone(mutant, text, hidden) {
        return None;
    }
    let (old, new, file) = (
        Dense::new(&mutant.search),
        Dense::new(&mutant.replace),
        Dense::new(text),
    );
    if old.len() == 0 {
        return None;
    }
    let (before, after) = shared(&old, &new);
    let from = find(&file, &old, hidden)?;
    let search = &text[file.start(from)..file.end(from + old.len() - 1)];
    let here = Dense::new(search);
    let replace = rebuild(&old, &new, &here, before, after);
    let respaced = Mutant {
        search: search.to_owned(),
        replace,
        ..mutant.clone()
    };
    // An edit of whitespace alone ends up here as an edit that changes nothing.
    plan::apply(&respaced, text, hidden).ok()?;
    Some(respaced)
}

/// How many characters both have in common at the start and at the end.
fn shared(
    old: &Dense<'_>,
    new: &Dense<'_>,
) -> (usize, usize) {
    let most = old.len().min(new.len());
    let before = (0..most).take_while(|&i| old.at(i) == new.at(i)).count();
    let after = (1..=most - before)
        .take_while(|&i| old.at(old.len() - i) == new.at(new.len() - i))
        .count();
    (before, after)
}

/// What both texts share keeps the spacing of the file. Only the changed part comes from the mutant.
fn rebuild(
    old: &Dense<'_>,
    new: &Dense<'_>,
    here: &Dense<'_>,
    before: usize,
    after: usize,
) -> String {
    let (old_end, new_end) = (old.len() - after, new.len() - after);
    let mut out = String::new();
    if before > 0 {
        out.push_str(&here.text[here.start(0)..here.end(before - 1)]);
    }
    let inside = before > 0 && after > 0;
    if before == new_end {
        // Characters were only taken out.
        if inside {
            out.push_str(removed(old, new, here, before, old_end));
        }
    } else {
        let middle = &new.text[new.start(before)..new.end(new_end - 1)];
        let (left, right) = if inside && before == old_end {
            inserted(old, new, here, before, new_end)
        } else if before == old_end {
            // New characters at one end of the text.
            (
                if before > 0 { new.gap(before) } else { "" },
                if after > 0 { new.gap(new_end) } else { "" },
            )
        } else {
            let pick = |o: usize, n: usize| {
                if old.gap(o) == new.gap(n) {
                    here.gap(o)
                } else {
                    new.gap(n)
                }
            };
            (
                if before > 0 { pick(before, before) } else { "" },
                if after > 0 {
                    pick(old_end, new_end)
                } else {
                    ""
                },
            )
        };
        out.extend([left, middle, right]);
    }
    if after > 0 {
        out.push_str(&here.text[here.start(old_end)..here.end(here.len() - 1)]);
    }
    out
}

/// The spacing on both sides of new characters between two old ones. The side that the mutant left alone keeps the
/// spacing of the file.
fn inserted<'a>(
    old: &Dense<'a>,
    new: &Dense<'a>,
    here: &Dense<'a>,
    before: usize,
    new_end: usize,
) -> (&'a str, &'a str) {
    let (was, gap) = (old.gap(before), here.gap(before));
    let (left, right) = (new.gap(before), new.gap(new_end));
    // `x` to `x+1` in `f(x )` belongs to `x`.
    let continues = is_word(old.at(before - 1)) && !is_word(old.at(before));
    match (left == was, right == was) {
        (true, true) if continues => (left, gap),
        (true, _) => (gap, right),
        (false, true) => (left, gap),
        (false, false) if left.is_empty() => (left, wider(gap, right)),
        (false, false) => (wider(gap, left), right),
    }
}

/// The spacing of the file, unless the mutant needs a line break that is not there.
fn wider<'a>(
    here: &'a str,
    wanted: &'a str,
) -> &'a str {
    if here.is_empty() || wanted.contains('\n') && !here.contains('\n') {
        wanted
    } else {
        here
    }
}

fn removed<'a>(
    old: &Dense<'a>,
    new: &Dense<'a>,
    here: &Dense<'a>,
    before: usize,
    old_end: usize,
) -> &'a str {
    let left = new.gap(before);
    if left == old.gap(before) {
        here.gap(before)
    } else if left == old.gap(old_end) {
        here.gap(old_end)
    } else {
        left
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
            rationale: "r".into(),
        }
    }

    fn again(
        search: &str,
        replace: &str,
        text: &str,
    ) -> Option<String> {
        let mutant = respace(&edit(search, replace), text, &Lines::new())?;
        assert_eq!(mutant.rationale, "r");
        plan::apply(&mutant, text, &Lines::new()).ok().map(|m| m.0)
    }

    #[test]
    fn the_edit_follows_the_new_spacing() {
        for (search, replace, text, wanted) in [
            ("x < 50", "x <= 50", "if x<50 {", "if x<=50 {"),
            (
                "    a(1);\n",
                "    a(1);\nb();\n",
                "f {\n  a( 1);\n}\n",
                "f {\n  a( 1);\nb();\n}\n",
            ),
            ("  a(1)", "b  a(1)", "x a( 1) y", "x b  a( 1) y"),
            ("  a(1) ", "c(2)", "x a( 1) y", "x c(2) y"),
            ("x<50", "x>50", "if x < 50 {", "if x > 50 {"),
            ("a(b, c)", "a(b)", "a( b,\n  c )", "a( b)"),
            ("a(b, c)", "a(c)", "a(b,c)", "a(c)"),
            ("a + b + c", "a + c", "a+b+c", "a+c"),
            ("a+b+c", "a  c", "a + b + c", "a  c"),
            ("f(x)", "f(!x)", "f( x )", "f( !x )"),
            ("f(x)", "f(x + 1)", "f(x )", "f(x + 1 )"),
            ("f(x)", "f(x+1)", "f(x )", "f(x+1 )"),
            ("f(x)", "f( x )!", "f(x )", "f(x )!"),
            ("f(x)", "!f(x)", "f( x)", "!f( x)"),
            ("f(x)", "f(x); g()", "f( x)", "f( x); g()"),
            ("a; b;", "a;\nb;\nc;", "a;b;", "a;b;\nc;"),
            ("a; c;", "a;\nb;\nc;", "a;c;", "a;\nb;\nc;"),
            ("a;c;", "a; b; c;", "a;\n  c;", "a;\n  b; c;"),
            ("a; c;", "a;b;  c;", "a;   c;", "a;b;   c;"),
            ("a; c;", "a;  b;c;", "a;   c;", "a;   b;c;"),
            ("-lt 3", "-lt 03", "  -lt  3", "  -lt  03"),
            ("a; c;", "a; b; c;", "a;\n  c;", "a;\n  b; c;"),
            ("a; b; c;", "a; c;", "a;\nb;\nc;", "a;\nc;"),
            ("a;\nb;", "b;", "a;\n    b;", "b;"),
            ("a;\nb;", "a;", "a;\n    b;", "a;"),
            ("a; b;", "", "a;b;c;", "c;"),
            ("a + b", "a\n- b", "a+b", "a\n-b"),
            ("if ok {", "if !ok {", "if  ok{", "if  !ok{"),
            ("é < ü", "é > ü", "é<ü", "é>ü"),
            ("a;\nb;", "a;\nc;", "a;\r\n  b;\r\n", "a;\r\n  c;\r\n"),
        ] {
            assert_eq!(
                again(search, replace, text).as_deref(),
                Some(wanted),
                "{search:?} -> {replace:?} in {text:?}"
            );
        }
    }

    #[test]
    fn other_or_unclear_code_is_left_alone() {
        for (search, replace, text) in [
            // It fits as it is, or more than once.
            ("x < 5", "x > 5", "x < 5"),
            ("x < 5", "x > 5", "x<5; x <5"),
            ("x < 5", "x > 5", "x < 6"),
            ("x < 5", "x > 5", "x"),
            ("in put", "in get", "input"),
            ("input", "inget", "in put"),
            ("a_b c", "a_b d", "a_bc"),
            ("a b", "a  b", "a   b"),
            ("a + b", "a+b", "a  +  b"),
            (" ", "x", "y"),
            ("a", "a", "b"),
        ] {
            let found = respace(&edit(search, replace), text, &Lines::new());
            assert_eq!(found, None, "{search:?} in {text:?}");
        }
    }

    #[test]
    fn a_copy_in_hidden_lines_does_not_count() {
        let mutant = edit("x < 5", "x > 5");
        let text = "x<5\nx <5\n";
        let found = respace(&mutant, text, &Lines::from([2])).unwrap();
        assert_eq!(
            (found.search.as_str(), found.replace.as_str()),
            ("x<5", "x>5")
        );
        assert_eq!(respace(&mutant, text, &Lines::from([1, 2])), None);
        // Exact copies in hidden lines do not count either.
        for text in ["x<5\nx < 5\n", "x<5\nx < 5\nx < 5\n"] {
            let found = respace(&mutant, text, &Lines::from([2, 3])).unwrap();
            assert_eq!(found.search, "x<5");
        }
        let text = "x<5\nx < 5\nx < 5\n";
        assert_eq!(respace(&mutant, text, &Lines::from([1])), None);
    }

    proptest! {
        #[test]
        fn no_input_breaks_it(
            search in "[ab( ;\né]{0,12}", replace in "[ab( ;\né]{0,12}", text in "[ab( ;\né]{0,30}",
        ) {
            if let Some(mutant) = respace(&edit(&search, &replace), &text, &Lines::new()) {
                prop_assert!(plan::apply(&mutant, &text, &Lines::new()).is_ok());
            }
        }

        #[test]
        fn any_spacing_gives_the_same_characters(
            gaps in prop::collection::vec("[ \t\n]{0,3}", 4),
            (replace, wanted) in prop::sample::select(vec![
                ("a(b, c)", "a(b,c)"),
                ("a(b + c, d)", "a(b+c,d)"),
                ("a(c, d)", "a(c,d)"),
                ("a(b, d, e)", "a(b,d,e)"),
                ("a(d)", "a(d)"),
                ("a(!b, d)", "a(!b,d)"),
                ("!a(b, d)", "!a(b,d)"),
                ("z(b, d)", "z(b,d)"),
                ("a(b, d);", "a(b,d);"),
            ]),
        ) {
            let text = format!("a{}({}b{},{}d)", gaps[0], gaps[1], gaps[2], gaps[3]);
            prop_assume!(text != "a(b, d)");
            let out = again("a(b, d)", replace, &text).unwrap();
            let dense: String = out.chars().filter(|c| !c.is_whitespace()).collect();
            prop_assert_eq!(dense, wanted);
        }
    }
}
