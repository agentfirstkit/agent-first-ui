//! Trusted directory packs: the one mechanism behind every directory a person
//! puts beside something built in to change it.
//!
//! A pack is a directory of files, in a workspace (`.afui/<kind>s/…`) or in the
//! global AFUI configuration (`<kind>s/…`), that stands in for a built-in file
//! by file. Two kinds use it: a Provider UI's frontend, addressed by
//! `provider_slug` and `ui_kind_slug`, and a view template, addressed by its name.
//! Everything that decides whether a pack is used is decided here, once, for
//! both kinds:
//!
//! - **Discovery.** The workspace's pack, then the global one, then none. The
//!   first scope with a directory supplies the whole pack; files are never
//!   mixed between scopes.
//! - **Trust.** A global pack is the person's own configuration and is used as
//!   it is. A workspace pack is another person's checkout until someone trusts
//!   what it holds now: `trust.json` keeps a fingerprint of every file, and any
//!   change to any file withdraws the trust. An untrusted workspace pack does
//!   nothing at all: resolution goes on to the global scope.
//! - **Capture.** Every file is read once, when trust is decided, and what is
//!   served afterwards is exactly what was fingerprinted. A symlink is refused
//!   rather than followed, because a fingerprint covers files, not the places
//!   they point at.
//! - **Overlay.** A pack's file stands in for the built-in file of the same
//!   name; a file the pack does not supply is the built-in's. A file name is
//!   checked before it is looked up: no climbing out, no absolute path, and no
//!   JavaScript, because a pack supplies presentation and never behaviour.
//! - **Safe mode.** Wins before any pack file is opened, so a pack broken badly
//!   enough to stop its consumer is never what the consumer has to read in
//!   order to recover.
//!
//! What a pack's files *mean* — a frontend's manifest and templates, a view
//! template's request and schemas — is the kind's own, and lives with it.
//! Pack directory matching follows the filesystem, including case sensitivity
//! and Unicode normalization.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use walkdir::cursor::Cursor;

use crate::beneath;
use crate::identifier::validate_slug;
use crate::{Error, Result};

/// What a pack stands in for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PackKind {
    /// A Provider UI's frontend, addressed by `provider_slug` and `ui_kind_slug`.
    Frontend,
    /// A view template `afui show` renders, addressed by its name.
    Template,
}

impl PackKind {
    /// The kind's name, as the CLI and the trust store say it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Frontend => "frontend",
            Self::Template => "template",
        }
    }

    /// The file every pack of this kind carries at its root, saying what it is.
    #[must_use]
    pub const fn manifest_file(self) -> &'static str {
        match self {
            Self::Frontend => "frontend.json",
            Self::Template => "template.json",
        }
    }

    /// The directory a scope keeps this kind's packs under.
    const fn directory(self) -> &'static str {
        match self {
            Self::Frontend => "frontends",
            Self::Template => "templates",
        }
    }

    /// The names of an address, in order, as the field names they are checked under.
    const fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Frontend => &["provider_slug", "ui_kind_slug"],
            Self::Template => &["template_slug"],
        }
    }
}

/// Where a pack lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PackScope {
    /// The workspace's `.afui/` directory: used only once trusted.
    Workspace,
    /// The global AFUI configuration directory: the person's own.
    Global,
}

impl PackScope {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Global => "global",
        }
    }

    /// The directory this scope keeps packs under.
    fn base(self, workspace_root: &Path, config_root: &Path) -> PathBuf {
        match self {
            Self::Workspace => Self::workspace_base(workspace_root),
            Self::Global => config_root.to_owned(),
        }
    }

    fn workspace_base(workspace_root: &Path) -> PathBuf {
        workspace_root.join(".afui")
    }
}

/// Which pack: its kind and the slugs that name it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PackAddress {
    kind: PackKind,
    names: Vec<String>,
}

impl PackAddress {
    /// The frontend for one Provider UI.
    pub fn frontend(provider_slug: &str, ui_kind_slug: &str) -> Result<Self> {
        Self::new(PackKind::Frontend, [provider_slug, ui_kind_slug])
    }

    /// The view template called `name`.
    pub fn template(template_slug: &str) -> Result<Self> {
        Self::new(PackKind::Template, [template_slug])
    }

    fn new<'a>(kind: PackKind, names: impl IntoIterator<Item = &'a str>) -> Result<Self> {
        let names: Vec<String> = names.into_iter().map(str::to_owned).collect();
        for (field, name) in kind.fields().iter().zip(&names) {
            validate_slug(field, name)?;
        }
        Ok(Self { kind, names })
    }

    #[must_use]
    pub fn kind(&self) -> PackKind {
        self.kind
    }

    /// The slugs that name the pack, in the kind's order.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// The pack's directory in the workspace scope, under `workspace_root`. It depends on nothing
    /// else: the AFUI configuration is not read.
    #[must_use]
    pub fn workspace_root(&self, workspace_root: &Path) -> PathBuf {
        self.under(&PackScope::workspace_base(workspace_root))
    }

    /// The pack's directory in the global scope, under the AFUI configuration directory
    /// `config_root` ([`global_afui_root`] for the person's own).
    #[must_use]
    pub fn global_root(&self, config_root: &Path) -> PathBuf {
        self.under(config_root)
    }

    /// The pack's directory in `scope`, for a caller that holds both places and goes through
    /// the scopes.
    pub(crate) fn root(
        &self,
        scope: PackScope,
        workspace_root: &Path,
        config_root: &Path,
    ) -> PathBuf {
        self.under(&scope.base(workspace_root, config_root))
    }

    fn under(&self, base: &Path) -> PathBuf {
        self.names
            .iter()
            .fold(base.join(self.kind.directory()), |path, name| {
                path.join(name)
            })
    }
}

// ═══════════════════════════════════════════
// The files of a pack, read once
// ═══════════════════════════════════════════

/// Why a symlink in a pack is refused rather than skipped, worded once for
/// every place that reads one.
const SYMLINK_REFUSAL: &str =
    "it is a symlink, and a trusted fingerprint covers files rather than the places they point at";

/// Why a name listed as a file is refused when what opens there is not one.
const REPLACED_REFUSAL: &str = "it stopped being a file while the pack was read, so what was listed is not what would be served";

/// File extensions a pack may never supply, whatever it calls the file.
///
/// This is the one place "no overridden JavaScript" is enforced rather than
/// described. A consumer's behaviour is its own — typically a nonce-bound
/// trusted runtime its controls are wired to — and that only means anything if
/// a pack cannot ship code of its own beside it. Refusing by extension is
/// deliberately blunt: it is a delivery rule about which bytes may leave this
/// crate, not an attempt to read a language.
const SCRIPT_EXTENSIONS: [&str; 5] = ["js", "mjs", "cjs", "wasm", "jsx"];

/// Every file of a pack, read once, by relative path.
///
/// What is served is exactly what was fingerprinted: a long-running process
/// never reads the directory again, so an edit after trust was decided never
/// reaches anyone, and there is no second path lookup to race.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackFiles {
    files: BTreeMap<String, Arc<[u8]>>,
}

impl PackFiles {
    /// Read every file under `root`. A symlink anywhere is refused.
    ///
    /// The walk opens each directory from its parent's handle and each file is
    /// opened from its directory's, never through a symlink, so a name that
    /// becomes a symlink or stops being a file after it was listed is refused
    /// rather than read through.
    pub fn read(root: &Path) -> Result<Self> {
        let mut files = BTreeMap::new();
        let mut cursor = Cursor::builder()
            .min_depth(1)
            .follow_links(false)
            .build(root);
        while let Some(entry) = cursor.next() {
            let entry =
                entry.map_err(|error| Error::Io(std::io::Error::other(error.to_string())))?;
            let listed = entry.dir_entry();
            let relative = listed.relative_path().to_string_lossy().replace('\\', "/");
            if listed.file_type().is_symlink() {
                return Err(Error::PackFileName {
                    name: relative,
                    reason: SYMLINK_REFUSAL,
                });
            }
            if !listed.file_type().is_file() {
                continue;
            }
            // The cursor keeps every directory it is reading open, so each
            // entry below the root arrives with its directory's handle.
            let directory = entry.parent().ok_or_else(|| {
                Error::Io(std::io::Error::other(format!(
                    "{relative}: its directory is no longer open"
                )))
            })?;
            let mut file =
                beneath::open_file(directory, Path::new(listed.file_name())).map_err(Error::Io)?;
            if !file.metadata().map_err(Error::Io)?.is_file() {
                return Err(Error::PackFileName {
                    name: relative,
                    reason: REPLACED_REFUSAL,
                });
            }
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).map_err(Error::Io)?;
            files.insert(relative, Arc::from(bytes));
        }
        Ok(Self { files })
    }

    /// The hash of every file, by relative path: what the fingerprint is made
    /// of, and what a comparison of two copies reads.
    #[must_use]
    pub fn hashes(&self) -> BTreeMap<String, String> {
        self.files
            .iter()
            .map(|(path, bytes)| (path.clone(), blake3::hash(bytes).to_hex().to_string()))
            .collect()
    }

    /// The trust fingerprint: one digest of every file's path and contents.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        for (path, hash) in self.hashes() {
            hasher.update(path.as_bytes());
            hasher.update(&[0]);
            hasher.update(hash.as_bytes());
            hasher.update(&[0]);
        }
        hasher.finalize().to_hex().to_string()
    }

    /// One file's bytes, or `None` when the pack does not supply it.
    ///
    /// The name goes through the pack file-name rule first, so a name that
    /// climbs out, is absolute, or names a script is refused whether or not a
    /// file by that name exists.
    pub fn get(&self, relative: &str) -> Result<Option<&Arc<[u8]>>> {
        let key = pack_relative_path(relative)?;
        Ok(self.files.get(&key))
    }

    /// Every file below one directory of the pack, sorted, with `/` separators.
    pub fn under(&self, relative: &str) -> Result<Vec<String>> {
        let prefix = if relative.is_empty() {
            String::new()
        } else {
            format!("{}/", pack_relative_path(relative)?.trim_end_matches('/'))
        };
        Ok(self
            .files
            .keys()
            .filter(|name| name.starts_with(&prefix))
            .cloned()
            .collect())
    }
}

/// Turn a file name into the key of a file that cannot leave the pack.
///
/// Every component must be an ordinary name: no absolute root, no `..`, no
/// drive prefix, no backslash. A consumer asks for names it chose itself, but
/// a URL path reaches this through an assets route, so the check belongs here
/// rather than in each caller.
fn pack_relative_path(relative: &str) -> Result<String> {
    let refuse = |reason: &'static str| Error::PackFileName {
        name: relative.to_owned(),
        reason,
    };
    if relative.is_empty() {
        return Err(refuse("it is empty"));
    }
    if relative.contains('\\') {
        return Err(refuse("it contains a backslash"));
    }
    let mut parts = Vec::new();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::ParentDir => return Err(refuse("it climbs out of the pack with `..`")),
            Component::RootDir | Component::Prefix(_) => {
                return Err(refuse("it is an absolute path"));
            }
            Component::CurDir => {}
        }
    }
    let Some(last) = parts.last() else {
        return Err(refuse("it names no file"));
    };
    let extension = Path::new(last)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    if extension.is_some_and(|extension| SCRIPT_EXTENSIONS.contains(&extension.as_str())) {
        return Err(refuse(
            "a pack may not supply JavaScript; behaviour is its consumer's own, and its page \
             binds it with a nonce no pack can forge",
        ));
    }
    Ok(parts.join("/"))
}

// ═══════════════════════════════════════════
// Trust
// ═══════════════════════════════════════════

/// The trust store: one entry per trusted workspace pack, keyed by the pack's
/// own resolved directory.
#[derive(Debug, Default, Serialize, Deserialize)]
struct TrustStore {
    #[serde(default)]
    packs: BTreeMap<String, TrustEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct TrustEntry {
    fingerprint: String,
}

const TRUST_FILE: &str = "trust.json";

fn load_trust(config_root: &Path) -> Result<TrustStore> {
    let path = config_root.join(TRUST_FILE);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(TrustStore::default());
        }
        Err(error) => return Err(Error::Io(error)),
    };
    serde_json::from_slice(&bytes).map_err(|error| Error::PackManifest {
        manifest: TRUST_FILE,
        message: error.to_string(),
        findings: Vec::new(),
    })
}

/// The key `trust.json` records a workspace pack's trust under.
///
/// The pack's own resolved directory, because the same address exists once
/// per workspace: a key of just the address would let enabling one
/// checkout's pack silently revoke another's, and `disable` in one revoke
/// both.
///
/// A pack that has since been deleted still has a key, resolved through the
/// deepest directory that remains, so its trust can be withdrawn rather than
/// waiting for the same files to reappear at that path.
pub(crate) fn workspace_trust_key(root: &Path) -> Result<String> {
    let mut existing = root;
    let mut missing = Vec::new();
    let resolved = loop {
        match fs::canonicalize(existing) {
            Ok(resolved) => break resolved,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) else {
                    return Err(Error::Io(error));
                };
                missing.push(name);
                existing = parent;
            }
            Err(error) => return Err(Error::Io(error)),
        }
    };
    let resolved = missing
        .into_iter()
        .rev()
        .fold(resolved, |path, name| path.join(name));
    Ok(format!("workspace:{}", resolved.to_string_lossy()))
}

/// The fingerprint a person trusted for the pack at `root` in `scope`: what
/// its files have to add up to for it to be used. `None` for a workspace pack
/// nobody trusted; a global pack is the person's own and needs no record.
fn trusted_fingerprint(scope: PackScope, root: &Path, config_root: &Path) -> Result<Trust> {
    match scope {
        PackScope::Global => Ok(Trust::Own),
        PackScope::Workspace => Ok(load_trust(config_root)?
            .packs
            .remove(&workspace_trust_key(root)?)
            .map_or(Trust::None, |entry| Trust::Fingerprint(entry.fingerprint))),
    }
}

/// What trust a pack's place gives it.
enum Trust {
    /// The person's own configuration.
    Own,
    /// Trusted exactly while its files add up to this.
    Fingerprint(String),
    /// Nobody trusted it.
    None,
}

impl Trust {
    /// Whether `files` are what this trust covers: the one trust decision
    /// every kind and every caller goes through.
    fn covers(&self, files: &PackFiles) -> bool {
        match self {
            Self::Own => true,
            Self::Fingerprint(fingerprint) => *fingerprint == files.fingerprint(),
            Self::None => false,
        }
    }
}

// ═══════════════════════════════════════════
// Resolution
// ═══════════════════════════════════════════

/// A trusted pack, captured: where it was found and every file it held then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiPack {
    address: PackAddress,
    scope: PackScope,
    root: PathBuf,
    files: PackFiles,
}

impl UiPack {
    #[must_use]
    pub fn address(&self) -> &PackAddress {
        &self.address
    }

    #[must_use]
    pub fn scope(&self) -> PackScope {
        self.scope
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The files as they were when trust was decided.
    #[must_use]
    pub fn files(&self) -> &PackFiles {
        &self.files
    }
}

/// What resolving an address found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackResolution {
    /// The pack to use, or `None` for the built-in.
    pub pack: Option<UiPack>,
    /// A workspace pack that was passed over because nobody trusts what it
    /// holds now, so a consumer with nothing else to use can say so.
    pub untrusted: Option<PathBuf>,
}

/// Find the pack that stands in for `address`: the trusted workspace pack,
/// else the global one, else none. Safe mode finds none without opening
/// anything.
pub fn resolve_pack(
    address: &PackAddress,
    workspace_root: &Path,
    config_root: &Path,
    safe_mode: bool,
) -> Result<PackResolution> {
    let mut resolution = PackResolution {
        pack: None,
        untrusted: None,
    };
    if safe_mode {
        return Ok(resolution);
    }
    for scope in [PackScope::Workspace, PackScope::Global] {
        let root = address.root(scope, workspace_root, config_root);
        if !root.is_dir() {
            continue;
        }
        let trust = trusted_fingerprint(scope, &root, config_root)?;
        // A workspace pack nobody trusts does nothing at all, so its files are
        // not even read: whatever they hold, a link included, cannot stop the
        // built-in from serving. Read and no longer what was trusted, it does
        // nothing either.
        let files = match trust {
            Trust::None => None,
            Trust::Fingerprint(_) => PackFiles::read(&root)
                .ok()
                .filter(|files| trust.covers(files)),
            Trust::Own => Some(PackFiles::read(&root)?),
        };
        let Some(files) = files else {
            resolution.untrusted = Some(root);
            continue;
        };
        resolution.pack = Some(UiPack {
            address: address.clone(),
            scope,
            root,
            files,
        });
        break;
    }
    Ok(resolution)
}

/// One pack in one scope, as it is now, trusted or not: what `check`, `list`
/// and `enable` read. `files` is `None` when there is no directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackInspection {
    pub address: PackAddress,
    pub scope: PackScope,
    pub root: PathBuf,
    pub files: Option<PackFiles>,
    /// Whether resolution would use these files as they are now.
    pub trusted: bool,
}

impl PackInspection {
    /// The fingerprint of the files as they are now.
    #[must_use]
    pub fn fingerprint(&self) -> Option<String> {
        self.files.as_ref().map(PackFiles::fingerprint)
    }
}

/// Read one pack in one scope and judge its trust the way resolution does.
pub fn inspect_pack(
    address: &PackAddress,
    scope: PackScope,
    workspace_root: &Path,
    config_root: &Path,
) -> Result<PackInspection> {
    let root = address.root(scope, workspace_root, config_root);
    let (files, trusted) = if root.is_dir() {
        let files = PackFiles::read(&root)?;
        let trusted = trusted_fingerprint(scope, &root, config_root)?.covers(&files);
        (Some(files), trusted)
    } else {
        (None, false)
    };
    Ok(PackInspection {
        address: address.clone(),
        scope,
        root,
        files,
        trusted,
    })
}

/// Every pack of `kind` in one scope, by address. A directory whose name is
/// not a valid slug is not a pack and is not listed.
#[must_use]
pub fn list_packs(
    kind: PackKind,
    scope: PackScope,
    workspace_root: &Path,
    config_root: &Path,
) -> Vec<PackAddress> {
    fn directories(path: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(path).map_or_default(|entries| {
            entries
                .filter_map(std::result::Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .filter_map(|entry| entry.file_name().into_string().ok())
                .collect()
        });
        names.sort();
        names
    }
    let base = scope
        .base(workspace_root, config_root)
        .join(kind.directory());
    let mut prefixes: Vec<Vec<String>> = vec![Vec::new()];
    for _ in kind.fields() {
        prefixes = prefixes
            .into_iter()
            .flat_map(|prefix| {
                let path = prefix
                    .iter()
                    .fold(base.clone(), |path, name| path.join(name));
                directories(&path).into_iter().map(move |name| {
                    let mut next = prefix.clone();
                    next.push(name);
                    next
                })
            })
            .collect();
    }
    prefixes
        .into_iter()
        .filter_map(|names| PackAddress::new(kind, names.iter().map(String::as_str)).ok())
        .collect()
}

/// How the workspace and the global copy of one pack differ, by relative path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackDiff {
    pub changed: Vec<String>,
    pub only_workspace: Vec<String>,
    pub only_global: Vec<String>,
}

impl PackDiff {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.only_workspace.is_empty() && self.only_global.is_empty()
    }
}

/// Compare the workspace's and the global copy of one pack. A scope with no
/// directory holds no files.
pub fn diff_pack(
    address: &PackAddress,
    workspace_root: &Path,
    config_root: &Path,
) -> Result<PackDiff> {
    let hashes = |scope| -> Result<BTreeMap<String, String>> {
        let root = address.root(scope, workspace_root, config_root);
        if !root.exists() {
            return Ok(BTreeMap::new());
        }
        Ok(PackFiles::read(&root)?.hashes())
    };
    let workspace = hashes(PackScope::Workspace)?;
    let global = hashes(PackScope::Global)?;
    let mut diff = PackDiff::default();
    for path in workspace
        .keys()
        .chain(global.keys())
        .collect::<BTreeSet<_>>()
    {
        match (workspace.get(path), global.get(path)) {
            (Some(left), Some(right)) if left != right => diff.changed.push(path.clone()),
            (Some(_), None) => diff.only_workspace.push(path.clone()),
            (None, Some(_)) => diff.only_global.push(path.clone()),
            _ => {}
        }
    }
    Ok(diff)
}

/// Read, change and replace the trust store as one step.
///
/// Two `enable`s run side by side would otherwise each read the old store and
/// the last rename would drop the other's entry, after both had reported
/// trusted. The lock lives in a file of its own because the store itself is
/// replaced by a rename, and a lock on a replaced file guards nothing.
fn update_trust<T>(config_root: &Path, change: impl FnOnce(&mut TrustStore) -> T) -> Result<T> {
    fs::create_dir_all(config_root).map_err(Error::Io)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(config_root.join("trust.lock"))
        .map_err(Error::Io)?;
    lock.lock().map_err(Error::Io)?;
    let mut trust = load_trust(config_root)?;
    let changed = change(&mut trust);
    let mut bytes = serde_json::to_vec_pretty(&trust).map_err(|error| Error::PackManifest {
        manifest: TRUST_FILE,
        message: error.to_string(),
        findings: Vec::new(),
    })?;
    bytes.push(b'\n');
    crate::private_file::write_private(&config_root.join(TRUST_FILE), &bytes)?;
    Ok(changed)
}

/// Trust the workspace pack at `root` as it is now, and return what it is
/// now. The files are read exactly as resolution reads them, so a pack that
/// would not load — a symlink in it, say — is refused rather than trusted.
pub fn enable_pack(
    address: &PackAddress,
    workspace_root: &Path,
    config_root: &Path,
) -> Result<PackInspection> {
    let mut inspection = inspect_pack(address, PackScope::Workspace, workspace_root, config_root)?;
    let Some(fingerprint) = inspection.fingerprint() else {
        return Err(Error::PackMissing {
            kind: address.kind().as_str(),
            root: inspection.root,
        });
    };
    let key = workspace_trust_key(&inspection.root)?;
    update_trust(config_root, |trust| {
        trust.packs.insert(key, TrustEntry { fingerprint });
    })?;
    inspection.trusted = true;
    Ok(inspection)
}

/// Withdraw trust from the workspace pack at `address`, whether or not its
/// files are still there. `true` when there was trust to withdraw.
pub fn disable_pack(
    address: &PackAddress,
    workspace_root: &Path,
    config_root: &Path,
) -> Result<bool> {
    let root = address.workspace_root(workspace_root);
    let key = workspace_trust_key(&root)?;
    update_trust(config_root, |trust| trust.packs.remove(&key).is_some())
}

// ═══════════════════════════════════════════
// The configuration directory
// ═══════════════════════════════════════════

/// The global AFUI configuration directory: the launch file's
/// `config_directory_path`, else the system default.
pub fn global_afui_root() -> Result<PathBuf> {
    let configured =
        crate::UiLaunchFile::from_env()?.and_then(|launch| launch.config_directory_path);
    if let Some(root) = configured {
        return Ok(root);
    }
    default_afui_root()
}

pub(crate) fn default_afui_root() -> Result<PathBuf> {
    dirs::config_dir()
        .map(|root| root.join("afui"))
        .ok_or(Error::ConfigDirectoryUnavailable)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn pack(workspace: &Path, config: &Path, address: &PackAddress, scope: PackScope) -> PathBuf {
        let root = address.root(scope, workspace, config);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(address.kind().manifest_file()), "{}").unwrap();
        root
    }

    /// Each scope's directory is named from its own place alone.
    #[test]
    fn a_scope_directory_needs_only_its_own_place() {
        let frontend = PackAddress::frontend("reviewer", "inbox").unwrap();
        let template = PackAddress::template("console").unwrap();
        let (workspace, config) = (Path::new("/work"), Path::new("/config"));
        for address in [&frontend, &template] {
            assert_eq!(
                address.workspace_root(workspace),
                address.root(PackScope::Workspace, workspace, config)
            );
            assert_eq!(
                address.global_root(config),
                address.root(PackScope::Global, workspace, config)
            );
        }
        assert_eq!(
            frontend.workspace_root(workspace),
            Path::new("/work/.afui")
                .join(PackKind::Frontend.directory())
                .join("reviewer")
                .join("inbox")
        );
        assert_eq!(
            template.global_root(config),
            Path::new("/config")
                .join(PackKind::Template.directory())
                .join("console")
        );
    }

    fn trust(config: &Path, root: &Path) {
        let fingerprint = PackFiles::read(root).unwrap().fingerprint();
        fs::write(
            config.join(TRUST_FILE),
            serde_json::json!({"packs": {workspace_trust_key(root).unwrap(): {"fingerprint": fingerprint}}})
                .to_string(),
        )
        .unwrap();
    }

    /// The rules are the pack's, not the kind's: each one holds for every kind.
    #[test]
    fn every_kind_resolves_trusts_and_refuses_the_same_way() {
        for address in [
            PackAddress::frontend("reviewer", "console").unwrap(),
            PackAddress::template("inspector").unwrap(),
        ] {
            let workspace = tempfile::tempdir().unwrap();
            let config = tempfile::tempdir().unwrap();
            let (workspace, config) = (workspace.path(), config.path());
            let resolve = || resolve_pack(&address, workspace, config, false).unwrap();
            assert_eq!(
                resolve(),
                PackResolution {
                    pack: None,
                    untrusted: None
                }
            );

            // A global pack is the person's own and is used as it is.
            let global = pack(workspace, config, &address, PackScope::Global);
            assert_eq!(resolve().pack.unwrap().scope(), PackScope::Global);

            // An untrusted workspace pack does nothing: the global one serves.
            let local = pack(workspace, config, &address, PackScope::Workspace);
            let resolved = resolve();
            assert_eq!(resolved.pack.unwrap().root(), global);
            assert_eq!(resolved.untrusted.as_deref(), Some(local.as_path()));

            // Trusted, it serves; one changed byte anywhere withdraws that.
            trust(config, &local);
            assert_eq!(resolve().pack.unwrap().scope(), PackScope::Workspace);
            fs::write(local.join("note.css"), "x").unwrap();
            assert_eq!(resolve().pack.unwrap().scope(), PackScope::Global);

            // Safe mode opens nothing.
            assert_eq!(
                resolve_pack(&address, workspace, config, true)
                    .unwrap()
                    .pack,
                None
            );

            // Names are checked before they are looked up.
            let files = PackFiles::read(&global).unwrap();
            for (name, needle) in [
                ("app.js", "JavaScript"),
                ("../x.css", ".."),
                ("/etc/passwd", "absolute"),
                ("", "empty"),
            ] {
                let error = files.get(name).unwrap_err();
                assert!(error.to_string().contains(needle), "{name}: {error}");
            }

            // A symlink is refused, naming the file — and an untrusted
            // workspace pack holding one is not even read.
            #[cfg(unix)]
            {
                fs::remove_dir_all(&local).unwrap();
                let local = pack(workspace, config, &address, PackScope::Workspace);
                std::os::unix::fs::symlink(global.join("note.css"), local.join("link.css"))
                    .unwrap();
                assert_eq!(resolve().pack.unwrap().scope(), PackScope::Global);
                fs::write(config.join(TRUST_FILE), "{}").unwrap();
                assert_eq!(resolve().pack.unwrap().scope(), PackScope::Global);
                std::os::unix::fs::symlink(local.join("note.css"), global.join("link.css"))
                    .unwrap();
                let error = resolve_pack(&address, workspace, config, false).unwrap_err();
                assert!(error.to_string().contains("link.css"), "{error}");
                assert!(error.to_string().contains("symlink"), "{error}");
            }
        }
    }

    #[test]
    fn listing_finds_each_kinds_addresses() {
        let workspace = tempfile::tempdir().unwrap();
        let config = tempfile::tempdir().unwrap();
        let frontend = PackAddress::frontend("审阅器", "Console.v1").unwrap();
        let template = PackAddress::template("模板.v1").unwrap();
        pack(
            workspace.path(),
            config.path(),
            &frontend,
            PackScope::Workspace,
        );
        pack(
            workspace.path(),
            config.path(),
            &template,
            PackScope::Workspace,
        );
        fs::create_dir_all(workspace.path().join(".afui/templates/Not An Id")).unwrap();
        let listed = |kind| list_packs(kind, PackScope::Workspace, workspace.path(), config.path());
        assert_eq!(listed(PackKind::Frontend), [frontend]);
        assert_eq!(listed(PackKind::Template), [template]);
    }

    #[test]
    fn the_fingerprint_changes_with_any_file() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("frontend.json"), b"one").unwrap();
        let first = PackFiles::read(directory.path()).unwrap().fingerprint();
        fs::write(directory.path().join("frontend.json"), b"two").unwrap();
        assert_ne!(
            first,
            PackFiles::read(directory.path()).unwrap().fingerprint()
        );
    }
}
