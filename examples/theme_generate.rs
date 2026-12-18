//! Writes or checks the files generated from the theme parameter table, and
//! checks that the page stylesheets write no presentation value of their own.
//!
//!   cargo run --example theme_generate -- --write   (scripts/test.sh generate)
//!   cargo run --example theme_generate -- --check   (scripts/test.sh static)

// A build tool run by `scripts/test.sh`, not a runtime: it reports to a
// person on stderr and stops on an I/O failure.
#![allow(clippy::print_stderr, clippy::disallowed_macros, clippy::expect_used)]

use std::path::Path;
use std::process::ExitCode;

use sha2::{Digest, Sha256};

use agent_first_ui::theme::generate::{
    BLOCKS, CONFORMANCE_ROOT, SCANNED_STYLESHEETS, VOCABULARY_PATH, conformance_files,
    replace_block, scan_literals, vocabulary_json,
};

fn main() -> ExitCode {
    let write = match std::env::args().nth(1).as_deref() {
        Some("--write") => true,
        Some("--check") => false,
        _ => {
            eprintln!("usage: theme_generate --write|--check");
            return ExitCode::from(2);
        }
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut problems = Vec::new();
    let mut files: Vec<(&str, String)> = Vec::new();
    for block in BLOCKS {
        let current = match files.iter().position(|(path, _)| *path == block.path) {
            Some(index) => files[index].1.clone(),
            None => std::fs::read_to_string(root.join(block.path)).unwrap_or_default(),
        };
        match replace_block(&current, block, &(block.render)()) {
            Ok(fresh) => {
                if let Some(index) = files.iter().position(|(path, _)| *path == block.path) {
                    files[index].1 = fresh;
                } else {
                    files.push((block.path, fresh));
                }
            }
            Err(error) => problems.push(error),
        }
    }
    files.push((VOCABULARY_PATH, vocabulary_json()));
    let mut files: Vec<(String, String)> = files
        .into_iter()
        .map(|(path, text)| (path.to_owned(), text))
        .collect();
    let sha256 = |bytes: &[u8]| {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    match conformance_files(root, &sha256) {
        Ok(cases) => {
            // A case file that no theme and view produce any more is stale too.
            let generated: Vec<&str> = cases.iter().map(|(path, _)| path.as_str()).collect();
            let directory = root.join(CONFORMANCE_ROOT).join("cases");
            for entry in std::fs::read_dir(&directory)
                .into_iter()
                .flatten()
                .flatten()
            {
                let path = format!(
                    "{CONFORMANCE_ROOT}/cases/{}",
                    entry.file_name().to_string_lossy()
                );
                if !generated.contains(&path.as_str()) {
                    if write {
                        std::fs::remove_file(entry.path()).expect("remove a stale case");
                    } else {
                        problems.push(format!("{path} is stale: run scripts/test.sh generate"));
                    }
                }
            }
            files.extend(cases);
        }
        Err(error) => problems.push(error),
    }
    for (path, fresh) in &files {
        let target = root.join(path);
        let current = std::fs::read_to_string(&target).unwrap_or_default();
        if current == *fresh {
            continue;
        }
        if write {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).expect("create the directory");
            }
            std::fs::write(&target, fresh).expect("write the generated file");
        } else {
            problems.push(format!("{path} is stale: run scripts/test.sh generate"));
        }
    }
    if !write {
        for path in SCANNED_STYLESHEETS {
            let css = std::fs::read_to_string(root.join(path)).unwrap_or_default();
            for literal in scan_literals(&css) {
                problems.push(format!(
                    "{path}:{}: presentation literal `{}`; read a theme parameter instead",
                    literal.line, literal.text
                ));
            }
        }
    }
    for problem in &problems {
        eprintln!("{problem}");
    }
    if problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
