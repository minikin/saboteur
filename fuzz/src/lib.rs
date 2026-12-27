//! The readers of saboteur, compiled from its own source files. The tool is a program without a library.

#[path = "../../src/config.rs"]
pub mod config;
#[path = "../../src/evidence.rs"]
pub mod evidence;
#[path = "../../src/exec.rs"]
pub mod exec;
#[path = "../../src/junit.rs"]
pub mod junit;
#[path = "../../src/lines.rs"]
pub mod lines;
#[path = "../../src/plan.rs"]
pub mod plan;
#[path = "../../src/repo.rs"]
pub mod repo;
#[path = "../../src/rust_lang.rs"]
pub mod rust_lang;
#[path = "../../src/stop.rs"]
pub mod stop;

/// Turn bytes into short lines that often repeat, because equal lines are what makes a diff hard.
pub fn text(bytes: &[u8]) -> String {
    const LINES: [&str; 12] = [
        "a\n",
        "b\n",
        "c\n",
        "\n",
        "  \n",
        "}\n",
        "a\r\n",
        "\r\n",
        "a\rb\n",
        "\u{e9}\u{2028}\u{c}\n",
        "a",
        "aa",
    ];
    bytes
        .iter()
        .map(|byte| LINES[usize::from(*byte) % LINES.len()])
        .collect()
}

/// Line numbers, mostly small, because the texts are short.
pub fn numbers(bytes: &[u8]) -> lines::Lines {
    bytes.iter().map(|byte| usize::from(byte % 32)).collect()
}

/// True when `part` can be made from `whole` by leaving lines out.
pub fn is_subsequence<'a>(
    part: impl IntoIterator<Item = &'a str>,
    whole: &[&'a str],
) -> bool {
    let mut rest = whole.iter();
    part.into_iter()
        .all(|line| rest.any(|other| *other == line))
}
