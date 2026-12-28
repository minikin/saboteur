//! Which parts of the test code `advise` shows to the generator.

use std::collections::{BTreeMap, BTreeSet};

use crate::lines::split;
use crate::report::TestsShown;

/// A cut is made at the first empty line after this many lines, so most tests stay in one piece.
const PIECE_LINES: usize = 40;
const LONGEST_PIECE: usize = 2 * PIECE_LINES;
const CUT: &str = "[some tests are left out here]\n";

pub struct TestFile {
    pub path: String,
    pub text: String,
}

struct Piece<'a> {
    file: usize,
    text: &'a str,
    words: BTreeSet<String>,
}

fn words(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for token in text.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if token.len() > 2 {
            out.insert(token.to_ascii_lowercase());
            add_subwords(token, &mut out);
        }
    }
    out
}

fn add_subwords(
    token: &str,
    out: &mut BTreeSet<String>,
) {
    for part in token.split('_') {
        let mut start = 0;
        for (prev, pair) in part.as_bytes().windows(2).enumerate() {
            if pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase() {
                let boundary = prev + 1;
                if boundary - start > 2 {
                    out.insert(part[start..boundary].to_ascii_lowercase());
                }
                start = boundary;
            }
        }
        if part.len() - start > 2 {
            out.insert(part[start..].to_ascii_lowercase());
        }
    }
}

fn pieces(files: &[TestFile]) -> Vec<Piece<'_>> {
    let mut all = Vec::new();
    for (file, TestFile { text, .. }) in files.iter().enumerate() {
        let (mut start, mut end, mut count) = (0, 0, 0);
        let mut close = |start: usize, end: usize| {
            let text = &text[start..end];
            if !text.trim().is_empty() {
                let words = words(text);
                all.push(Piece { file, text, words });
            }
        };
        for line in split(text) {
            end += line.len();
            count += 1;
            if count >= LONGEST_PIECE || (count >= PIECE_LINES && line.trim().is_empty()) {
                close(start, end);
                (start, count) = (end, 0);
            }
        }
        close(start, end);
    }
    all
}

/// Everything when it fits. Otherwise the pieces that share the rarest words with the changed code.
pub fn pick(
    files: &[TestFile],
    changed: &str,
    cap: usize,
) -> (String, TestsShown) {
    let all = pieces(files);
    let mut seen_in: BTreeMap<&str, u32> = BTreeMap::new();
    for word in all.iter().flat_map(|piece| &piece.words) {
        *seen_in.entry(word).or_default() += 1;
    }
    let changed = words(changed);
    let score = |piece: &Piece<'_>| -> f64 {
        let weight = |word: &String| 1.0 / f64::from(seen_in[word.as_str()]);
        piece.words.intersection(&changed).map(weight).sum()
    };
    let mut ranked: Vec<(usize, f64)> = all.iter().map(score).enumerate().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut room = cap;
    let mut picked = BTreeSet::new();
    let mut opened = BTreeSet::new();
    for (index, _) in ranked {
        // One line can be added at the end of a piece, and one marker before and after it.
        let mut cost = all[index].text.len() + 1 + CUT.len();
        if !opened.contains(&all[index].file) {
            cost += header(&files[all[index].file]).len() + CUT.len();
        }
        if let Some(rest) = room.checked_sub(cost) {
            room = rest;
            picked.insert(index);
            opened.insert(all[index].file);
        }
    }
    show(files, &all, &picked)
}

fn header(file: &TestFile) -> String {
    format!("--- TEST FILE {} ---\n", file.path)
}

fn show(
    files: &[TestFile],
    all: &[Piece<'_>],
    picked: &BTreeSet<usize>,
) -> (String, TestsShown) {
    let mut text = String::new();
    let mut shown = TestsShown::default();
    for (file, test_file) in files.iter().enumerate() {
        let own: Vec<usize> = (0..all.len()).filter(|&i| all[i].file == file).collect();
        if own.is_empty() {
            continue;
        }
        let kept = own.iter().filter(|i| picked.contains(i)).count();
        let list = match kept {
            0 => &mut shown.left_out,
            _ if kept == own.len() => &mut shown.shown,
            _ => &mut shown.partly,
        };
        list.insert(test_file.path.clone());
        if kept == 0 {
            continue;
        }
        text.push_str(&header(test_file));
        let mut cut = false;
        for index in own {
            if !picked.contains(&index) {
                cut = true;
                continue;
            }
            if std::mem::take(&mut cut) {
                text.push_str(CUT);
            }
            text.push_str(all[index].text);
            if !text.ends_with('\n') {
                text.push('\n');
            }
        }
        if cut {
            text.push_str(CUT);
        }
    }
    (text, shown)
}

impl TestsShown {
    /// One run can send several requests. A file counts by the most that any of them showed.
    pub fn merge(
        &mut self,
        other: Self,
    ) {
        self.shown.extend(other.shown);
        self.partly.extend(other.partly);
        self.left_out.extend(other.left_out);
        self.partly.retain(|path| !self.shown.contains(path));
        self.left_out
            .retain(|path| !self.shown.contains(path) && !self.partly.contains(path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn file(
        path: &str,
        text: String,
    ) -> TestFile {
        TestFile {
            path: path.into(),
            text,
        }
    }

    fn long(word: &str) -> String {
        (0..3)
            .map(|part| {
                format!(
                    "{}\n",
                    format!("{word}_{part} filler\n").repeat(PIECE_LINES)
                )
            })
            .collect()
    }

    #[test]
    fn everything_is_shown_when_it_fits() {
        let files = [
            file("a", long("alpha")),
            file("b", "no newline at the end".into()),
        ];
        let (text, info) = pick(&files, "unrelated", 1 << 20);
        assert_eq!(info.shown.len(), 2);
        assert!(text.contains("alpha_2") && text.ends_with("no newline at the end\n"));
        assert!(!text.contains("left out"));
    }

    #[test]
    fn the_closest_pieces_win_when_room_is_short() {
        let files = [
            file("a", long("alpha")),
            file("b", long("beta")),
            file("c", long("gamma")),
        ];
        let piece = pieces(&files)[3].text.len() + 100;
        let (text, info) = pick(&files, "filler; beta_1(x)", piece);
        assert!(text.contains("beta_1") && !text.contains("beta_0") && !text.contains("beta_2"));
        assert_eq!(text.matches("left out here").count(), 2);
        assert_eq!(info.partly, BTreeSet::from(["b".to_owned()]));
        assert_eq!(info.left_out.len(), 2);
    }

    #[test]
    fn a_file_counts_by_the_most_that_was_shown() {
        let set = |names: &[&str]| names.iter().map(|&n| n.to_owned()).collect::<BTreeSet<_>>();
        let mut all = TestsShown {
            shown: set(&["a"]),
            partly: set(&["b"]),
            left_out: set(&["c", "d"]),
        };
        all.merge(TestsShown {
            shown: set(&["b"]),
            partly: set(&["a", "c"]),
            left_out: set(&["d", "e"]),
        });
        let wanted = TestsShown {
            shown: set(&["a", "b"]),
            partly: set(&["c"]),
            left_out: set(&["d", "e"]),
        };
        assert_eq!(all, wanted);
    }

    #[test]
    fn the_limit_counts_everything_and_empty_files_do_not_matter() {
        let mut files: Vec<_> = (0..300)
            .map(|i| file(&format!("tests/file_{i}.t"), format!("check {i}\n")))
            .collect();
        files.push(file("empty", "\n\n".into()));
        let (text, info) = pick(&files, "check", 1000);
        assert!(text.len() <= 1000 && text.len() > 300, "{}", text.len());
        assert_eq!(info.shown.len() + info.left_out.len(), 300);
    }

    #[test]
    fn one_rare_short_word_beats_two_common_ones() {
        let part = |words: &str| format!("{words}\n{}\n", "-\n".repeat(PIECE_LINES));
        let common = part("open close");
        let files = [file(
            "a",
            [&*common, &common, &common, &part("run")].concat(),
        )];
        let (text, _) = pick(&files, "open close run", common.len() + 100);
        assert!(text.contains("run") && !text.contains("open"), "{text}");
    }

    #[test]
    fn only_a_real_cut_is_marked() {
        let files = [file("a", long("alpha"))];
        let room = pieces(&files)[1].text.len() * 2 + 150;
        let (text, _) = pick(&files, "alpha_1 alpha_2", room);
        assert!(text.contains("alpha_1") && text.ends_with("alpha_2 filler\n\n"));
        assert_eq!(text.matches("left out here").count(), 1);
    }

    #[test]
    fn a_long_path_counts_too() {
        let files = [file(&"long/".repeat(100), "check\n".into())];
        let (text, info) = pick(&files, "check", 300);
        assert!(text.is_empty() && info.left_out.len() == 1, "{text}");
    }

    #[test]
    fn snake_case_and_camel_case_identifiers_share_their_subwords() {
        for spelling in [
            "shipping_fee",
            "test_shipping_fee",
            "shippingFee",
            "isShippingFee",
            "TestShippingFee",
            "shipping fee",
        ] {
            let found = words(spelling);
            assert!(found.contains("shipping") && found.contains("fee"));
        }
        assert!(!words("isShippingFee").contains("isshipping"));
        assert_eq!(
            words("alpha_1"),
            BTreeSet::from(["alpha".to_owned(), "alpha_1".to_owned()])
        );
        let files = [
            file("other.js", "testCheckoutTotal()\n".into()),
            file("shipping.go", "func TestShippingFee() {}\n".into()),
        ];
        let (text, info) = pick(&files, "fn shipping_fee() {}", 120);
        assert!(text.contains("TestShippingFee") && !text.contains("testCheckoutTotal"));
        assert_eq!(info.shown, BTreeSet::from(["shipping.go".to_owned()]));
    }

    proptest! {
        #[test]
        fn pieces_lose_nothing_and_the_limit_holds(
            blanks in prop::collection::vec(any::<bool>(), 0..400), cap in 0usize..3000,
        ) {
            let text: String = blanks.iter().enumerate()
                .map(|(i, blank)| if *blank { "\n".to_owned() } else { format!("line{i}\n") }).collect();
            let files = [file("a", text.clone())];
            let all = pieces(&files);
            let joined: String = all.iter().map(|p| p.text).collect();
            prop_assert_eq!(joined.replace('\n', ""), text.replace('\n', ""));
            prop_assert!(all.iter().all(|p| split(p.text).len() <= LONGEST_PIECE));
            let (shown, _) = pick(&files, "line7", cap);
            prop_assert!(shown.len() <= cap);
        }
    }
}
