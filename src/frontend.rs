use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::app_icon::APP_ICON_ASSET_PATH;
#[cfg(not(feature = "template"))]
use crate::identifier::validate_key;
use crate::pack::{PackAddress, PackKind, PackScope, UiPack, global_afui_root, resolve_pack};
use crate::{Error, Result, UiAppIcon};

/// The sentence every "this frontend will not load" error ends with.
///
/// Providers attach it as the hint on their own error type. It exists as one
/// constant because the way out has to be the same sentence everywhere: a
/// person reading it has already lost the UI they expected, and a second
/// vocabulary for the escape hatch is the last thing that helps.
pub const SAFE_MODE_HINT: &str = "Fix the frontend with `afui frontend check`, or run \
     `afui frontend check --safe-mode` to check the Provider's built-in UI.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FrontendManifest {
    #[schemars(extend("format" = "opaque-key"))]
    pub frontend_id: String,
    /// The Provider API the frontend is written for, `major.minor`. It is
    /// served by a Provider whose own API version satisfies it.
    pub ui_api_version: crate::UiVersion,
}

/// Where the frontend serving a Provider UI came from, and what it says it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendLocation {
    pub scope: PackScope,
    pub root: PathBuf,
    pub manifest: FrontendManifest,
}

pub fn parse_frontend_manifest(bytes: &[u8]) -> Result<FrontendManifest> {
    #[cfg(feature = "template")]
    {
        crate::schema::decode_local(bytes, crate::schema::FRONTEND_ID).map_err(|error| {
            let (message, findings) = match error {
                crate::schema::LocalDecodeError::Json(source) => (source.to_string(), Vec::new()),
                crate::schema::LocalDecodeError::Findings(findings) => (
                    "schema validation failed".to_owned(),
                    findings.into_iter().map(Into::into).collect(),
                ),
            };
            Error::PackManifest {
                manifest: PackKind::Frontend.manifest_file(),
                message,
                findings,
            }
        })
    }
    #[cfg(not(feature = "template"))]
    {
        let manifest: FrontendManifest =
            serde_json::from_slice(bytes).map_err(|error| Error::PackManifest {
                manifest: PackKind::Frontend.manifest_file(),
                message: error.to_string(),
                findings: Vec::new(),
            })?;
        validate_key("frontend_id", &manifest.frontend_id)?;
        Ok(manifest)
    }
}

// ═══════════════════════════════════════════
// Delivery: which bytes a Provider UI is built from
// ═══════════════════════════════════════════

/// Where one Provider UI's files come from: a person's override, or nowhere.
///
/// This is the frontend kind of a [trusted directory pack](crate::pack): the
/// discovery, trust, capture, per-file overlay and safe mode are the pack's,
/// shared with every other kind. What this adds is what a frontend's files
/// mean — its manifest, the `ui_api_version` it must agree with, its icon and
/// its `assets/` — and the errors that name safe mode. It never renders, never
/// templates, and never sees a domain value: the Provider reads
/// [`UiFrontend::text`] for a file it knows the meaning of, falls back to its
/// own built-in when the answer is `None`, and does the rendering itself.
///
/// The overlay is per file, not per directory. Replacing a directory would
/// make a person who wants to change one page responsible for shipping every
/// other file the Provider ships — a full set of language packs, say — so a
/// one-page customisation would silently delete i18n.
#[derive(Debug, Clone)]
pub struct UiFrontend {
    provider_slug: String,
    ui_kind_slug: String,
    ui_api_version: crate::UiVersion,
    location: Option<FrontendLocation>,
    /// The trusted pack, captured when trust was decided.
    pack: Option<UiPack>,
}

impl UiFrontend {
    /// Resolve the frontend serving this `ui_kind_slug`.
    ///
    /// `ui_api_version` is the version of the Provider's own frontend API —
    /// the shape of the document its templates render against, the hooks its
    /// runtime binds, the files it will ask for. AFUI does not know what any of
    /// that means; it holds the frontend to the one version rule: the Provider
    /// serves a frontend written for the same major version and a minor
    /// version no higher than its own.
    pub fn resolve(
        workspace_root: &Path,
        provider_slug: &str,
        ui_kind_slug: &str,
        ui_api_version: crate::UiVersion,
    ) -> Result<Self> {
        Self::resolve_with_safe_mode(
            workspace_root,
            provider_slug,
            ui_kind_slug,
            ui_api_version,
            false,
        )
    }

    /// Resolve the frontend with an explicit safe-mode setting.
    ///
    /// Safe mode wins before any frontend file is opened, so a frontend broken
    /// badly enough to stop the Provider cannot also be what the Provider has
    /// to read in order to recover.
    pub fn resolve_with_safe_mode(
        workspace_root: &Path,
        provider_slug: &str,
        ui_kind_slug: &str,
        ui_api_version: crate::UiVersion,
        safe_mode: bool,
    ) -> Result<Self> {
        Self::resolve_inner(
            workspace_root,
            provider_slug,
            ui_kind_slug,
            ui_api_version,
            safe_mode,
            global_afui_root,
        )
    }

    /// Resolve with the global AFUI configuration read from `config_root`,
    /// not from the launch file or the machine default. A host that serves
    /// sessions of several owners from one process cannot name that directory
    /// with a process-wide setting, so each session names it.
    pub fn resolve_with_config_root(
        workspace_root: &Path,
        provider_slug: &str,
        ui_kind_slug: &str,
        ui_api_version: crate::UiVersion,
        safe_mode: bool,
        config_root: &Path,
    ) -> Result<Self> {
        Self::resolve_inner(
            workspace_root,
            provider_slug,
            ui_kind_slug,
            ui_api_version,
            safe_mode,
            || Ok(config_root.to_owned()),
        )
    }

    fn resolve_inner(
        workspace_root: &Path,
        provider_slug: &str,
        ui_kind_slug: &str,
        ui_api_version: crate::UiVersion,
        safe_mode: bool,
        config_root: impl FnOnce() -> Result<PathBuf>,
    ) -> Result<Self> {
        let built_in = |location, pack| Self {
            provider_slug: provider_slug.to_owned(),
            ui_kind_slug: ui_kind_slug.to_owned(),
            ui_api_version,
            location,
            pack,
        };
        if safe_mode {
            return Ok(built_in(None, None));
        }
        let captured = (|| {
            let address = PackAddress::frontend(provider_slug, ui_kind_slug)?;
            let Some(pack) = resolve_pack(&address, workspace_root, &config_root()?, false)?.pack
            else {
                return Ok(None);
            };
            let manifest = pack
                .files()
                .get(PackKind::Frontend.manifest_file())?
                .ok_or_else(|| Error::PackManifest {
                    manifest: PackKind::Frontend.manifest_file(),
                    message: "the frontend has no manifest".to_owned(),
                    findings: Vec::new(),
                })?;
            let location = FrontendLocation {
                scope: pack.scope(),
                root: pack.root().to_owned(),
                manifest: parse_frontend_manifest(manifest)?,
            };
            Ok(Some((location, pack)))
        })()
        .map_err(|error: Error| Error::FrontendUnreadable {
            provider_slug: provider_slug.to_owned(),
            ui_kind_slug: ui_kind_slug.to_owned(),
            message: error.to_string(),
        })?;
        let Some((location, pack)) = captured else {
            return Ok(built_in(None, None));
        };
        if !ui_api_version.satisfies(location.manifest.ui_api_version) {
            return Err(Error::FrontendIncompatible {
                provider_slug: provider_slug.to_owned(),
                ui_kind_slug: ui_kind_slug.to_owned(),
                frontend_id: location.manifest.frontend_id,
                declared: location.manifest.ui_api_version,
                implemented: ui_api_version,
            });
        }
        Ok(built_in(Some(location), Some(pack)))
    }

    /// The Provider's own files, consulting no frontend at all.
    ///
    /// What safe mode resolves to, named directly. A Provider uses it when it
    /// has already decided not to read a person's frontend — a preview of its
    /// own page, a test of its own templates — and wants that decision to be
    /// visible rather than implied by an environment variable.
    #[must_use]
    pub fn builtin(
        provider_slug: &str,
        ui_kind_slug: &str,
        ui_api_version: crate::UiVersion,
    ) -> Self {
        Self {
            provider_slug: provider_slug.to_owned(),
            ui_kind_slug: ui_kind_slug.to_owned(),
            ui_api_version,
            location: None,
            pack: None,
        }
    }

    /// The `frontend_id` of the override serving this UI, or `None` for the
    /// Provider's built-in.
    ///
    /// A Provider that puts this in its readiness event answers the one
    /// question a silent trust gate leaves open: whether the frontend a person
    /// installed is actually the thing they are looking at.
    #[must_use]
    pub fn frontend_id(&self) -> Option<&str> {
        self.location
            .as_ref()
            .map(|location| location.manifest.frontend_id.as_str())
    }

    #[must_use]
    pub fn location(&self) -> Option<&FrontendLocation> {
        self.location.as_ref()
    }

    #[must_use]
    pub fn provider_slug(&self) -> &str {
        &self.provider_slug
    }

    #[must_use]
    pub fn ui_kind_slug(&self) -> &str {
        &self.ui_kind_slug
    }

    #[must_use]
    pub fn ui_api_version(&self) -> crate::UiVersion {
        self.ui_api_version
    }

    /// This file's bytes from the override, or `None` for the Provider's own.
    ///
    /// `None` is the overlay: it means "the override did not supply this one",
    /// not "there is no override". The caller uses its built-in for that file
    /// and keeps reading the override for the rest.
    pub fn file(&self, relative: &str) -> Result<Option<Vec<u8>>> {
        let Some(pack) = &self.pack else {
            return Ok(None);
        };
        // Served from what was trusted, not from the path it came from: the
        // directory may have changed since, and a changed directory is not this
        // frontend.
        Ok(pack.files().get(relative)?.map(|bytes| bytes.to_vec()))
    }

    /// The same overlay for a file the Provider reads as text.
    pub fn text(&self, relative: &str) -> Result<Option<String>> {
        let Some(bytes) = self.file(relative)? else {
            return Ok(None);
        };
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|error| Error::FrontendUnreadable {
                provider_slug: self.provider_slug.clone(),
                ui_kind_slug: self.ui_kind_slug.clone(),
                message: format!("{relative} is not valid UTF-8: {error}"),
            })
    }

    /// This frontend's application icon, falling back to the Provider's own.
    ///
    /// The override path is fixed across Providers so the icon is part of the
    /// same frontend package as its templates and stylesheet. A Provider still
    /// supplies the built-in SVG: AFUI owns the overlay contract, not anybody
    /// else's identity.
    pub fn app_icon(&self, builtin_svg: &str) -> Result<UiAppIcon> {
        let (svg, from_override) = match self.text(APP_ICON_ASSET_PATH)? {
            Some(svg) => (svg, true),
            None => (builtin_svg.to_owned(), false),
        };
        UiAppIcon::from_svg(svg).map_err(|error| {
            if from_override {
                Error::FrontendUnreadable {
                    provider_slug: self.provider_slug.clone(),
                    ui_kind_slug: self.ui_kind_slug.clone(),
                    message: format!("{APP_ICON_ASSET_PATH} is invalid: {error}"),
                }
            } else {
                error
            }
        })
    }

    /// List regular override files below one frontend-relative directory.
    ///
    /// The result is sorted and uses `/` separators.  Built-in frontends and
    /// missing directories return an empty list.  Every returned path has gone
    /// through the same traversal, script-extension, and symlink checks as
    /// [`Self::file`], so a caller can safely feed the names back into
    /// [`Self::text`].
    pub fn files_under(&self, relative: &str) -> Result<Vec<String>> {
        let Some(pack) = &self.pack else {
            return Ok(Vec::new());
        };
        // Names come from the captured pack, so a file that appeared after
        // trust was decided is not in this list at all — there is nothing to
        // reject at read time because nothing outside the trusted set is
        // reachable.
        pack.files().under(relative)
    }
}

/// Serving an override's static files needs a router, and a router needs a
/// server. The overlay above does not: a Provider reading its own templates
/// through [`UiFrontend::text`] never mounts anything.
#[cfg(feature = "web")]
mod assets {
    use axum::Router;
    use axum::extract::Path as UrlPath;
    use axum::http::{HeaderValue, StatusCode, header};
    use axum::response::{IntoResponse, Response};
    use axum::routing::get;

    use super::{Path, UiFrontend};

    /// What an override asset may be, and what a browser is told it is.
    ///
    /// An allowlist rather than a guess: an override serves presentation, and
    /// anything whose type this crate cannot name is refused instead of being
    /// sent with a type a browser might sniff past.
    const ASSET_CONTENT_TYPES: [(&str, &str); 12] = [
        ("css", "text/css; charset=utf-8"),
        ("svg", "image/svg+xml"),
        ("png", "image/png"),
        ("jpg", "image/jpeg"),
        ("jpeg", "image/jpeg"),
        ("gif", "image/gif"),
        ("webp", "image/webp"),
        ("ico", "image/x-icon"),
        ("woff", "font/woff"),
        ("woff2", "font/woff2"),
        ("ttf", "font/ttf"),
        ("otf", "font/otf"),
    ];

    impl UiFrontend {
        /// Serve the override's `assets/` tree, and nothing else.
        ///
        /// Mount it wherever the Provider's page refers to its own assets from
        /// — `Router::nest("/assets", frontend.assets_router())`. With no
        /// override installed every path is a 404, so a Provider mounts it
        /// unconditionally and does not branch on whether one exists.
        pub fn assets_router(&self) -> Router {
            let frontend = self.clone();
            Router::new().route(
                "/{*path}",
                get(move |UrlPath(path): UrlPath<String>| {
                    let frontend = frontend.clone();
                    async move { frontend.asset_response(&path) }
                }),
            )
        }

        /// One file out of `assets/`, named to a browser or refused.
        ///
        /// `pub(crate)` because AFUI's own page dispatches its routes by hand —
        /// it has already taken a credential off the front of the path, so
        /// there is no sub-router boundary to nest [`Self::assets_router`]
        /// under. Sharing this rather than writing a second copy is what keeps
        /// one answer to "which types may be named to a browser".
        pub(crate) fn asset_response(&self, relative: &str) -> Response {
            let name = format!("assets/{relative}");
            let Some(content_type) = asset_content_type(relative) else {
                return (
                    StatusCode::FORBIDDEN,
                    "an override may serve stylesheets, images and fonts here; this file's type \
                     is not one AFUI will name to a browser\n",
                )
                    .into_response();
            };
            match self.file(&name) {
                Ok(Some(bytes)) => (
                    [(header::CONTENT_TYPE, HeaderValue::from_static(content_type))],
                    bytes,
                )
                    .into_response(),
                Ok(None) => (StatusCode::NOT_FOUND, "no such frontend asset\n").into_response(),
                Err(error) => (StatusCode::FORBIDDEN, format!("{error}\n")).into_response(),
            }
        }
    }

    fn asset_content_type(relative: &str) -> Option<&'static str> {
        let extension = Path::new(relative)
            .extension()
            .and_then(|extension| extension.to_str())?
            .to_ascii_lowercase();
        ASSET_CONTENT_TYPES
            .iter()
            .find(|(candidate, _)| *candidate == extension)
            .map(|(_, content_type)| *content_type)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or_default(|duration| duration.as_nanos());
        std::env::temp_dir().join(format!("afui-frontend-{name}-{stamp}"))
    }

    /// A frontend at the global scope, which needs no trust record — the
    /// per-file overlay is what these tests are about, not the trust gate.
    fn global_frontend(
        root: &Path,
        provider_slug: &str,
        ui_kind_slug: &str,
        version: &str,
    ) -> PathBuf {
        let directory = root
            .join("frontends")
            .join(provider_slug)
            .join(ui_kind_slug);
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("frontend.json"),
            format!(r#"{{"frontend_id":"9/审阅:Custom","ui_api_version":"{version}"}}"#),
        )
        .unwrap();
        directory
    }

    use crate::ENV_LOCK as CONFIG_DIR;

    const PROVIDER_SLUG: &str = "审阅器";
    const UI_KIND_SLUG: &str = "Console.v1";
    const V1: crate::UiVersion = crate::UiVersion::new(1, 0);

    fn resolve(
        config: &Path,
        ui_api_version: crate::UiVersion,
    ) -> (
        std::sync::MutexGuard<'static, ()>,
        crate::launch::TestLaunchConfig,
        Result<UiFrontend>,
    ) {
        let guard = CONFIG_DIR.lock().unwrap_or_else(|error| error.into_inner());
        // SAFETY: the guard makes this the only thread reading or writing the
        // variable for the length of the test.
        let launch = unsafe { crate::launch::TestLaunchConfig::set(config) };
        let resolved = UiFrontend::resolve_with_safe_mode(
            Path::new("/nonexistent"),
            PROVIDER_SLUG,
            UI_KIND_SLUG,
            ui_api_version,
            false,
        );
        (guard, launch, resolved)
    }

    #[test]
    fn a_file_the_override_does_not_supply_falls_back_rather_than_erroring() {
        let root = temp_root("overlay");
        let directory = global_frontend(&root, PROVIDER_SLUG, UI_KIND_SLUG, "1.0");
        fs::write(directory.join("page.html.j2"), "mine").unwrap();
        let (_guard, _launch, frontend) = resolve(&root, V1);
        let frontend = frontend.unwrap();
        assert_eq!(frontend.frontend_id(), Some("9/审阅:Custom"));
        assert_eq!(
            frontend.text("page.html.j2").unwrap().as_deref(),
            Some("mine")
        );
        // The whole point of the overlay: one replaced file does not make the
        // rest of the Provider's files disappear.
        assert_eq!(frontend.text("style.css").unwrap(), None);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn no_override_reads_as_built_in_for_every_file() {
        let root = temp_root("builtin");
        fs::create_dir_all(&root).unwrap();
        let (_guard, _launch, frontend) = resolve(&root, V1);
        let frontend = frontend.unwrap();
        assert!(frontend.location().is_none());
        assert_eq!(frontend.frontend_id(), None);
        assert_eq!(frontend.text("page.html.j2").unwrap(), None);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_app_icon_is_a_per_file_frontend_overlay() {
        let root = temp_root("app-icon");
        let directory = global_frontend(&root, PROVIDER_SLUG, UI_KIND_SLUG, "1.0");
        fs::create_dir_all(directory.join("assets")).unwrap();
        fs::write(
            directory.join(APP_ICON_ASSET_PATH),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><circle r=\"1\"/></svg>",
        )
        .unwrap();
        let (_guard, _launch, frontend) = resolve(&root, V1);
        let icon = frontend
            .unwrap()
            .app_icon("<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>")
            .unwrap();
        assert!(icon.as_svg().contains("<circle"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_frontend_is_served_by_a_provider_whose_version_satisfies_its_own() {
        let root = temp_root("minor");
        global_frontend(&root, PROVIDER_SLUG, UI_KIND_SLUG, "1.1");
        let (_guard, _launch, older) = resolve(&root, crate::UiVersion::new(1, 0));
        assert!(matches!(
            older,
            Err(Error::FrontendIncompatible { declared, implemented, .. })
                if declared == crate::UiVersion::new(1, 1) && implemented == V1
        ));
        drop((_guard, _launch));
        let (_guard, _launch, newer) = resolve(&root, crate::UiVersion::new(1, 3));
        assert_eq!(newer.unwrap().frontend_id(), Some("9/审阅:Custom"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn an_incompatible_version_is_an_error_that_names_safe_mode() {
        let root = temp_root("incompatible");
        global_frontend(&root, PROVIDER_SLUG, UI_KIND_SLUG, "99.0");
        let (_guard, _launch, resolved) = resolve(&root, V1);
        let error = resolved.unwrap_err();
        let message = error.to_string();
        assert!(message.contains("ui_api_version 99.0"), "{message}");
        assert!(message.contains("built-in"), "{message}");
        assert!(matches!(error, Error::FrontendIncompatible { .. }));
        // …and safe mode is the way out, checked before the manifest is read.
        let safe = UiFrontend::resolve_with_safe_mode(
            Path::new("/nonexistent"),
            PROVIDER_SLUG,
            UI_KIND_SLUG,
            V1,
            true,
        )
        .unwrap();
        assert!(safe.location().is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn an_unparseable_manifest_is_an_error_rather_than_a_quiet_built_in() {
        let root = temp_root("unreadable");
        let directory = global_frontend(&root, PROVIDER_SLUG, UI_KIND_SLUG, "1.0");
        fs::write(directory.join("frontend.json"), "{ not json").unwrap();
        let (_guard, _launch, resolved) = resolve(&root, V1);
        let error = resolved.unwrap_err();
        assert!(matches!(error, Error::FrontendUnreadable { .. }));
        assert!(error.to_string().contains("built-in"), "{error}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn an_override_may_not_supply_javascript_or_escape_its_own_directory() {
        let root = temp_root("refusals");
        let directory = global_frontend(&root, PROVIDER_SLUG, UI_KIND_SLUG, "1.0");
        fs::write(directory.join("app.js"), "alert(1)").unwrap();
        let (_guard, _launch, frontend) = resolve(&root, V1);
        let frontend = frontend.unwrap();
        for (name, needle) in [
            ("app.js", "JavaScript"),
            ("../frontend.json", ".."),
            ("/etc/passwd", "absolute"),
            ("", "empty"),
        ] {
            let error = frontend.file(name).unwrap_err();
            assert!(error.to_string().contains(needle), "{name}: {error}");
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn what_is_served_is_what_was_fingerprinted() {
        // A resolved frontend used to re-read each file from disk per request,
        // so a long-running process served whatever the directory held *now* —
        // while the README said any later edit revoked trust. It serves the
        // bytes that were trusted.
        let root = temp_root("snapshot");
        let directory = global_frontend(&root, PROVIDER_SLUG, UI_KIND_SLUG, "1.0");
        fs::write(directory.join("style.css"), "body{color:trusted}").unwrap();
        let (_guard, _launch, frontend) = resolve(&root, V1);
        let frontend = frontend.unwrap();
        assert_eq!(
            frontend.text("style.css").unwrap().as_deref(),
            Some("body{color:trusted}")
        );

        fs::write(directory.join("style.css"), "body{color:edited-later}").unwrap();
        assert_eq!(
            frontend.text("style.css").unwrap().as_deref(),
            Some("body{color:trusted}"),
            "an edit after trust was decided must not reach a browser"
        );

        // And a file that did not exist when trust was decided is not part of
        // this frontend at all.
        fs::write(directory.join("late.css"), "body{}").unwrap();
        assert_eq!(frontend.text("late.css").unwrap(), None);
        assert!(frontend.file("late.css").unwrap().is_none());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_symlinked_override_file_is_refused_because_the_fingerprint_did_not_cover_it() {
        let root = temp_root("symlink");
        let directory = global_frontend(&root, PROVIDER_SLUG, UI_KIND_SLUG, "1.0");
        let outside = root.join("outside.css");
        fs::write(&outside, "body{}").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, directory.join("style.css")).unwrap();
        #[cfg(not(unix))]
        let _ = directory;
        // Refused when trust is decided, not when the file is asked for: the
        // fingerprint is over the whole directory, and a directory holding a
        // link is not a directory that fingerprint honestly describes. The
        // message names the file so it can be removed.
        let (_guard, _launch, frontend) = resolve(&root, V1);
        #[cfg(unix)]
        {
            let error = frontend.expect_err("a linked override must not resolve");
            let message = error.to_string();
            assert!(message.contains("symlink"), "{message}");
            assert!(message.contains("style.css"), "{message}");
        }
        #[cfg(not(unix))]
        let _ = frontend;
        let _ = fs::remove_dir_all(root);
    }
}
