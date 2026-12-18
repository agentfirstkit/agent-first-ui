//! A session whose content something else already serves.
//!
//! Everywhere else in this crate a session ends with AFUI holding the socket: a
//! [`crate::UiSession`] is mounted on a [`crate::UiMount`], AFUI routes its
//! requests, AFUI minted the credential in its URL, and ending the session
//! revokes it. Some Provider UIs are not shaped like that at all: a
//! third-party web client, reverse-proxied by the Provider's own
//! authenticated listener, behind a credential the Provider mints, on a port
//! the Provider bound. There is nothing there for AFUI to serve and nothing
//! for it to mint.
//!
//! Until this existed, that meant the panel could not appear in `afui session
//! list` and could not be reached by `afui host serve` — so the case that
//! motivates the whole remote shell (an unattended fetch hits a bot wall and a
//! person has to solve it from a phone) was the one case the shell could not
//! show. This is §4.6 clause 1's other half: a session gives a web UI either by
//! serving one itself, or by naming one that already exists.
//!
//! AFUI still owns how this session reaches a person. [`crate::UiDeliveryPlan`]
//! opens its local window, wraps it in the same fixed-session remote page used
//! by every `link`, or only registers it for `hosted`. What AFUI cannot own is
//! the credential inside the upstream URL: whoever serves that URL minted it
//! and is responsible for keeping it live for the announced session and
//! revoking it when the session ends.
//!
//! Nothing new reaches the registry. An announced upstream writes the same
//! [`crate::UiSessionEntry`] a served session writes, so anything reading that
//! list — the CLI, the remote shell — never learns which kind it is holding.

use crate::UiSessionId;
use crate::identifier::validate_slug;
use crate::registry::{self, RegistryHandle};
use crate::{Error, Result, UiSessionMetadata};

/// A live UI that this process does not serve, ready to be announced.
///
/// The three things §4.6 asks of any session are the caller's to satisfy here,
/// because AFUI cannot check them from the outside:
///
/// 1. **a web UI exists** — `access_url_secret` is it, already answering;
/// 2. **the ending is nameable** — announcing lasts exactly as long as the
///    returned [`AnnouncedUiUpstream`] is held, so the ending is whatever ends
///    that scope;
/// 3. **a process bounds it** — the announcing process is that process. A
///    listed session is pruned when either its host stops answering or its
///    announcer is gone, and for an upstream those are genuinely two different
///    processes.
///
/// ```no_run
/// use agent_first_ui::UiUpstream;
///
/// # fn example(panel_url_secret: &str) -> agent_first_ui::Result<()> {
/// let announced = UiUpstream::new("remote", "takeover", panel_url_secret)?
///     .with_subject("captcha wall")
///     .announce()?;
/// // Listed for as long as this value is held, and withdrawn when it is not.
/// drop(announced);
/// # Ok(())
/// # }
/// ```
pub struct UiUpstream {
    metadata: UiSessionMetadata,
    subject: Option<String>,
    access_url: String,
    registry_directory: Option<std::path::PathBuf>,
}

/// One announced upstream, listed for as long as this is held.
///
/// Deliberately holds no credential. A [`crate::ActiveUiSession`] carries the
/// [`crate::UiAccessToken`] AFUI minted for it and revokes it on the way out;
/// there is no equivalent here, because the credential in this session's URL
/// was minted elsewhere and revoking it is that owner's business. Dropping this
/// withdraws the listing and touches nothing else.
pub struct AnnouncedUiUpstream {
    metadata: UiSessionMetadata,
    subject: Option<String>,
    access_url: String,
    restored_from: Option<String>,
    /// Withdraws the entry from the cross-process registry when dropped.
    _announcement: RegistryHandle,
}

impl UiUpstream {
    /// Name a UI that is already being served somewhere else.
    ///
    /// `access_url_secret` is the whole address a person would open, credential
    /// included — such a panel often carries its credential as a query parameter, and
    /// the query is as much part of the address as the path is. It is
    /// `_secret`-suffixed because it carries one, and AFUI treats it the way it
    /// treats every session URL: stored `0600` in a private directory, handed
    /// to a window or reproduced upstream by the proxy, never printed.
    ///
    /// AFUI does not mint, check, scope, extend or revoke that credential, and
    /// cannot: it did not issue it and does not know its rules. Ending the
    /// announcement removes the listing and leaves the URL exactly as valid as
    /// its owner says it is.
    ///
    /// `http://` and `https://` are accepted, with a host. A local window can
    /// open either directly. Link and Session need AFUI's streaming proxy and
    /// therefore require `http://`; the delivery plan reports that limitation
    /// before publishing anything. A fragment is refused because it is a
    /// browser-side artefact that never reaches the server and would only
    /// mislead whoever read it back.
    pub fn new(
        provider_slug: impl Into<String>,
        ui_kind_slug: impl Into<String>,
        access_url_secret: impl AsRef<str>,
    ) -> Result<Self> {
        let provider_slug = provider_slug.into();
        let ui_kind_slug = ui_kind_slug.into();
        validate_slug("provider_slug", &provider_slug)?;
        validate_slug("ui_kind_slug", &ui_kind_slug)?;
        Ok(Self {
            metadata: UiSessionMetadata {
                provider_slug,
                ui_kind_slug,
                declaration: None,
                view: None,
                session_id: UiSessionId::generate()?,
                context: crate::context::from_env()?,
            },
            subject: None,
            access_url: normalise_upstream_url(access_url_secret.as_ref())?,
            registry_directory: None,
        })
    }

    /// Declare the type contract for this externally served surface.
    pub fn with_declaration(mut self, declaration: crate::UiSurfaceDeclaration) -> Result<Self> {
        declaration.validate()?;
        self.metadata.declaration = Some(declaration);
        Ok(self)
    }

    /// Override the inherited launcher label with 1–256 Unicode characters,
    /// excluding control characters. This is not a credential; do not put secrets here.
    pub fn with_context(mut self, context: impl Into<String>) -> Result<Self> {
        self.metadata.context = Some(crate::context::validate(context.into())?);
        Ok(self)
    }

    /// Name what this session is about, in the Provider's own words.
    ///
    /// Identity, not presentation, exactly as on [`crate::UiSession`]: AFUI
    /// never parses it. It is what lets a person tell two panels apart.
    #[must_use]
    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    #[must_use]
    pub fn metadata(&self) -> &UiSessionMetadata {
        &self.metadata
    }

    /// Register this upstream in an explicit sessions directory.
    #[must_use]
    pub fn with_registry_directory(mut self, directory: impl Into<std::path::PathBuf>) -> Self {
        self.registry_directory = Some(directory.into());
        self
    }

    /// Publish this session so other processes can see it.
    ///
    /// Fails loudly when the entry cannot be written, as a served session's
    /// `hosted` delivery does. A window or a link would still reach the
    /// person without the listing, but here it is the entire delivery, and an
    /// announcement nobody can see is not a degraded outcome, it is no
    /// outcome.
    pub fn announce(self) -> Result<AnnouncedUiUpstream> {
        self.announce_for_delivery(crate::UiDeliveryMode::Hosted)
    }

    /// Publish for one AFUI delivery.
    ///
    /// A registered-only delivery has no other route to the person, so its
    /// registry write is strict. A window or direct link is already reachable;
    /// for those, a failed convenience listing must not take the delivery away.
    pub(crate) fn announce_for_delivery(
        self,
        mode: crate::UiDeliveryMode,
    ) -> Result<AnnouncedUiUpstream> {
        let proxyable = self.access_url.starts_with("http://");
        if !proxyable && mode != crate::UiDeliveryMode::Window {
            return Err(Error::UpstreamDeliveryRequiresHttp {
                mode: mode.as_str(),
            });
        }
        self.announce_with(mode == crate::UiDeliveryMode::Hosted, proxyable)
    }

    fn announce_with(self, strict: bool, publishable: bool) -> Result<AnnouncedUiUpstream> {
        // No signal here: an announced upstream has no `T` for the automatic
        // half of `waits_for_decision` to read and, unlike `UiSession`, no
        // builder to declare it explicitly. See docs/providers.md.
        let restored_from = crate::launch::restored_from_session_id();
        let announcement = if publishable {
            let entry = registry::session_entry(
                &self.metadata,
                self.subject.clone(),
                false,
                &self.access_url,
                None,
                restored_from.clone(),
            )?;
            match registry::publish_in(self.registry_directory.as_deref(), &entry) {
                Ok(announcement) => announcement,
                Err(error) if strict => return Err(error),
                Err(_) => registry::unpublished(),
            }
        } else {
            registry::unpublished()
        };
        Ok(AnnouncedUiUpstream {
            metadata: self.metadata,
            subject: self.subject,
            access_url: self.access_url,
            restored_from,
            _announcement: announcement,
        })
    }
}

impl AnnouncedUiUpstream {
    #[must_use]
    pub fn metadata(&self) -> &UiSessionMetadata {
        &self.metadata
    }

    /// The URL as announced, credential included.
    #[must_use]
    pub fn access_url(&self) -> &str {
        &self.access_url
    }

    /// The same private entry the cross-process registry holds, for an
    /// AFUI-owned direct Link page restricted to this one upstream.
    pub(crate) fn remote_entry(&self) -> Result<crate::UiSessionEntry> {
        crate::registry::session_entry(
            &self.metadata,
            self.subject.clone(),
            false,
            &self.access_url,
            None,
            self.restored_from.clone(),
        )
    }
}

/// Check a foreign URL is one this crate can hand to a browser, and give it the
/// trailing-slash-free shape the rest of the crate stores.
///
/// The proxy uses the path as the prefix for forwarded requests. An empty
/// path becomes `/` before any query string.
fn normalise_upstream_url(supplied: &str) -> Result<String> {
    let invalid = || Error::InvalidUpstreamUrl;
    let (scheme, rest) = supplied
        .strip_prefix("http://")
        .map(|rest| ("http", rest))
        .or_else(|| {
            supplied
                .strip_prefix("https://")
                .map(|rest| ("https", rest))
        })
        .ok_or_else(invalid)?;
    let boundary = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, remainder) = rest.split_at(boundary);
    if authority.is_empty() || remainder.contains('#') {
        return Err(invalid());
    }
    // Use the same URI grammar as the proxy, before creating a registry entry
    // or a window. A non-empty authority alone also accepts spaces, broken
    // IPv6 brackets and unusable ports, leaving an announced but unreachable UI.
    let uri: axum::http::Uri = supplied.parse().map_err(|_| invalid())?;
    let parsed = uri.authority().ok_or_else(invalid)?;
    let host = parsed.host();
    if host.is_empty() || authority.contains('@') {
        return Err(invalid());
    }
    let port = &authority[host.len()..];
    if !port.is_empty() && (!port.starts_with(':') || parsed.port_u16().is_none()) {
        return Err(invalid());
    }
    if host.starts_with('[')
        && host
            .strip_circumfix('[', ']')
            .and_then(|host| host.parse::<std::net::Ipv6Addr>().ok())
            .is_none()
    {
        return Err(invalid());
    }
    let (path, query) = match remainder.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (remainder, None),
    };
    let path = if path.is_empty() { "/" } else { path };
    // The proxy uses the stored authority as a socket address, which needs
    // an explicit port even when a browser would infer it from the scheme.
    let default_port = if scheme == "http" { 80 } else { 443 };
    let authority = if port.is_empty() {
        crate::lan::authority_with_port(authority, default_port)
    } else {
        authority.to_owned()
    };
    Ok(match query {
        Some(query) => format!("{scheme}://{authority}{path}?{query}"),
        None => format!("{scheme}://{authority}{path}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_foreign_url_keeps_the_query_its_credential_lives_in() {
        // The awkward shape: the credential is a query parameter, so
        // dropping the query would announce a URL that answers 401.
        let announced =
            normalise_upstream_url("http://127.0.0.1:9222/takeover/panel?handoff_secret=deadbeef")
                .unwrap();
        assert_eq!(
            announced,
            "http://127.0.0.1:9222/takeover/panel?handoff_secret=deadbeef"
        );
    }

    #[test]
    fn a_url_without_a_port_names_the_one_its_scheme_implies() {
        assert_eq!(
            normalise_upstream_url("http://localhost/panel").unwrap(),
            "http://localhost:80/panel"
        );
        assert_eq!(
            normalise_upstream_url("https://[::1]/panel?k=v").unwrap(),
            "https://[::1]:443/panel?k=v"
        );
        assert_eq!(
            normalise_upstream_url("http://localhost:9222/panel").unwrap(),
            "http://localhost:9222/panel"
        );
    }

    #[test]
    fn a_url_with_no_path_still_has_one_before_its_query() {
        assert_eq!(
            normalise_upstream_url("http://127.0.0.1:9222?handoff_secret=deadbeef").unwrap(),
            "http://127.0.0.1:9222/?handoff_secret=deadbeef"
        );
        assert_eq!(
            normalise_upstream_url("http://127.0.0.1:9222").unwrap(),
            "http://127.0.0.1:9222/"
        );
    }

    #[test]
    fn a_url_a_browser_could_not_open_is_refused() {
        for supplied in [
            "http:///takeover/panel",
            "127.0.0.1:9222/takeover/panel",
            "http://host name/panel",
            "http://localhost:invalid/panel",
            "http://localhost:65536/panel",
            "http://localhost:/panel",
            "http://[::1/panel",
            "http://[not-an-ip]/panel",
            "http://reader:password@localhost/panel",
            // Never sent to a server, so storing it would only mislead.
            "http://127.0.0.1:9222/takeover/panel#top",
        ] {
            assert!(normalise_upstream_url(supplied).is_err(), "{supplied}");
        }
    }

    #[test]
    fn an_upstream_is_identified_the_same_way_a_served_session_is() {
        let _guard = crate::ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        assert!(UiUpstream::new("remote", "takeover", "http://127.0.0.1:9222/p").is_ok());
        assert!(UiUpstream::new("remote", "takeover", "https://example.test/p").is_ok());
        assert!(UiUpstream::new("remote", "takeover", "http://[::1]:9222/p").is_ok());
        assert!(UiUpstream::new("Inspector", "takeover", "http://127.0.0.1:9222/p").is_ok());
        assert!(UiUpstream::new("remote", "../panel", "http://127.0.0.1:9222/p").is_err());
    }

    #[test]
    fn https_is_direct_window_only() {
        let _guard = crate::ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // Both deliveries that proxy the page refuse it, each by its own name.
        for (mode, name) in [
            (crate::UiDeliveryMode::Hosted, "hosted"),
            (crate::UiDeliveryMode::Link, "link"),
        ] {
            let upstream = UiUpstream::new("remote", "takeover", "https://example.test/p").unwrap();
            let Err(error) = upstream.announce_for_delivery(mode) else {
                panic!("{name} delivery must not publish an HTTPS upstream")
            };
            assert!(
                matches!(error, Error::UpstreamDeliveryRequiresHttp { mode } if mode == name),
                "{error}"
            );
        }
    }
}
