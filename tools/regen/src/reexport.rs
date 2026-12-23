//! The Component modules of `ergo-aeron-sys` (`client`, `archive`, `media_driver`). Each lists the
//! names its Aeron headers declare and re-exports them from the canonical `aeron` module, so every
//! raw type and function has one definition whichever modules a user names it through.

use std::collections::{BTreeMap, BTreeSet};

use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use syn::{FnArg, ForeignItem, Item};

/// C lets a struct and a function share a name, and Rust keeps their namespaces apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Namespace {
    Type,
    Value,
}

/// One declaration: the tokens that decide its ABI, and whether it is only a forward declaration.
struct Declaration {
    abi: String,
    opaque: bool,
}

/// The tokens with every `#[doc = "..."]` removed. Doc comments carry the text of whichever
/// header bindgen read, and play no part in the ABI.
fn without_docs(tokens: TokenStream) -> TokenStream {
    let mut out = Vec::new();
    let mut trees = tokens.into_iter().peekable();
    while let Some(tree) = trees.next() {
        if let TokenTree::Punct(hash) = &tree
            && hash.as_char() == '#'
            && let Some(TokenTree::Group(group)) = trees.peek()
            && matches!(group.stream().into_iter().next(), Some(TokenTree::Ident(i)) if i == "doc")
        {
            trees.next();
            continue;
        }
        out.push(match tree {
            TokenTree::Group(group) => {
                let mut rebuilt = proc_macro2::Group::new(group.delimiter(), without_docs(group.stream()));
                rebuilt.set_span(group.span());
                TokenTree::Group(rebuilt)
            }
            other => other,
        });
    }
    out.into_iter().collect()
}

fn abi_of(tokens: &impl ToTokens) -> String {
    without_docs(tokens.to_token_stream()).to_string()
}

/// A struct with no fields but `_unused`, which is how bindgen writes a type the header only
/// forward-declares.
fn is_opaque(item: &syn::ItemStruct) -> bool {
    matches!(&item.fields, syn::Fields::Named(fields)
        if fields.named.len() == 1 && fields.named.iter().all(|f| f.ident.as_ref().is_some_and(|i| i == "_unused")))
}

/// The names a `use` item introduces: bindgen writes `pub use self::x_enum as x_t;` for the alias
/// C callers use.
fn use_names(tree: &syn::UseTree) -> Result<Vec<&syn::Ident>, String> {
    match tree {
        syn::UseTree::Path(path) => use_names(&path.tree),
        syn::UseTree::Name(name) => Ok(vec![&name.ident]),
        syn::UseTree::Rename(rename) => Ok(vec![&rename.rename]),
        syn::UseTree::Group(group) => {
            let mut names = Vec::new();
            for tree in &group.items {
                names.extend(use_names(tree)?);
            }
            Ok(names)
        }
        syn::UseTree::Glob(_) => Err("a glob import".to_owned()),
    }
}

/// What the file declares at its top level, by namespace and name. Impls and the layout tests
/// belong to the type they follow, so they are not listed. Any other kind of item is an error:
/// skipping it would drop a name from the re-exports without a word.
fn declarations(file: &syn::File) -> Result<BTreeMap<(Namespace, String), Declaration>, String> {
    let mut out = BTreeMap::new();
    let mut add = |namespace, name: &syn::Ident, abi: String, opaque| {
        let name = name.to_string();
        if name != "_" {
            out.insert((namespace, name), Declaration { abi, opaque });
        }
    };
    for item in &file.items {
        match item {
            Item::Struct(i) => add(Namespace::Type, &i.ident, abi_of(i), is_opaque(i)),
            Item::Enum(i) => add(Namespace::Type, &i.ident, abi_of(i), false),
            Item::Union(i) => add(Namespace::Type, &i.ident, abi_of(i), false),
            Item::Type(i) => add(Namespace::Type, &i.ident, abi_of(i), false),
            Item::Const(i) => add(Namespace::Value, &i.ident, abi_of(i), false),
            Item::Static(i) => add(Namespace::Value, &i.ident, abi_of(i), false),
            Item::Use(i) => {
                for name in use_names(&i.tree).map_err(|e| format!("{e} in `{}`", abi_of(i)))? {
                    add(Namespace::Type, name, abi_of(i), false);
                }
            }
            Item::Impl(_) => {}
            Item::ForeignMod(block) => {
                let abi = abi_of(&block.abi);
                for foreign in &block.items {
                    match foreign {
                        // The parameter names are documentation: only their types and the ABI count
                        ForeignItem::Fn(f) => {
                            let inputs: Vec<String> = f
                                .sig
                                .inputs
                                .iter()
                                .map(|arg| match arg {
                                    FnArg::Typed(typed) => abi_of(&typed.ty),
                                    FnArg::Receiver(receiver) => abi_of(receiver),
                                })
                                .collect();
                            let attrs: TokenStream = f.attrs.iter().map(ToTokens::to_token_stream).collect();
                            let signature = format!(
                                "{abi} {} fn ({}) {} {}",
                                without_docs(attrs),
                                inputs.join(", "),
                                abi_of(&f.sig.variadic),
                                abi_of(&f.sig.output),
                            );
                            add(Namespace::Value, &f.sig.ident, signature, false);
                        }
                        ForeignItem::Static(s) => {
                            add(Namespace::Value, &s.ident, format!("{abi} {}", abi_of(s)), false)
                        }
                        other => return Err(format!("unhandled item in an extern block: {}", abi_of(other))),
                    }
                }
            }
            other => return Err(format!("unhandled top-level item: {}", abi_of(other))),
        }
    }
    Ok(out)
}

/// All three components compare their declarations against the same target ABI.
pub struct Canonical(BTreeMap<(Namespace, String), Declaration>);

impl Canonical {
    pub fn new(file: &syn::File) -> Result<Self, String> {
        declarations(file).map(Self)
    }
}

/// The source of one Component module: a `pub use` of every name `component` declares, from the
/// canonical `canonical`. Fails if a name is missing there or declared differently, because the
/// re-export would then name another type than the component's own header does. A forward
/// declaration may be completed by the canonical file, which sees every header.
///
/// # Errors
/// Lists each name that is absent from `canonical` or whose ABI differs, or names an item kind
/// the module cannot read.
pub fn render(component: &syn::File, Canonical(canonical): &Canonical) -> Result<String, String> {
    let mut names = BTreeSet::new();
    let mut problems = Vec::new();
    for ((namespace, name), own) in declarations(component)? {
        match canonical.get(&(namespace, name.clone())) {
            None => problems.push(format!("{name} is not in the canonical bindings")),
            Some(canon) if canon.abi != own.abi && !own.opaque => {
                problems.push(format!(
                    "{name} differs from the canonical bindings:\n    {}\n    {}",
                    own.abi, canon.abi
                ));
            }
            Some(_) => {
                names.insert(name);
            }
        }
    }
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    let names: Vec<String> = names.into_iter().collect();
    Ok(format!(
        "// @generated by `just regen` (ergo-aeron-regen) from tools/regen/bindings: do not edit.\n\n\
         pub use crate::aeron::{{{}}};\n",
        names.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_of(component: &str, canonical: &str) -> Result<String, String> {
        let parse = |text| syn::parse_file(text).map_err(|e| e.to_string());
        render(&parse(component)?, &Canonical::new(&parse(canonical)?)?)
    }

    /// The canonical file completes a forward declaration, and an extern's parameter names are not
    /// part of its ABI.
    #[test]
    fn a_completed_forward_declaration_and_renamed_parameters_are_the_same_names() -> Result<(), String> {
        let component = r#"
            #[repr(C)] #[derive(Debug)] pub struct reader_stct { _unused: [u8; 0] }
            pub type reader_t = reader_stct;
            unsafe extern "C" { pub fn remove(directory: *const u8) -> i32; }
        "#;
        let canonical = r#"
            #[doc = "from another header"]
            #[repr(C)] pub struct reader_stct { pub values: *mut u8 }
            pub type reader_t = reader_stct;
            unsafe extern "C" { pub fn remove(dirname: *const u8) -> i32; pub fn extra() -> i32; }
        "#;
        let text = render_of(component, canonical)?;
        assert!(
            text.contains("pub use crate::aeron::{reader_stct, reader_t, remove};"),
            "{text}"
        );
        Ok(())
    }

    /// A name the canonical file lacks, or declares with another layout, would re-export the wrong type.
    #[test]
    fn a_missing_or_different_declaration_is_an_error() {
        let component = "pub struct a { pub x: i32 } pub struct b { pub y: i32 } pub type c = i32;";
        let canonical = "pub struct a { pub x: i64 } pub struct b { pub y: i32 }";
        let error = render_of(component, canonical).expect_err("a differs and c is missing");
        assert!(error.contains("a differs"), "{error}");
        assert!(error.contains("c is not in the canonical"), "{error}");
        assert!(!error.contains("b differs"), "{error}");
    }

    /// bindgen names an enum `x_enum` and exports it as `pub use self::x_enum as x_t`, so the
    /// alias is the name C callers use.
    #[test]
    fn a_use_alias_is_re_exported() -> Result<(), String> {
        let component = "pub enum mode_enum { A = 0 } pub use self::mode_enum as mode_t;";
        let canonical = "pub enum mode_enum { A = 0 } pub use self::mode_enum as mode_t;";
        let text = render_of(component, canonical)?;
        assert!(text.contains("pub use crate::aeron::{mode_enum, mode_t};"), "{text}");
        Ok(())
    }

    /// An item kind this module does not read must stop generation, never drop out of the list.
    #[test]
    fn an_item_it_cannot_read_is_an_error() {
        let component = "pub fn inline_helper() {}";
        let error = render_of(component, "").expect_err("a plain fn is not a binding");
        assert!(error.contains("inline_helper"), "{error}");
    }

    /// A function in C-unwind is not the same declaration as one in C.
    #[test]
    fn the_extern_abi_counts() {
        let component = r#"unsafe extern "C" { pub fn poll() -> i32; }"#;
        let canonical = r#"unsafe extern "C-unwind" { pub fn poll() -> i32; }"#;
        assert!(render_of(component, canonical).is_err());
    }
}
