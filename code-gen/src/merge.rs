//! Merges the wrappers generated from the client, archive and media driver bindings into one set
//! for a crate with `archive` and `media-driver` features, then splits the result into the items
//! every target shares and the items each target has alone.
//!
//! The three generator runs stay separate because the generator attaches a C function to a type by
//! the types it knows: run over all three Components at once, it moves client functions such as
//! `aeron_ipc_publication_location` onto driver types and a client-only build would lose them.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use proc_macro2::TokenStream;
use quote::{ToTokens, quote};
use syn::{ImplItem, Item, ItemImpl};

/// Which Components an item needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Gate {
    Client,
    Archive,
    MediaDriver,
    ArchiveOrMediaDriver,
}

impl Gate {
    fn attr(self) -> TokenStream {
        match self {
            Gate::Client => TokenStream::new(),
            Gate::Archive => quote!(#[cfg(feature = "archive")]),
            Gate::MediaDriver => quote!(#[cfg(feature = "media-driver")]),
            Gate::ArchiveOrMediaDriver => quote!(#[cfg(any(feature = "archive", feature = "media-driver"))]),
        }
    }
}

/// One item, or one method of an inherent impl, with the Components it needs.
#[derive(Clone)]
pub struct Unit {
    key: String,
    gate: Gate,
    item: Item,
    // Compare the same spelling across components and targets. Print it only once.
    text: String,
}

impl std::fmt::Debug for Unit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} {}", self.gate, self.key)
    }
}

impl Unit {
    fn new(key: String, gate: Gate, item: Item) -> Self {
        let text = tokens(&item);
        Self { key, gate, item, text }
    }
}

/// The merged wrappers of every target: what all targets share, and what each has alone.
pub struct Merged {
    pub shared: Vec<Unit>,
    pub per_target: Vec<(String, Vec<Unit>)>,
    /// Keys whose archive or driver form differs from the client form kept, for review.
    pub client_overrides: BTreeSet<String>,
}

fn tokens(t: &impl ToTokens) -> String {
    t.to_token_stream().to_string()
}

fn impl_header(i: &ItemImpl) -> String {
    format!("{} {}", tokens(&i.generics), tokens(&i.self_ty))
}

/// Splits a generated file into units: inherent impls become one unit per method, so a type can
/// gain gated methods; every other item is one unit.
fn units(file: &syn::File, gate: Gate) -> Vec<Unit> {
    let mut out = Vec::new();
    for item in &file.items {
        let key = match item {
            Item::Impl(i) if i.trait_.is_none() => {
                if i.items.is_empty() && i.attrs.is_empty() {
                    continue;
                }
                if !i.items.is_empty() && i.items.iter().all(|m| matches!(m, ImplItem::Fn(_))) {
                    let name = impl_header(i);
                    let mut header = i.clone();
                    for method in std::mem::take(&mut header.items) {
                        let ImplItem::Fn(f) = &method else { unreachable!() };
                        let key = format!("method {name} :: {}", f.sig.ident);
                        let mut single = header.clone();
                        single.items.push(method);
                        out.push(Unit::new(key, gate, Item::Impl(single)));
                    }
                    continue;
                }
                let items = &i.items;
                format!("impl-block {} {{ {} }}", impl_header(i), tokens(&quote!(#(#items)*)))
            }
            Item::Impl(i) => {
                let (path, _) = i.trait_.as_ref().expect("trait impl");
                format!(
                    "impl {} {} for {}",
                    tokens(&i.generics),
                    tokens(path),
                    tokens(&i.self_ty)
                )
            }
            Item::Struct(i) => format!("struct {}", i.ident),
            Item::Enum(i) => format!("enum {}", i.ident),
            Item::Union(i) => format!("union {}", i.ident),
            Item::Type(i) => format!("type {}", i.ident),
            Item::Trait(i) => format!("trait {}", i.ident),
            Item::Const(i) => format!("const {}", i.ident),
            Item::Static(i) => format!("static {}", i.ident),
            Item::Fn(i) => format!("fn {}", i.sig.ident),
            Item::Mod(i) => format!("mod {}", i.ident),
            // Definitions have a name. Invocations differ by their arguments.
            Item::Macro(i) if i.ident.is_some() => format!("macro {}", tokens(&i.ident)),
            other => format!("item {}", tokens(other)),
        };
        out.push(Unit::new(key, gate, item.clone()));
    }
    out
}

/// Merges one target's three wrapper files. A unit the client has keeps the client form ungated;
/// otherwise it is gated on the Components that generate it.
pub fn merge_components(
    client: &syn::File,
    archive: &syn::File,
    driver: &syn::File,
) -> Result<(Vec<Unit>, BTreeSet<String>), String> {
    fn index(units: &[Unit]) -> HashMap<&str, &str> {
        units.iter().map(|u| (u.key.as_str(), u.text.as_str())).collect()
    }

    let archive = units(archive, Gate::Archive);
    let driver = units(driver, Gate::MediaDriver);
    let in_archive = index(&archive);
    let in_driver = index(&driver);
    let mut overrides = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for unit in units(client, Gate::Client) {
        for other in [&in_archive, &in_driver] {
            if other.get(unit.key.as_str()).is_some_and(|t| *t != unit.text) {
                overrides.insert(unit.key.clone());
            }
        }
        if seen.insert(unit.key.clone()) {
            out.push(unit);
        }
    }
    for mut unit in archive {
        if !seen.insert(unit.key.clone()) {
            continue;
        }
        if let Some(&text) = in_driver.get(unit.key.as_str()) {
            if text != unit.text {
                return Err(format!(
                    "archive and driver generate `{}` differently and the client lacks it",
                    unit.key
                ));
            }
            unit.gate = Gate::ArchiveOrMediaDriver;
        }
        out.push(unit);
    }
    for unit in driver {
        if seen.insert(unit.key.clone()) {
            out.push(unit);
        }
    }
    Ok((out, overrides))
}

/// Merges every target's three files and splits off the units that are the same on all targets.
pub fn merge_targets(targets: &[(String, [syn::File; 3])]) -> Result<Merged, String> {
    let mut per_target = Vec::new();
    let mut client_overrides = BTreeSet::new();
    for (target, [client, archive, driver]) in targets {
        let (units, overrides) = merge_components(client, archive, driver).map_err(|e| format!("{target}: {e}"))?;
        client_overrides.extend(overrides);
        per_target.push((target.clone(), units));
    }
    let signature = |u: &Unit| (u.key.clone(), u.gate, u.text.clone());
    let mut counts: BTreeMap<(String, Gate, String), usize> = BTreeMap::new();
    for (_, units) in &per_target {
        for unit in units {
            *counts.entry(signature(unit)).or_default() += 1;
        }
    }
    let target_count = per_target.len();
    let everywhere = |u: &Unit| counts.get(&signature(u)) == Some(&target_count);
    let shared = per_target
        .first()
        .map(|(_, units)| units.iter().filter(|u| everywhere(u)).cloned().collect())
        .unwrap_or_default();
    let per_target: Vec<(String, Vec<Unit>)> = per_target
        .into_iter()
        .map(|(target, units)| (target, units.into_iter().filter(|u| !everywhere(u)).collect()))
        .collect();
    // Only OS types may differ between targets (ADR 0002); an Aeron type that does is a regen failure.
    for (target, units) in &per_target {
        if let Some(unit) = units.iter().find(|u| u.key.contains("Aeron")) {
            return Err(format!("{target}: Aeron wrapper differs between targets: {}", unit.key));
        }
    }
    Ok(Merged {
        shared,
        per_target,
        client_overrides,
    })
}

/// Renders units as one file: each item behind its gate, and the methods of one impl header and
/// gate gathered back into one impl block where the first of them stood.
pub fn render(units: &[Unit]) -> TokenStream {
    let mut blocks: Vec<(Gate, ItemImpl)> = Vec::new();
    let mut slot: HashMap<(String, String, Gate), usize> = HashMap::new();
    let mut order: Vec<Result<usize, &Unit>> = Vec::new();
    for unit in units {
        match &unit.item {
            Item::Impl(i) if unit.key.starts_with("method ") => {
                let attrs = &i.attrs;
                let id = (impl_header(i), tokens(&quote!(#(#attrs)*)), unit.gate);
                if let Some(&n) = slot.get(&id) {
                    blocks[n].1.items.extend(i.items.iter().cloned());
                } else {
                    slot.insert(id, blocks.len());
                    order.push(Ok(blocks.len()));
                    blocks.push((unit.gate, i.clone()));
                }
            }
            _ => order.push(Err(unit)),
        }
    }
    let mut out = TokenStream::new();
    for entry in order {
        let (gate, item) = match entry {
            Ok(n) => (blocks[n].0, blocks[n].1.to_token_stream()),
            Err(unit) => (unit.gate, unit.item.to_token_stream()),
        };
        let attr = gate.attr();
        out.extend(quote!(#attr #item));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(src: &str) -> syn::File {
        syn::parse_file(src).unwrap()
    }

    fn rendered(units: &[Unit]) -> String {
        prettyplease::unparse(&syn::parse2(render(units)).unwrap())
    }

    #[test]
    fn client_items_stay_ungated_and_extra_methods_are_gated_per_component() {
        let client = file("pub struct A; impl A { pub fn c(&self) {} }");
        let archive = file("pub struct A; impl A { pub fn c(&self) {} pub fn a(&self) {} } pub struct R;");
        let driver = file(
            "pub struct A; impl A { pub fn c(&self, renamed: i32) {} pub unsafe fn d(&self) {} } pub struct R; pub struct D;",
        );
        let (units, overrides) = merge_components(&client, &archive, &driver).unwrap();
        assert_eq!(overrides.into_iter().collect::<Vec<_>>(), ["method  A :: c"]);
        assert_eq!(
            rendered(&units),
            "pub struct A;\nimpl A {\n    pub fn c(&self) {}\n}\n#[cfg(feature = \"archive\")]\nimpl A {\n    pub fn a(&self) {}\n}\n\
             #[cfg(any(feature = \"archive\", feature = \"media-driver\"))]\npub struct R;\n\
             #[cfg(feature = \"media-driver\")]\nimpl A {\n    pub unsafe fn d(&self) {}\n}\n\
             #[cfg(feature = \"media-driver\")]\npub struct D;\n"
        );
    }

    #[test]
    fn archive_and_driver_disagreeing_without_the_client_is_an_error() {
        let err = merge_components(&file(""), &file("pub struct R(u8);"), &file("pub struct R(u16);")).unwrap_err();
        assert!(err.contains("struct R"), "{err}");
    }

    #[test]
    fn units_that_differ_between_targets_go_to_the_target_files() {
        let mac = [
            file("pub struct A;"),
            file("pub struct A;"),
            file("pub struct A; pub struct T(u8);"),
        ];
        let linux = [
            file("pub struct A;"),
            file("pub struct A;"),
            file("pub struct A; pub struct T(u16);"),
        ];
        let merged = merge_targets(&[("mac".into(), mac), ("linux".into(), linux)]).unwrap();
        assert_eq!(rendered(&merged.shared), "pub struct A;\n");
        assert_eq!(
            rendered(&merged.per_target[0].1),
            "#[cfg(feature = \"media-driver\")]\npub struct T(u8);\n"
        );
        assert_eq!(
            rendered(&merged.per_target[1].1),
            "#[cfg(feature = \"media-driver\")]\npub struct T(u16);\n"
        );
    }

    #[test]
    fn an_aeron_type_that_differs_between_targets_fails() {
        let mac = [file("pub struct AeronX(u8);"), file(""), file("")];
        let linux = [file("pub struct AeronX(u16);"), file(""), file("")];
        let err = merge_targets(&[("mac".into(), mac), ("linux".into(), linux)])
            .err()
            .unwrap();
        assert!(err.contains("struct AeronX"), "{err}");
    }
}
