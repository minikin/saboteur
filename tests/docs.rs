//! The documentation must match the program: links, commands, options and the example.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use regex::Regex;

const BIN: &str = env!("CARGO_BIN_EXE_saboteur");
const GUIDE: &str = "docs/agent-guide.md";

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(name: &str) -> String {
    fs::read_to_string(root().join(name)).unwrap()
}

fn pages() -> Vec<String> {
    let docs = fs::read_dir(root().join("docs")).unwrap();
    let docs = docs.map(|e| format!("docs/{}", e.unwrap().file_name().to_str().unwrap()));
    ["README.md", "AGENTS.md", "CONTRIBUTING.md", "llms.txt"]
        .map(str::to_owned)
        .into_iter()
        .chain(docs)
        .collect()
}

fn help(args: &[&str]) -> String {
    let out = Command::new(BIN).args(args).arg("--help").output().unwrap();
    assert!(out.status.success(), "{args:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// The code blocks of a page with their language.
fn blocks(text: &str) -> Vec<(String, String)> {
    Regex::new(r"(?ms)^```(\w+)\n(.*?)^```$")
        .unwrap()
        .captures_iter(text)
        .map(|c| (c[1].to_owned(), c[2].to_owned()))
        .collect()
}

fn block(
    language: &str,
    start: &str,
) -> String {
    let found = blocks(&read(GUIDE));
    let mut found = found
        .into_iter()
        .filter(|(l, text)| l == language && text.starts_with(start));
    let (_, text) = found.next().unwrap();
    assert!(found.next().is_none(), "two blocks start with {start}");
    text
}

/// GitHub's anchor for each heading.
fn anchors(text: &str) -> BTreeSet<String> {
    let prose = Regex::new(r"(?ms)^```.*?^```$").unwrap();
    prose
        .replace_all(text, "")
        .lines()
        .filter(|l| l.starts_with('#'))
        .map(|l| {
            l.trim_start_matches('#')
                .trim()
                .to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric() || " -_".contains(*c))
                .map(|c| if c == ' ' { '-' } else { c })
                .collect()
        })
        .collect()
}

/// The file in this repository that a link points to, or `None` for another site.
fn local(
    page: &str,
    link: &str,
) -> Option<PathBuf> {
    let own = Regex::new(
        r"^https://(?:github\.com/minikin/saboteur/(?:blob|tree)|raw\.githubusercontent\.com/minikin/saboteur)/main/(.*)$",
    )
    .unwrap();
    if let Some(found) = own.captures(link) {
        return Some(root().join(&found[1]));
    }
    if link.contains("://") {
        return None;
    }
    if link.is_empty() {
        return Some(root().join(page));
    }
    Some(root().join(page).parent().unwrap().join(link))
}

#[test]
fn links_to_this_repository_work() {
    let markdown = Regex::new(r"\]\(([^)\s]+)\)").unwrap();
    let html = Regex::new(r#"(?:href|src|srcset)="([^"]+)""#).unwrap();
    let bare = Regex::new(r#"https://raw\.githubusercontent\.com/[^\s)"]+"#).unwrap();
    let mut checked = 0;
    for page in pages() {
        let text = read(&page);
        let links = markdown
            .captures_iter(&text)
            .chain(html.captures_iter(&text))
            .map(|c| c.get(1).unwrap().as_str())
            .chain(bare.find_iter(&text).map(|m| m.as_str()));
        for link in links {
            let (path, anchor) = link.split_once('#').unwrap_or((link, ""));
            let Some(target) = local(&page, path) else {
                continue;
            };
            checked += 1;
            assert!(target.exists(), "{page}: {link}");
            assert!(
                anchor.is_empty()
                    || anchors(&fs::read_to_string(&target).unwrap()).contains(anchor),
                "{page}: no heading for {link}"
            );
        }
    }
    assert!(checked > 30, "only {checked} links were found");
}

#[test]
fn commands_and_options_in_the_documentation_exist() {
    let top = help(&[]);
    let call = Regex::new(r"(?m)(?:^\s*|`)saboteur ([^`\n]+)").unwrap();
    let option = Regex::new(r"--[a-z][a-z-]*").unwrap();
    let mut seen = BTreeSet::new();
    for page in pages() {
        for found in call.captures_iter(&read(&page)) {
            let line = &found[1];
            let name = line.split_whitespace().next().unwrap();
            let known = if name.starts_with('-') {
                top.clone()
            } else {
                assert!(top.contains(&format!("\n  {name} ")), "{page}: {line}");
                seen.insert(name.to_owned());
                help(&[name])
            };
            for flag in option.find_iter(line) {
                assert!(
                    known.contains(&format!("{} ", flag.as_str()))
                        || known.contains(&format!("{}\n", flag.as_str())),
                    "{page}: {line}"
                );
            }
        }
    }
    assert_eq!(
        seen,
        ["advise", "baseline", "check", "guide"]
            .map(str::to_owned)
            .into()
    );
}

#[test]
fn the_guide_command_prints_the_guide() {
    let out = Command::new(BIN).arg("guide").output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap(), read(GUIDE));
}

#[test]
fn a_reader_that_stops_early_is_not_an_error() {
    let mut child = Command::new(BIN)
        .arg("guide")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!((out.status.code(), out.stderr), (Some(0), Vec::new()));
}

#[cfg(target_os = "linux")]
#[test]
fn a_guide_that_cannot_be_printed_is_an_error() {
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let out = Command::new(BIN)
        .arg("guide")
        .stdout(full)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot print the guide"));
}

#[test]
fn the_guide_is_short_and_repeats_the_example_files_exactly() {
    assert!(read(GUIDE).split_whitespace().count() < 2500);
    assert_eq!(block("toml", "schema"), read("examples/python.toml"));
    // The Rust part leaves out some comments and what it shares with Python.
    let rust: toml::Table = block("toml", "ignore").parse().unwrap();
    let mut example: toml::Table = read("examples/rust.toml").parse().unwrap();
    for shared in ["schema", "generator"] {
        assert!(example.remove(shared).is_some(), "{shared}");
    }
    assert_eq!(rust, example);
    assert_eq!(
        block("sh", "#!/bin/sh\n# Generator"),
        read("examples/saboteur-claude")
    );
}

#[test]
fn the_example_in_the_guide_prints_what_the_guide_says() {
    let dir = tempfile::tempdir().unwrap();
    let bin = Path::new(BIN).parent().unwrap().display();
    let path = format!("{bin}:{}", std::env::var("PATH").unwrap());
    let out = Command::new("sh")
        .args(["-c", &block("sh", "set -eu")])
        .env("PATH", path)
        .env("TMPDIR", dir.path())
        .output()
        .unwrap();
    // Only the hash of the base and the folder of the report differ from run to run.
    let folder = regex::escape(dir.path().to_str().unwrap());
    let report = Regex::new(&format!(r"(?m)^Report: {folder}/[^/\n]+/report\.json$")).unwrap();
    let printed = String::from_utf8(out.stdout).unwrap();
    let printed = report.replace_all(&printed, "Report: /tmp/demo/report.json");
    let hash = Regex::new("--base [0-9a-f]{40}").unwrap();
    let printed = hash.replace_all(&printed, "--base <hash>");
    let survivor = blocks(&read("README.md"))
        .into_iter()
        .find(|(_, text)| text.starts_with("SURVIVORS:"));
    assert!(printed.starts_with(&survivor.unwrap().1), "{printed}");
    assert_eq!(
        printed,
        block("text", "SURVIVORS:"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success());
}

#[test]
fn benchmark_tables_match_the_recorded_results() {
    let out = Command::new("python3")
        .arg(root().join("scripts/bench/table.py"))
        .arg("--check")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
