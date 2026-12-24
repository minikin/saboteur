//! Code that runs must never be taken for test code, or for a change without effect.
//!
//! The input is Rust source. After a NUL byte come edits of three bytes each, which make a second version of it.

#![no_main]

use libfuzzer_sys::fuzz_target;
use proc_macro2::{Group, Punct, Spacing, TokenStream, TokenTree};
use saboteur_fuzz::lines::split;
use saboteur_fuzz::rust_lang::{runtime_tokens, test_lines};
use syn::punctuated::Punctuated;
use syn::visit_mut::{self, VisitMut};
use syn::{Attribute, File, ImplItem, Item, Meta, Stmt, Token};

/// Leaves only what runs outside tests. It shares no code with src/rust_lang.rs, so the two can disagree.
struct Prune;

/// Can this condition be true, and can it be false, in a build without tests?
fn without_tests(condition: &Meta) -> (bool, bool) {
    let Meta::List(list) = condition else {
        return (
            !matches!(condition, Meta::Path(p) if p.is_ident("test")),
            true,
        );
    };
    let parts = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated);
    let Ok(parts) = parts else {
        return (true, true);
    };
    let parts: Vec<(bool, bool)> = parts.iter().map(without_tests).collect();
    if list.path.is_ident("all") {
        (parts.iter().all(|p| p.0), parts.iter().any(|p| p.1))
    } else if list.path.is_ident("any") {
        (parts.iter().any(|p| p.0), parts.iter().all(|p| p.1))
    } else if list.path.is_ident("not") && parts.len() == 1 {
        (parts[0].1, parts[0].0)
    } else {
        (true, true)
    }
}

fn only_in_tests(attributes: &[Attribute]) -> bool {
    attributes.iter().any(|attribute| {
        if attribute.path().is_ident("cfg") {
            return attribute
                .parse_args::<Meta>()
                .is_ok_and(|condition| !without_tests(&condition).0);
        }
        let last = attribute.path().segments.last();
        last.is_some_and(|segment| segment.ident == "test")
    })
}

fn item_only_in_tests(item: &Item) -> bool {
    let attributes = match item {
        Item::Const(i) => &i.attrs,
        Item::Enum(i) => &i.attrs,
        Item::ExternCrate(i) => &i.attrs,
        Item::Fn(i) => &i.attrs,
        Item::ForeignMod(i) => &i.attrs,
        Item::Impl(i) => &i.attrs,
        Item::Macro(i) => &i.attrs,
        Item::Mod(i) => &i.attrs,
        Item::Static(i) => &i.attrs,
        Item::Struct(i) => &i.attrs,
        Item::Trait(i) => &i.attrs,
        Item::TraitAlias(i) => &i.attrs,
        Item::Type(i) => &i.attrs,
        Item::Union(i) => &i.attrs,
        Item::Use(i) => &i.attrs,
        _ => return false,
    };
    only_in_tests(attributes)
}

fn is_doc(attribute: &Attribute) -> bool {
    matches!(&attribute.meta, Meta::NameValue(pair) if pair.path.is_ident("doc"))
}

/// Macro input without doc comments. Spacing stays only inside operators, because `& &` is not `&&`.
fn plain(stream: TokenStream) -> TokenStream {
    const OPERATORS: [&str; 21] = [
        "&&", "||", "==", "!=", "<=", ">=", "->", "=>", "::", "..", "<<", ">>", "+=", "-=", "*=",
        "/=", "%=", "^=", "&=", "|=", ".=",
    ];
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    let mut out = Vec::new();
    let mut index = 0;
    while let Some(token) = tokens.get(index) {
        index += 1;
        out.push(match token {
            TokenTree::Punct(punct) => {
                if punct.as_char() == '#' {
                    let bang = matches!(tokens.get(index), Some(TokenTree::Punct(p)) if p.as_char() == '!');
                    let at = index + usize::from(bang);
                    if matches!(tokens.get(at), Some(TokenTree::Group(g)) if is_doc_group(g)) {
                        index = at + 1;
                        continue;
                    }
                }
                let joined = matches!(tokens.get(index), Some(TokenTree::Punct(next))
                    if punct.spacing() == Spacing::Joint
                        && OPERATORS.contains(&format!("{}{}", punct.as_char(), next.as_char()).as_str()));
                let spacing = if joined { Spacing::Joint } else { Spacing::Alone };
                TokenTree::Punct(Punct::new(punct.as_char(), spacing))
            },
            TokenTree::Group(group) => {
                TokenTree::Group(Group::new(group.delimiter(), plain(group.stream())))
            },
            other => other.clone(),
        });
    }
    out.into_iter().collect()
}

fn is_doc_group(group: &Group) -> bool {
    let inner: Vec<TokenTree> = group.stream().into_iter().take(2).collect();
    matches!(&inner[..], [TokenTree::Ident(name), TokenTree::Punct(p)] if name == "doc" && p.as_char() == '=')
}

impl VisitMut for Prune {
    fn visit_token_stream_mut(
        &mut self,
        stream: &mut TokenStream,
    ) {
        *stream = plain(std::mem::take(stream));
    }

    fn visit_attributes_mut(
        &mut self,
        attributes: &mut Vec<Attribute>,
    ) {
        attributes.retain(|attribute| !is_doc(attribute));
        attributes
            .iter_mut()
            .for_each(|a| self.visit_attribute_mut(a));
    }

    fn visit_file_mut(
        &mut self,
        file: &mut File,
    ) {
        file.shebang = None;
        file.items.retain(|item| !item_only_in_tests(item));
        visit_mut::visit_file_mut(self, file);
    }

    fn visit_item_mod_mut(
        &mut self,
        module: &mut syn::ItemMod,
    ) {
        if let Some((_, items)) = &mut module.content {
            items.retain(|item| !item_only_in_tests(item));
        }
        visit_mut::visit_item_mod_mut(self, module);
    }

    fn visit_block_mut(
        &mut self,
        block: &mut syn::Block,
    ) {
        block
            .stmts
            .retain(|stmt| !matches!(stmt, Stmt::Item(item) if item_only_in_tests(item)));
        visit_mut::visit_block_mut(self, block);
    }

    fn visit_item_impl_mut(
        &mut self,
        block: &mut syn::ItemImpl,
    ) {
        block
            .items
            .retain(|item| !matches!(item, ImplItem::Fn(method) if only_in_tests(&method.attrs)));
        visit_mut::visit_item_impl_mut(self, block);
    }
}

fn runs(source: &str) -> Option<File> {
    let mut file = syn::parse_file(source).ok()?;
    Prune.visit_file_mut(&mut file);
    Some(file)
}

/// The same code with changes that often look harmless.
fn edited(
    source: &str,
    edits: &[u8],
) -> String {
    let mut text: Vec<char> = source.chars().collect();
    for edit in edits.chunks_exact(3) {
        let at = usize::from(u16::from_le_bytes([edit[0], edit[1]])) % (text.len() + 1);
        let insert = match edit[2] % 10 {
            0 | 1 => " ",
            2 => "\n",
            3 => "/**/",
            4 => "// x\n",
            5 => "/// x\n",
            6 => "\r\n",
            7 => "#[cfg(test)]",
            _ => {
                if at < text.len() {
                    text.remove(at);
                }
                continue;
            },
        };
        text.splice(at..at, insert.chars());
    }
    text.into_iter().collect()
}

fuzz_target!(|input: &[u8]| {
    // Without this, every parsed file stays in memory.
    proc_macro2::extra::invalidate_current_thread_spans();
    let mut parts = input.splitn(2, |byte| *byte == 0);
    let Ok(source) = std::str::from_utf8(parts.next().unwrap_or_default()) else {
        return;
    };
    let Ok(hidden) = test_lines(source) else {
        return;
    };
    let shown: String = split(source)
        .iter()
        .enumerate()
        .map(|(index, line)| {
            if hidden.contains(&(index + 1)) {
                "\n"
            } else {
                line
            }
        })
        .collect();
    let whole = runs(source);
    assert!(whole.is_some());
    assert!(
        whole == runs(&shown),
        "code that runs was taken for test code"
    );

    let other = edited(source, parts.next().unwrap_or_default());
    if let (Ok(before), Ok(after)) = (runtime_tokens(source), runtime_tokens(&other))
        && before == after
    {
        assert!(
            whole == runs(&other),
            "a change of code looks like no change:\n{other}"
        );
    }
});
