//! The primitive coverage table, `spec/primitive-coverage.json`, against the
//! code it describes.
//!
//! The table says which runtime primitive each layer can express. It stays
//! true only if nothing can change under it unnoticed, so this holds it to
//! three things: every cell is either supported with cases or unsupported with
//! a reason; every case it names exists; and every public member of the
//! Provider's session handle, of what the handle receives and of whom it
//! addresses belongs to some primitive in it. A primitive added to the Rust API
//! without a row here fails the last of these. Rust members and test cases are
//! identified by their syntax across source files and inline modules.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn table() -> Value {
    let path = root().join("spec/primitive-coverage.json");
    serde_json::from_slice(&std::fs::read(&path).expect("the coverage table")).unwrap()
}

/// Every Rust source file under the crate's source directory.
fn rust_files() -> Vec<PathBuf> {
    fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
        for entry in
            std::fs::read_dir(dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()))
        {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                collect(&path, files);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect(&root().join("src"), &mut files);
    files
}

fn parse(path: &Path) -> syn::File {
    let source =
        std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    syn::parse_file(&source).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn is_test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Ident>()
                .is_ok_and(|ident| ident == "test")
    })
}

/// Inline modules share their file's syntax tree. Test modules contribute named
/// test cases, while only production modules contribute public API members.
fn visit_items(items: &[syn::Item], include_tests: bool, visit: &mut impl FnMut(&syn::Item)) {
    for item in items {
        if let syn::Item::Mod(module) = item {
            if let Some((_, nested)) = &module.content
                && (include_tests || !is_test_only(&module.attrs))
            {
                visit_items(nested, include_tests, visit);
            }
        } else {
            visit(item);
        }
    }
}

/// Collect the public methods and count matching inherent impls, including empty ones.
fn collect_methods(file: &syn::File, type_name: &str, methods: &mut Vec<String>) -> usize {
    if is_test_only(&file.attrs) {
        return 0;
    }
    let mut found = 0;
    visit_items(&file.items, false, &mut |item| {
        let syn::Item::Impl(block) = item else { return };
        let syn::Type::Path(ty) = block.self_ty.as_ref() else {
            return;
        };
        if block.trait_.is_some()
            || is_test_only(&block.attrs)
            || ty
                .path
                .segments
                .last()
                .is_none_or(|segment| segment.ident != type_name)
        {
            return;
        }
        found += 1;
        for member in &block.items {
            if let syn::ImplItem::Fn(method) = member
                && matches!(method.vis, syn::Visibility::Public(_))
                && !is_test_only(&method.attrs)
            {
                methods.push(format!("{type_name}::{}", method.sig.ident));
            }
        }
    });
    found
}

fn public_methods(type_name: &str) -> Vec<String> {
    let mut methods = Vec::new();
    let blocks: usize = rust_files()
        .iter()
        .map(|path| collect_methods(&parse(path), type_name, &mut methods))
        .sum();
    assert!(blocks > 0, "no inherent impl for {type_name}");
    methods
}

/// Find the unique public enum and read its variant identifiers.
fn variants(type_name: &str) -> Vec<String> {
    let mut variants = Vec::new();
    let mut found = 0;
    for path in rust_files() {
        let file = parse(&path);
        if is_test_only(&file.attrs) {
            continue;
        }
        visit_items(&file.items, false, &mut |item| {
            if let syn::Item::Enum(item) = item
                && item.ident == type_name
                && matches!(item.vis, syn::Visibility::Public(_))
                && !is_test_only(&item.attrs)
            {
                found += 1;
                variants.extend(
                    item.variants
                        .iter()
                        .filter(|variant| !is_test_only(&variant.attrs))
                        .map(|variant| format!("{type_name}::{}", variant.ident)),
                );
            }
        });
    }
    assert_eq!(
        found, 1,
        "expected one public enum {type_name}, found {found}"
    );
    variants
}

/// The session handle's public methods, incoming events and audiences.
fn rust_members() -> BTreeSet<String> {
    let mut members: BTreeSet<_> = public_methods("UiSessionRuntime").into_iter().collect();
    members.extend(variants("UiIncoming"));
    members.extend(variants("UiAudience"));
    members
}

fn has_test(file: &syn::File, name: &str) -> bool {
    let mut found = false;
    visit_items(&file.items, true, &mut |item| {
        if let syn::Item::Fn(function) = item
            && function.sig.ident == name
            && function.attrs.iter().any(|attr| {
                attr.path()
                    .segments
                    .last()
                    .is_some_and(|segment| segment.ident == "test")
            })
        {
            found = true;
        }
    });
    found
}

/// Whether the case `reference` names exists, by the rule the table states.
fn case_exists(reference: &str) -> Result<(), String> {
    let (path, name) = match reference.split_once("::") {
        Some((path, name)) => (path, Some(name)),
        None => (reference, None),
    };
    let full = root().join(path);
    let Some(name) = name else {
        return if full.is_file() {
            Ok(())
        } else {
            Err(format!("{path} does not exist"))
        };
    };
    let source = || std::fs::read_to_string(&full).map_err(|error| format!("{path}: {error}"));
    let found = match Path::new(path).extension().and_then(|e| e.to_str()) {
        Some("rs") => has_test(&parse(&full), name),
        Some("go") => source()?.contains(&format!("func {name}(")),
        Some("py") => source()?.contains(&format!("def {name}(")),
        Some("mjs") => {
            let source = source()?;
            source.contains(&format!("test(\"{name}\""))
                || source.contains(&format!("test('{name}'"))
                || source
                    .lines()
                    .any(|line| line.trim_end() == format!("// case: {name}"))
        }
        _ => {
            return Err(format!(
                "{reference}: no rule names a case in this kind of file"
            ));
        }
    };
    if found {
        Ok(())
    } else {
        Err(format!("{reference}: no case of that name in {path}"))
    }
}

#[test]
fn every_cell_is_supported_with_cases_or_unsupported_with_a_reason() {
    let table = table();
    let layers: BTreeSet<&str> = table["layers"]
        .as_object()
        .expect("the table names its layers")
        .keys()
        .map(String::as_str)
        .collect();
    let mut problems = Vec::new();
    for (primitive, row) in table["primitives"].as_object().unwrap() {
        if row["description"].as_str().is_none_or(str::is_empty) {
            problems.push(format!("{primitive}: no description"));
        }
        let cells = row["layers"].as_object().unwrap();
        let present: BTreeSet<&str> = cells.keys().map(String::as_str).collect();
        if present != layers {
            problems.push(format!(
                "{primitive}: the layers are {present:?}, the table names {layers:?}"
            ));
        }
        for (layer, cell) in cells {
            let here = format!("{primitive} / {layer}");
            match cell["supported"].as_bool() {
                Some(true) => {
                    let cases = cell["cases"].as_array().map_or(&[][..], Vec::as_slice);
                    if cases.is_empty() {
                        problems.push(format!("{here}: supported, but names no case"));
                    }
                    for case in cases {
                        if let Err(problem) = case_exists(case.as_str().unwrap_or_default()) {
                            problems.push(format!("{here}: {problem}"));
                        }
                    }
                    if cell.get("reason").is_some() {
                        problems.push(format!("{here}: a supported cell gives no reason"));
                    }
                }
                Some(false) => {
                    if cell["reason"].as_str().is_none_or(str::is_empty) {
                        problems.push(format!("{here}: unsupported, but gives no reason"));
                    }
                    if cell.get("cases").is_some() {
                        problems.push(format!("{here}: an unsupported cell names no case"));
                    }
                }
                None => problems.push(format!("{here}: `supported` is not true or false")),
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn every_member_of_the_rust_api_belongs_to_a_primitive() {
    let exposed = rust_members();
    let table = table();
    let mut listed = BTreeSet::new();
    for row in table["primitives"].as_object().unwrap().values() {
        for member in row["rust_members"].as_array().unwrap() {
            listed.insert(member.as_str().unwrap().to_owned());
        }
    }
    let unlisted: Vec<&String> = exposed.difference(&listed).collect();
    let stale: Vec<&String> = listed.difference(&exposed).collect();
    assert!(
        unlisted.is_empty(),
        "the Rust API exposes {unlisted:?}, which no primitive in spec/primitive-coverage.json lists: \
         add it to the primitive it belongs to, or a new row with a cell for every layer"
    );
    assert!(
        stale.is_empty(),
        "spec/primitive-coverage.json lists {stale:?}, which the Rust API does not expose"
    );
}

/// The reading of the source is itself checked, so a change of layout cannot
/// make the guard above pass by reading nothing.
#[test]
fn the_rust_api_is_read_from_its_source() {
    let members = rust_members();
    for member in [
        "UiSessionRuntime::publish_value",
        "UiSessionRuntime::recv",
        "UiSessionRuntime::offer_bytes",
        "UiIncoming::Request",
        "UiAudience::Watching",
    ] {
        assert!(
            members.contains(member),
            "{member} is not read from the source"
        );
    }
    assert!(
        !members
            .iter()
            .any(|member| member.ends_with("::admit_with")),
        "a crate-private method is not the public API"
    );
}

#[test]
fn methods_in_every_inherent_impl_block_are_seen() {
    let file = syn::parse_file(
        r#"
        struct Inspector;
        impl Inspector { pub fn first() {} fn hidden() {} pub(crate) fn restricted() {} }
        mod nested {
            impl super::Inspector {
                pub async fn second() {}
                #[cfg(test)] pub fn fixture() {}
            }
        }
        impl Display for Inspector { fn fmt() {} }
        #[cfg(test)] mod tests { impl super::Inspector { pub fn test_only() {} } }
    "#,
    )
    .unwrap();
    let mut methods = Vec::new();
    assert_eq!(collect_methods(&file, "Inspector", &mut methods), 2);
    assert_eq!(methods, ["Inspector::first", "Inspector::second"]);
}

#[test]
fn a_function_without_a_test_attribute_is_not_a_case() {
    let file = syn::parse_file(
        r#"
        #[cfg(test)] mod tests {
            fn helper() {}
            #[tokio::test] async fn real_case() {}
        }
    "#,
    )
    .unwrap();
    assert!(!has_test(&file, "helper"));
    assert!(has_test(&file, "real_case"));
}
