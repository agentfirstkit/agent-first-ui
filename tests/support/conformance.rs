//! The renderer conformance cases, read the way a renderer that is not written in Rust reads them: from the
//! manifest, which lists every case by path and content hash. A case whose bytes do not match its hash is not the
//! published one, and the manifest is the only place a path comes from.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub struct Case {
    pub path: String,
    pub body: Value,
}

pub fn directory() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("spec/afui-view-v1/conformance/renderer")
}

pub fn manifest() -> Value {
    let bytes =
        std::fs::read(directory().join("manifest.json")).expect("the manifest is generated");
    serde_json::from_slice(&bytes).expect("the manifest is JSON")
}

fn verified(relative: &str, expected: &str) -> Vec<u8> {
    let bytes = std::fs::read(directory().join(relative))
        .unwrap_or_else(|error| panic!("{relative} is listed in the manifest: {error}"));
    let actual: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(actual, expected, "{relative} is not the published file");
    bytes
}

/// Every case the manifest lists, each checked against its hash.
pub fn cases() -> Vec<Case> {
    manifest()["cases"]
        .as_array()
        .expect("the manifest lists cases")
        .iter()
        .map(|entry| {
            let path = entry["path"].as_str().expect("an entry has a path");
            let bytes = verified(path, entry["sha256"].as_str().expect("an entry has a hash"));
            Case {
                path: path.to_owned(),
                body: serde_json::from_slice(&bytes).expect("a case is JSON"),
            }
        })
        .collect()
}
