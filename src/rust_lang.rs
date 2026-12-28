//! What the tool knows about Rust: test-only items, tokens without comments, and how a file maps to a Cargo target.

use std::env::var_os;
use std::fs::read_to_string;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::LazyLock;

use proc_macro2::{Spacing, TokenStream, TokenTree};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Attribute, ImplItem, Item, Meta, Token};

use crate::lines::{Lines, split};

/// Lines that belong only to test items. An item that shares a line with other code is not excluded.
pub fn test_lines(source: &str) -> Result<Lines, String> {
    let file = syn::parse_file(source).map_err(|e| format!("not valid Rust: {e}"))?;
    let mut finder = Finder {
        source: split(source),
        lines: Lines::new(),
    };
    finder.visit_file(&file);
    Ok(finder.lines)
}

/// The lines that begin inside a string. An empty line among them is part of the program.
pub fn text_lines(source: &str) -> Result<Lines, String> {
    fn collect(
        tokens: TokenStream,
        lines: &mut Lines,
    ) {
        for token in tokens {
            match token {
                TokenTree::Group(group) => collect(group.stream(), lines),
                other => lines.extend(other.span().start().line + 1..=other.span().end().line),
            }
        }
    }
    let tokens = TokenStream::from_str(source).map_err(|e| format!("not valid Rust: {e}"))?;
    let mut lines = Lines::new();
    collect(tokens, &mut lines);
    Ok(lines)
}

/// The rest of a line after an item. A comment that goes on in the next line is not empty, because without its first line
/// the other ones would mean something else.
fn has_no_code(text: &str) -> bool {
    let is_empty = |text: &str| TokenStream::from_str(text).is_ok_and(|tokens| tokens.is_empty());
    text.trim_start().starts_with("//") || is_empty(text)
}

struct Finder<'s> {
    source: Vec<&'s str>,
    lines: Lines,
}

impl Finder<'_> {
    fn exclude(
        &mut self,
        item: &impl Spanned,
    ) {
        let (start, end) = (item.span().start(), item.span().end());
        let before = self
            .source
            .get(start.line - 1)
            .map(|l| l.chars().take(start.column).collect::<String>());
        let after = self
            .source
            .get(end.line - 1)
            .map(|l| l.chars().skip(end.column).collect::<String>());
        if before.is_some_and(|text| text.trim().is_empty())
            && after.is_some_and(|text| has_no_code(&text))
        {
            self.lines.extend(start.line..=end.line);
        }
    }
}

impl<'ast> Visit<'ast> for Finder<'_> {
    fn visit_item(
        &mut self,
        item: &'ast Item,
    ) {
        if attributes(item).iter().any(is_test_only) {
            self.exclude(item);
        } else {
            visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(
        &mut self,
        item: &'ast ImplItem,
    ) {
        match item {
            ImplItem::Fn(method) if method.attrs.iter().any(is_test_only) => self.exclude(item),
            _ => visit::visit_impl_item(self, item),
        }
    }
}

fn attributes(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(i) => &i.attrs,
        Item::Enum(i) => &i.attrs,
        Item::Fn(i) => &i.attrs,
        Item::Impl(i) => &i.attrs,
        Item::Macro(i) => &i.attrs,
        Item::Mod(i) => &i.attrs,
        Item::Static(i) => &i.attrs,
        Item::Struct(i) => &i.attrs,
        Item::Trait(i) => &i.attrs,
        Item::Type(i) => &i.attrs,
        Item::Use(i) => &i.attrs,
        // Rare as test helpers. Missing one only asks for a mutant that nobody needs.
        _ => &[],
    }
}

fn is_test_only(attribute: &Attribute) -> bool {
    let path = attribute.path();
    if path.is_ident("cfg") {
        return attribute
            .parse_args::<Meta>()
            .is_ok_and(|condition| implies_test(&condition));
    }
    path.segments
        .last()
        .is_some_and(|segment| segment.ident == "test")
}

fn implies_test(condition: &Meta) -> bool {
    let Meta::List(list) = condition else {
        return matches!(condition, Meta::Path(path) if path.is_ident("test"));
    };
    let Ok(parts) = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated) else {
        return false;
    };
    if list.path.is_ident("all") {
        parts.iter().any(implies_test)
    } else {
        list.path.is_ident("any") && !parts.is_empty() && parts.iter().all(implies_test)
    }
}

/// The names of the failed tests in the output of `cargo nextest` or `cargo test`, each with its test program, because two
/// programs can have a test of the same name.
pub fn failed_tests(output: &str) -> Vec<String> {
    let nextest = failed_in_nextest(output);
    if nextest.is_empty() {
        failed_in_cargo_test(output)
    } else {
        nextest
    }
}

/// Extract the test path without the binary/file prefix for runner filters such as `cargo nextest -E 'test(={test})'`.
/// Returns `None` for empty strings or doctest/should-panic labels containing `" - "`.
pub fn narrow_test_name(failed: &str) -> Option<&str> {
    if failed.is_empty() || failed.contains(" - ") {
        return None;
    }
    let name = failed.rsplit_once(' ').map_or(failed, |(_, name)| name);
    (!name.is_empty()).then_some(name)
}

/// The summary has one line for each test that failed in the end: `FAIL [   0.005s] (1/3) shop::api tests::timeout`.
fn failed_in_nextest(output: &str) -> Vec<String> {
    let name = |line: &str| {
        let (state, rest) = line.trim().split_once(" [")?;
        let failed = ["FAIL", "SIG", "ABORT", "TIMEOUT", "TMT"]
            .iter()
            .any(|word| state.contains(word));
        let name = rest.split_once("] ")?.1;
        let name = match name.strip_prefix('(') {
            Some(count) => count.split_once(") ")?.1,
            None => name,
        };
        failed.then(|| name.to_owned())
    };
    let summary = output
        .rsplit_once(" Summary [")
        .map_or("", |(_, summary)| summary);
    summary.lines().skip(1).filter_map(name).collect()
}

/// Standard output has the tests and standard error the programs, both in the same order:
/// `Running unittests src/lib.rs (target/debug/deps/shop-ccd5514ba7ba7e0a)`.
fn failed_in_cargo_test(output: &str) -> Vec<String> {
    let program = |line: &str| {
        let line = line.trim();
        if let Some(library) = line.strip_prefix("Doc-tests ") {
            return Some(library.to_owned());
        }
        let (source, path) = line.strip_prefix("Running ")?.split_once(" (")?;
        let (name, _hash) = path.rsplit(['/', '\\']).next()?.rsplit_once('-')?;
        Some(format!(
            "{name} {}",
            source.trim_start_matches("unittests ")
        ))
    };
    let programs: Vec<String> = output.lines().filter_map(program).collect();
    let mut started = 0_usize;
    let mut failed = Vec::new();
    for line in output.lines().map(str::trim) {
        if line.starts_with("running ") && (line.ends_with(" test") || line.ends_with(" tests")) {
            started += 1;
        }
        let name = line
            .strip_prefix("test ")
            .and_then(|name| name.strip_suffix(" ... FAILED"));
        if let Some(name) = name {
            let program = started.checked_sub(1).and_then(|index| programs.get(index));
            failed.push(program.map_or_else(|| name.to_owned(), |p| format!("{p} {name}")));
        }
    }
    failed
}

static CARGO_HOME_CONFIG: LazyLock<Option<toml::Table>> = LazyLock::new(|| {
    let home = var_os("CARGO_HOME").map(PathBuf::from);
    let home = home.or_else(|| Some(Path::new(&var_os("HOME")?).join(".cargo")))?;
    read_cargo_config(&home)
});

fn read_cargo_config(cargo_dir: &Path) -> Option<toml::Table> {
    let text = ["config.toml", "config"]
        .iter()
        .find_map(|name| read_to_string(cargo_dir.join(name)).ok())?;
    text.parse().ok()
}

fn leaves_clone(path: &Path) -> bool {
    path.is_absolute() || path.components().any(|part| part == Component::ParentDir)
}

/// Does the user send the builds of all projects to one folder? `key` is a setting in `[build]` of Cargo's config. A
/// relative path without `..` in a variable stays inside the clone.
pub fn is_shared_by_user(key: &str) -> bool {
    let variable = key.replace('-', "_").to_uppercase();
    let mut names = vec![format!("CARGO_BUILD_{variable}")];
    if key == "target-dir" {
        names.push("CARGO_TARGET_DIR".to_owned());
    }
    let env_leaves = |name: &String| var_os(name).is_some_and(|dir| leaves_clone(Path::new(&dir)));
    let in_home = CARGO_HOME_CONFIG
        .as_ref()
        .and_then(|config| config.get("build"))
        .is_some_and(|build| build.get(key).is_some());
    names.iter().any(env_leaves) || in_home
}

fn config_leaves_clone(
    cargo_dir: &Path,
    key: &str,
) -> bool {
    let config = read_cargo_config(cargo_dir);
    let value = config
        .as_ref()
        .and_then(|table| table.get("build")?.get(key)?.as_str());
    value.is_some_and(|dir| leaves_clone(Path::new(dir)))
}

/// Does Cargo place `key` outside `clone_root`, either through user settings or through `.cargo/config[.toml]` in or
/// above the clone?
pub fn is_shared_in_clone(
    clone_root: &Path,
    key: &str,
) -> bool {
    let in_clone = |dir: &Path| config_leaves_clone(&dir.join(".cargo"), key);
    is_shared_by_user(key) || clone_root.ancestors().any(in_clone)
}

/// The tokens of the code that runs outside tests. Comments, doc comments, spacing and test items are gone.
pub fn runtime_tokens(source: &str) -> Result<String, String> {
    runtime_tokens_without(source, &test_lines(source)?)
}

/// The tokens of `source` without comments, doc comments, spacing or `excluded` lines.
pub fn runtime_tokens_without(
    source: &str,
    excluded: &Lines,
) -> Result<String, String> {
    let kept: String = split(source)
        .iter()
        .enumerate()
        .map(|(index, line)| {
            if excluded.contains(&(index + 1)) {
                "\n"
            } else {
                line
            }
        })
        .collect();
    let stream = TokenStream::from_str(&kept).map_err(|e| format!("not valid Rust: {e}"))?;
    let mut out = String::new();
    write_tokens(stream, &mut out);
    Ok(out)
}

fn write_tokens(
    stream: TokenStream,
    out: &mut String,
) {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    let mut index = 0;
    while let Some(token) = tokens.get(index) {
        if let Some(length) = doc_attribute(&tokens[index..]) {
            index += length;
            continue;
        }
        match token {
            TokenTree::Group(group) => {
                // The separator that follows the last token also ends the group.
                out.push_str(&format!("{:?}<", group.delimiter()));
                write_tokens(group.stream(), out);
            },
            other => out.push_str(&other.to_string()),
        }
        index += 1;
        // `& &` takes a reference where `&&` stops early, so signs that touch stay together.
        let touches = matches!(token, TokenTree::Punct(p) if p.spacing() == Spacing::Joint);
        if !touches {
            out.push('\u{1f}');
        }
    }
}

/// `#[doc = "..."]` or `#![doc = "..."]`, which is what a doc comment becomes.
fn doc_attribute(tokens: &[TokenTree]) -> Option<usize> {
    let is = |index: usize, wanted: char| matches!(tokens.get(index), Some(TokenTree::Punct(p)) if p.as_char() == wanted);
    if !is(0, '#') {
        return None;
    }
    let at = if is(1, '!') { 2 } else { 1 };
    let Some(TokenTree::Group(group)) = tokens.get(at) else {
        return None;
    };
    let mut inner = group.stream().into_iter();
    let doc = matches!(inner.next(), Some(TokenTree::Ident(name)) if name == "doc");
    (doc && matches!(inner.next(), Some(TokenTree::Punct(p)) if p.as_char() == '='))
        .then_some(at + 1)
}

#[derive(Clone)]
pub struct CargoFacts {
    /// The package as Cargo's `-p` takes it. It holds the path, because a dependency can have the same name.
    pub package: String,
    /// The Cargo flag that builds this file: `--lib` or `--bins`.
    pub target_flag: &'static str,
    /// The module path as test names spell it. `None` at the crate root.
    pub module: Option<String>,
}

pub fn cargo_facts(
    root: &Path,
    rel_file: &str,
) -> Result<CargoFacts, String> {
    let file = root.join(rel_file);
    for dir in file
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
    {
        let Ok(text) = std::fs::read_to_string(dir.join("Cargo.toml")) else {
            continue;
        };
        let manifest: toml::Table = text
            .parse()
            .map_err(|e| format!("{}: {e}", dir.join("Cargo.toml").display()))?;
        let Some(package) = manifest
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(|n| n.as_str())
        else {
            continue;
        };
        let inside = file.strip_prefix(dir).unwrap_or(&file);
        let binary = inside == Path::new("src/main.rs") || inside.starts_with("src/bin");
        let library = dir.join("src/lib.rs").is_file() || manifest.contains_key("lib");
        return Ok(CargoFacts {
            package: package_spec(dir, package)?,
            target_flag: if library && !binary {
                "--lib"
            } else {
                "--bins"
            },
            module: if binary { None } else { module_path(inside) },
        });
    }
    Err(format!("no Cargo package contains {rel_file}"))
}

fn package_spec(
    dir: &Path,
    name: &str,
) -> Result<String, String> {
    // Cargo compares real paths, and the cache folder can be behind a link.
    let dir = std::fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut spec = "file://".to_owned();
    for byte in dir.as_os_str().as_bytes() {
        if byte.is_ascii_graphic() && !b"\"#%<>?\\`{}".contains(byte) {
            spec.push(char::from(*byte));
        } else {
            spec.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(format!("{spec}#{name}"))
}

fn module_path(inside: &Path) -> Option<String> {
    let inner = inside.strip_prefix("src").ok()?.with_extension("");
    let mut parts: Vec<_> = inner
        .iter()
        .map(|part| part.to_string_lossy().into_owned())
        .collect();
    if parts.last().is_some_and(|last| last == "mod") || parts == ["lib"] {
        parts.pop();
    }
    (!parts.is_empty()).then(|| parts.join("::"))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_comment_beside_a_test_module_is_no_code() {
        for (before, after, hidden) in [
            ("", " /* tests */", true),
            ("/* tests */ ", "// tests", false),
            ("", " /* goes\non */", false),
            ("", " /* a */ fn b() {}", false),
            ("fn a() {} /* b */ ", "", false),
        ] {
            let source = format!("{before}#[cfg(test)]\nmod t {{\n}}{after}\n");
            let lines = test_lines(&source).unwrap();
            assert_eq!(lines == Lines::from([1, 2, 3]), hidden, "{source}");
        }
    }

    #[test]
    fn only_lines_that_begin_inside_a_string_belong_to_it() {
        let source = "const A: &str = \"a\n\nb\";\n\nfn b() {\n    c!(r#\"\n\"#);\n}\n";
        assert_eq!(text_lines(source).unwrap(), Lines::from([2, 3, 7]));
    }

    #[test]
    fn failed_tests_are_read_from_the_output() {
        let output = "running 3 tests\n\x20   test a::b ... FAILED\ntest c - should panic ... FAILED\ntest d ... ok\n\
                      test result: FAILED. 1 passed; 2 failed\nmy test e ... FAILED\n";
        assert_eq!(failed_tests(output), ["a::b", "c - should panic"]);
        let output = "\nrunning 1 test\ntest t::x ... FAILED\n\nrunning 0 tests\n\nrunning 2 tests\ntest t::x ... FAILED\n\
                      \nrunning 1 test\ntest src/lib.rs - x (line 1) ... FAILED\n\
                      \x20    Running unittests src/lib.rs (/t/debug/deps/a_b-ccd5514ba7ba7e0a)\n\
                      \x20    Running tests/it.rs (target/debug/deps/it-1c05537b81fb3909)\n\
                      \x20    Running unittests src/lib.rs (target/debug/deps/b-b330f3dc66b5b7aa)\n   Doc-tests b\n";
        assert_eq!(
            failed_tests(output),
            [
                "a_b src/lib.rs t::x",
                "b src/lib.rs t::x",
                "b src/lib.rs - x (line 1)"
            ]
        );
        let output = "   TRY 1 FAIL [   0.005s] (1/9) a t::flaky\n        FAIL [   0.005s] (1/9) a t::x\n\
                      \x20   test t::x ... FAILED\n     Summary [   0.006s] 9 tests run: 4 passed, 5 failed, 0 skipped\n\
                      \x20 FLAKY 2/3 [   0.005s] (1/9) a t::flaky\n        FAIL [   0.005s] (2/9) a::it t::x\n\
                      \x20 TRY 3 FAIL [   0.005s] b t::x\n     SIGABRT [   0.005s] (4/9) b t::y\n\
                      \x20    TIMEOUT [   1.005s] (5/9) b t::z\nerror: test run failed\n";
        assert_eq!(
            failed_tests(output),
            ["a::it t::x", "b t::x", "b t::y", "b t::z"]
        );
    }

    #[test]
    fn production_code_after_a_test_item_stays_in_scope() {
        let source =
            "fn a() {}\n#[cfg(test)]\nfn helper() {\n}\nfn b() {}\n#[cfg(test)]\nmod tests {\n}\n";
        assert_eq!(test_lines(source).unwrap(), Lines::from([2, 3, 4, 6, 7, 8]));
    }

    #[test]
    fn only_conditions_that_need_test_are_excluded() {
        let on = |attribute: &str| {
            !test_lines(&format!("{attribute}\nfn a() {{}}\n"))
                .unwrap()
                .is_empty()
        };
        assert!(on("#[cfg(all(test, unix))]"));
        assert!(on("#[tokio::test]"));
        assert!(!on("#[cfg(any(test, unix))]"));
        assert!(!on("#[cfg(not(test))]"));
    }

    #[test]
    fn every_common_item_can_be_test_only() {
        for item in [
            "const A: u8 = 1;",
            "static A: u8 = 1;",
            "type A = u8;",
            "use a::b;",
            "enum A {}",
            "struct A;",
            "trait A {}",
            "impl A {}",
            "macro_rules! a { () => {} }",
        ] {
            let lines = test_lines(&format!("#[cfg(test)]\n{item}\nfn a() {{}}\n")).unwrap();
            assert_eq!(lines, Lines::from([1, 2]), "{item}");
        }
        let method = "impl A {\n#[cfg(test)]\nfn t() {}\nfn p() {}\n}\n";
        assert_eq!(test_lines(method).unwrap(), Lines::from([2, 3]));
    }

    #[test]
    fn a_comment_after_a_test_item_does_not_keep_it() {
        let source = "#[cfg(test)]\nfn t() {} // helper\nfn a() {}\n";
        assert_eq!(test_lines(source).unwrap(), Lines::from([1, 2]));
    }

    #[test]
    fn code_on_the_same_line_as_a_test_item_is_kept() {
        assert!(
            test_lines("#[cfg(test)] mod t; fn prod() {}\n")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_value_named_test_is_not_the_test_condition() {
        assert!(implies_test(&syn::parse_quote!(test)));
        assert!(!implies_test(&syn::parse_quote!(test = "x")));
        assert!(!implies_test(&syn::parse_quote!(all(unix, test = "x"))));
    }

    #[test]
    fn a_sign_moved_out_of_brackets_changes_the_tokens() {
        let of = |body: &str| runtime_tokens(&format!("m! {{ {body} }}\n")).unwrap();
        assert_ne!(of("(a) > b"), of("(a >) b"));
        assert_ne!(of("(a) >"), of("(a >)"));
        assert_ne!(of("((a) b)"), of("((a b))"));
        assert_ne!(of("(()) a"), of("(() a)"));
    }

    #[test]
    fn runtime_tokens_ignore_comments_docs_spacing_and_tests() {
        let plain = runtime_tokens("fn a() -> bool { x > 3 }\n").unwrap();
        let noisy =
            "/// Doc.\nfn a()  -> bool { // note\n x > 3 }\n#[cfg(test)]\nmod t { fn z() {} }\n";
        assert_eq!(plain, runtime_tokens(noisy).unwrap());
        assert_ne!(
            plain,
            runtime_tokens("fn a() -> bool { x >= 3 }\n").unwrap()
        );
        assert_ne!(
            runtime_tokens("fn a() { b(c) }").unwrap(),
            runtime_tokens("fn a() { b[c] }").unwrap()
        );
    }

    #[test]
    fn a_file_maps_to_its_package_flag_and_module() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("x/src/bin")).unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"x\"]\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("x/Cargo.toml"),
            "[package]\nname = \"pkg\"\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("x/src/lib.rs"), "").unwrap();
        let facts = |file: &str| {
            let f = cargo_facts(dir.path(), file).unwrap();
            let name = f.package.rsplit_once("/x#").unwrap().1.to_owned();
            (name, f.target_flag, f.module)
        };
        assert_eq!(
            facts("x/src/a/mod.rs"),
            ("pkg".into(), "--lib", Some("a".into()))
        );
        assert_eq!(
            facts("x/src/a/b.rs"),
            ("pkg".into(), "--lib", Some("a::b".into()))
        );
        assert_eq!(facts("x/src/lib.rs"), ("pkg".into(), "--lib", None));
        assert_eq!(facts("x/src/bin/tool.rs"), ("pkg".into(), "--bins", None));
        assert!(cargo_facts(dir.path(), "y/src/a.rs").is_err());

        // A library can live outside src/lib.rs.
        std::fs::remove_file(dir.path().join("x/src/lib.rs")).unwrap();
        assert_eq!(facts("x/src/a.rs").1, "--bins");
        std::fs::write(
            dir.path().join("x/Cargo.toml"),
            "[package]\nname = \"pkg\"\n[lib]\npath = \"src/a.rs\"\n",
        )
        .unwrap();
        assert_eq!(facts("x/src/a.rs").1, "--lib");
    }

    #[test]
    fn a_package_is_named_by_its_real_path() {
        // The expected text is what `cargo metadata` prints for this folder.
        let name = "a b#%\t\"<>?\\`{}|^[]~'+\u{e9}";
        let encoded = "a%20b%23%25%09%22%3C%3E%3F%5C%60%7B%7D|^[]~'+%C3%A9";
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(real.join(name)).unwrap();
        std::os::unix::fs::symlink(real.join(name), real.join("link")).unwrap();
        assert_eq!(
            package_spec(&real.join("link"), "my-pkg_2").unwrap(),
            format!("file://{}/{encoded}#my-pkg_2", real.display())
        );
        assert!(package_spec(&real.join("gone"), "pkg").is_err());
    }

    #[test]
    fn only_build_paths_that_leave_the_clone_count_as_shared() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path();
        let clone = parent.join("clone");
        std::fs::create_dir_all(clone.join(".cargo")).unwrap();
        for (value, shared) in [
            ("out", false),
            ("./target/inner", false),
            ("../shared", true),
            ("sub/../../shared", true),
            ("/tmp/shared", true),
        ] {
            let text = format!("[build]\ntarget-dir = \"{value}\"\ncustom = \"{value}\"\n");
            std::fs::write(clone.join(".cargo/config.toml"), text).unwrap();
            assert_eq!(
                config_leaves_clone(&clone.join(".cargo"), "target-dir"),
                shared
            );
            assert_eq!(is_shared_in_clone(&clone, "custom"), shared);
            assert_eq!(
                is_shared_in_clone(&clone, "target-dir"),
                shared || is_shared_by_user("target-dir")
            );
        }
        std::fs::remove_file(clone.join(".cargo/config.toml")).unwrap();
        std::fs::create_dir_all(parent.join(".cargo")).unwrap();
        std::fs::write(
            parent.join(".cargo/config"),
            "[build]\ncustom = \"../outside\"\n",
        )
        .unwrap();
        assert!(is_shared_in_clone(&clone, "custom"));
    }

    #[test]
    fn narrow_test_name_strips_binary_prefix_and_skips_doctests() {
        assert_eq!(
            narrow_test_name("saboteur::check a_survivor_is_replayed"),
            Some("a_survivor_is_replayed")
        );
        assert_eq!(
            narrow_test_name("saboteur::bin/saboteur config::tests::foo"),
            Some("config::tests::foo")
        );
        assert_eq!(narrow_test_name("a_b src/lib.rs t::x"), Some("t::x"));
        assert_eq!(narrow_test_name("a::b"), Some("a::b"));
        assert_eq!(narrow_test_name(""), None);
        assert_eq!(narrow_test_name("bin "), None);
        assert_eq!(narrow_test_name("b src/lib.rs - x (line 1)"), None);
        assert_eq!(narrow_test_name("c - should panic"), None);
    }

    proptest! {
        #[test]
        fn narrow_test_name_strips_prefix_and_contains_no_spaces(
            binary in "[a-z0-9_:-]{1,20}",
            test_path in "[a-z0-9_:]{1,30}",
        ) {
            let formatted = format!("{binary} {test_path}");
            prop_assert_eq!(narrow_test_name(&formatted), Some(test_path.as_str()));
            prop_assert_eq!(narrow_test_name(&test_path), Some(test_path.as_str()));
        }
    }
}
