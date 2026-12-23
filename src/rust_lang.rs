//! What the tool knows about Rust: test-only items, tokens without comments, and how a file maps to a Cargo target.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::str::FromStr;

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
        let blank = |text: String| text.trim().is_empty();
        let before = self
            .source
            .get(start.line - 1)
            .map(|l| l.chars().take(start.column).collect());
        let after = self
            .source
            .get(end.line - 1)
            .map(|l| l.chars().skip(end.column).collect::<String>());
        let after = after.map(|text| {
            if text.trim_start().starts_with("//") {
                String::new()
            } else {
                text
            }
        });
        if before.is_some_and(blank) && after.is_some_and(blank) {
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

/// The tokens of the code that runs outside tests. Comments, doc comments, spacing and test items are gone.
pub fn runtime_tokens(source: &str) -> Result<String, String> {
    let excluded = test_lines(source)?;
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
    use super::*;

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
}
