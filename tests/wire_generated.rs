//! What the protocol files under `spec/` generate must be what is checked in:
//! the Rust of the session protocol (`src/wire/session.rs`) and of the control
//! protocol (`src/wire/control.rs`), and the session schema table the page
//! kernel encodes and decodes with (a generated block of
//! `src/page_runtime/kernel.js`). The kernel speaks the session protocol only,
//! so the control protocol has no table there. Set `AFUI_WIRE_REGENERATE=1` to
//! overwrite them; `scripts/test.sh generate` does.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use prost_reflect::{Cardinality, DescriptorPool, Kind, MessageDescriptor};

const SESSION: &str = "afui-session-v2/session.proto";
const CONTROL: &str = "afui-control-v1/control.proto";
const ERRORS: &str = "afui-session-v2/errors.json";
const KERNEL: &str = "src/page_runtime/kernel.js";
const BEGIN: &str = "    // BEGIN GENERATED wire-schema: scripts/test.sh generate\n";
const END: &str = "    // END GENERATED wire-schema\n";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The Rust one package generates. Control refers to the session
/// messages included by `wire.rs`.
fn rust(file: &str, package: &str) -> Vec<u8> {
    let out = std::env::temp_dir().join(format!("afui-wire-{}-{package}", std::process::id()));
    std::fs::create_dir_all(&out).expect("tempdir");
    let mut config = prost_build::Config::new();
    config.out_dir(&out).btree_map(["."]);
    if package != "afui.session.v2" {
        config.extern_path(".afui.session.v2", "crate::wire");
    }
    config
        .compile_fds(protox::compile([file], [root().join("spec")]).expect("compile proto"))
        .expect("generate");
    let fresh = std::fs::read(out.join(format!("{package}.rs"))).expect("generated file");
    std::fs::remove_dir_all(&out).ok();
    fresh
}

/// An enum value's word: its name without the enum's own prefix, lowercase
/// (`DISPOSITION_NEW` is `new`).
fn word(enum_name: &str, value: &str) -> String {
    let mut prefix = String::new();
    for (index, character) in enum_name.chars().enumerate() {
        if character.is_uppercase() && index > 0 {
            prefix.push('_');
        }
        prefix.push(character.to_ascii_uppercase());
    }
    prefix.push('_');
    value
        .strip_prefix(&prefix)
        .unwrap_or_else(|| panic!("{value} does not start with {prefix}"))
        .to_ascii_lowercase()
}

/// A type's name relative to the package, nested names joined by `.`.
fn local(full_name: &str, package: &str) -> String {
    full_name
        .strip_prefix(package)
        .and_then(|rest| rest.strip_prefix('.'))
        .unwrap_or(full_name)
        .to_owned()
}

fn message_rows(message: &MessageDescriptor, package: &str, out: &mut Vec<String>) {
    let mut fields = Vec::new();
    let mut oneof = Vec::new();
    for field in message.fields() {
        let label = if field.is_map() {
            2
        } else if field.cardinality() == Cardinality::Repeated {
            1
        } else {
            0
        };
        let kind = match field.kind() {
            Kind::Message(inner) => local(inner.full_name(), package),
            Kind::Enum(inner) => local(inner.full_name(), package),
            Kind::String => "string".to_owned(),
            Kind::Bytes => "bytes".to_owned(),
            Kind::Bool => "bool".to_owned(),
            Kind::Uint32 => "uint32".to_owned(),
            Kind::Uint64 => "uint64".to_owned(),
            other => panic!("the kernel codec has no {other:?}"),
        };
        fields.push(format!(
            "[{},\"{}\",\"{kind}\",{label}]",
            field.number(),
            field.name()
        ));
        if field.containing_oneof().is_some() {
            oneof.push(format!("\"{}\"", field.name()));
        }
    }
    out.push(format!(
        "      \"{}\": {{fields: [{}], oneof: [{}]}},",
        local(message.full_name(), package),
        fields.join(","),
        oneof.join(",")
    ));
    for nested in message.child_messages() {
        message_rows(&nested, package, out);
    }
}

/// The kernel's table: every message of the session package with its fields
/// as `[number, name, type, label]` (label 0 singular, 1 repeated, 2 map), and
/// every enum as its words by number.
fn kernel_table() -> String {
    let pool = DescriptorPool::from_file_descriptor_set(
        protox::compile([SESSION], [root().join("spec")]).expect("compile proto"),
    )
    .expect("pool");
    let package = "afui.session.v2";
    let mut messages = Vec::new();
    for message in pool.all_messages() {
        if message.parent_message().is_none() && message.package_name() == package {
            message_rows(&message, package, &mut messages);
        }
    }
    let mut enums = Vec::new();
    for descriptor in pool.all_enums() {
        if descriptor.package_name() != package {
            continue;
        }
        let words: Vec<String> = descriptor
            .values()
            .enumerate()
            .map(|(index, value)| {
                assert_eq!(
                    value.number(),
                    i32::try_from(index).unwrap(),
                    "{} numbers its values from zero without gaps",
                    descriptor.full_name()
                );
                format!("\"{}\"", word(descriptor.name(), value.name()))
            })
            .collect();
        enums.push(format!(
            "      \"{}\": [{}],",
            local(descriptor.full_name(), package),
            words.join(",")
        ));
    }
    let mut out = String::new();
    let _ = writeln!(out, "    const schemas = {{");
    for row in messages {
        let _ = writeln!(out, "{row}");
    }
    let _ = writeln!(out, "    }};");
    let _ = writeln!(out, "    const enums = {{");
    for row in enums {
        let _ = writeln!(out, "{row}");
    }
    let _ = writeln!(out, "    }};");
    out
}

fn error_table() -> String {
    let source = std::fs::read(root().join("spec").join(ERRORS)).expect("read error catalog");
    let catalog: serde_json::Value = serde_json::from_slice(&source).expect("parse error catalog");
    let mut output = String::from("    const errorCodes = {\n");
    for (code, entry) in catalog["errors"].as_object().expect("error entries") {
        let class = entry["class"].as_str().expect("error class");
        let retryable = entry["retryable"].as_bool().expect("error retryability");
        writeln!(
            output,
            "      {code:?}: {{class: {class:?}, retryable: {retryable}}},"
        )
        .expect("write error entry");
    }
    output.push_str("    };\n");
    output
}

fn kernel_with(table: &str, kernel: &str, begin: &str, end: &str) -> String {
    let start = kernel.find(begin).expect("kernel begin marker") + begin.len();
    let stop = kernel.find(end).expect("kernel end marker");
    format!("{}{table}{}", &kernel[..start], &kernel[stop..])
}

fn check(target: &Path, fresh: &[u8], source: &str) {
    if std::env::var_os("AFUI_WIRE_REGENERATE").is_some() {
        std::fs::write(target, fresh).expect("write generated file");
        return;
    }
    let checked_in = std::fs::read(target).unwrap_or_default();
    assert!(
        checked_in == fresh,
        "{} differs from what {source} generates; rerun this test with \
         AFUI_WIRE_REGENERATE=1 to overwrite it",
        target.display()
    );
}

#[test]
fn generated_code_matches_the_protocols() {
    check(
        &root().join("src/wire/session.rs"),
        &rust(SESSION, "afui.session.v2"),
        SESSION,
    );
    check(
        &root().join("src/wire/control.rs"),
        &rust(CONTROL, "afui.control.v1"),
        CONTROL,
    );
    let kernel_path = root().join(KERNEL);
    let kernel = std::fs::read_to_string(&kernel_path).expect("kernel");
    let kernel = kernel_with(&kernel_table(), &kernel, BEGIN, END);
    let kernel = kernel_with(
        &error_table(),
        &kernel,
        "    // BEGIN GENERATED error-codes: scripts/test.sh generate\n",
        "    // END GENERATED error-codes\n",
    );
    check(
        &kernel_path,
        kernel.as_bytes(),
        "session schema and error catalog",
    );
}

#[test]
fn the_kernel_carries_no_control_schema() {
    let kernel = std::fs::read_to_string(root().join(KERNEL)).expect("kernel");
    assert!(
        !kernel.contains("afui.control"),
        "the kernel names the control package"
    );
    for name in ["\"Session\"", "\"Server\"", "\"Attend\"", "\"Reply\""] {
        assert!(
            !kernel.contains(name),
            "the kernel carries the control message {name}"
        );
    }
}

/// A host method is one field of `HostMethod` and its answer the field of the
/// same name in `HostResult`; the name a host declares in its hello is that
/// field name, and the Rust name of every method is read from it.
#[cfg(feature = "web")]
#[test]
fn every_host_method_has_one_name_and_one_answer() {
    use agent_first_ui::wire::{FocusRequest, OpenExternalRequest, host_method::Method};

    let pool = DescriptorPool::from_file_descriptor_set(
        protox::compile([SESSION], [root().join("spec")]).expect("compile proto"),
    )
    .expect("pool");
    let names = |message: &str| -> Vec<String> {
        pool.get_message_by_name(&format!("afui.session.v2.{message}"))
            .expect(message)
            .fields()
            .map(|field| field.name().to_owned())
            .collect()
    };
    let methods = names("HostMethod");
    assert_eq!(methods, names("HostResult"));
    // Adding a method without naming it fails to build, by the exhaustive
    // match in `name`; naming it differently from its field fails here.
    let rust: Vec<String> = [
        Method::Focus(FocusRequest::default()),
        Method::OpenExternal(OpenExternalRequest::default()),
    ]
    .iter()
    .map(|method| method.name().to_owned())
    .collect();
    assert_eq!(methods, rust);
}
