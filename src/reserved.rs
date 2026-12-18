//! The names AFUI reserves for itself: the routes it answers under every
//! session's own credential, and the bare names of its view catalog.
//!
//! One list of routes, in the tier with no server in it, because these paths are needed
//! in three places that do not otherwise meet: the dispatch that answers them,
//! the page that references them, and a Provider that has to route around
//! them. Provider pages never name the runtime route themselves;
//! `afui.connect()` is the public browser boundary.

/// Whether a control or function name carries a namespace prefix.
///
/// A bare name always belongs to AFUI's own catalog, so a name that is written
/// `prefix.name`, `prefix:name` or `prefix/name` is never one of its entries,
/// whatever follows the prefix. The guard refuses every such name from the
/// first major version on, which is what leaves the prefixed space free for an
/// extension catalog later without it ever colliding with something a view
/// already contains.
pub(crate) fn is_namespaced_name(name: &str) -> bool {
    name.contains(['.', ':', '/'])
}

/// The prefix every reserved AFUI route lives under, on every session's own
/// credential — checked before the Provider's own router is ever reached, so
/// nothing a Provider routes there is reachable, shadowed or not. A Provider
/// must never claim any name under it. Reserving the whole prefix rather than
/// only today's paths is what lets AFUI add another one later without it
/// silently colliding with something a Provider already routed there.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
pub(crate) const RESERVED_PATH_PREFIX: &str = "__afui/";

/// Reserved for every session, under its own credential, on every delivery —
/// `window`, `link`, and `hosted` alike, because they all share one dispatch.
/// `POST <access_url>SESSION_END_PATH` ends the session: whoever created it
/// gets `Outcome::Closed`, the same as if a person had closed its window.
///
/// Written without a leading slash because every caller appends it to a
/// credential URL that already ends in one — and because that is what makes it
/// resolve correctly as a relative reference from inside the page.
pub const SESSION_END_PATH: &str = "__afui/end";

/// Reserved route for taking a snapshot of a session: `POST <access_url>SESSION_SNAPSHOT_PATH`.
pub const SESSION_SNAPSHOT_PATH: &str = "__afui/snapshot";

/// The AFUI-owned state, call, and ordered-event protocol attached to a live
/// session. Provider pages use `afui.connect()` and never name this path.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
pub(crate) const SESSION_RUNTIME_PATH: &str = "__afui/runtime";

/// Where a host reaches a session server's control connection, relative to the
/// control address: sessions come and go as values, a host answers with
/// attendance and requests.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
pub(crate) const CONTROL_SOCKET_PATH: &str = "control";

/// The bytes connection of a viewer: byte reads in both directions.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
pub(crate) const SESSION_BYTES_SOCKET_PATH: &str = "__afui/runtime/bytes";

/// Reserved prefix for the addresses of bytes a Provider offered.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
pub(crate) const SESSION_BYTES_PATH_PREFIX: &str = "__afui/bytes/";

/// Where every session serves the floor its page stands on.
///
/// A reserved route rather than bytes handed to the Provider to serve, for one
/// reason that decides it: a frontend override replaces the Provider's own
/// stylesheet wholesale, and a baseline concatenated into that file would go
/// with it. Answered here, the floor survives the replacement — an override
/// can be one template and no CSS at all, and still open as an AFUI page.
///
/// Written without a leading slash for the same reason as the others: a page
/// references it relative to its own session root.
pub const BASE_STYLE_PATH: &str = "__afui/base.css";

/// Where a hosted session exposes its resolved application icon.
///
/// Written without a leading slash for the same reason as the two above: a
/// page references it relative to its own session root, and the window
/// launcher appends it to a credential URL that already ends in `/`.
pub const APP_ICON_PATH: &str = "__afui/app-icon.svg";

/// The session protocol this build implements, shared by the server and both
/// runtime clients. The runtime requires it of every connection and names it
/// in every welcome.
#[cfg(feature = "web")]
pub(crate) const SESSION_PROTOCOL: crate::UiVersion = crate::UiVersion::new(2, 0);
#[cfg(feature = "web")]
#[cfg_attr(not(feature = "web"), allow(dead_code))]
pub(crate) const MAX_UI_RUNTIME_MESSAGE_BYTES: usize = 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_with_a_namespace_prefix_is_never_a_bare_catalog_name() {
        for namespaced in ["acme.Gauge", "acme:gauge", "acme/Gauge", "a.b.c", ".Gauge"] {
            assert!(is_namespaced_name(namespaced), "{namespaced}");
        }
        for bare in ["Gauge", "format_date", "index", "snake_case", "with-dash"] {
            assert!(!is_namespaced_name(bare), "{bare}");
        }
    }

    /// Every reserved route is under the reserved prefix, without a leading
    /// slash. A path that broke either rule would be routed to the Provider
    /// instead of answered here, or would resolve against the listener root
    /// instead of the session's.
    #[test]
    fn every_reserved_route_is_a_relative_path_under_the_reserved_prefix() {
        for path in [
            SESSION_END_PATH,
            SESSION_SNAPSHOT_PATH,
            SESSION_RUNTIME_PATH,
            SESSION_BYTES_SOCKET_PATH,
            SESSION_BYTES_PATH_PREFIX,
            APP_ICON_PATH,
            BASE_STYLE_PATH,
        ] {
            assert!(path.starts_with(RESERVED_PATH_PREFIX), "{path}");
            assert!(!path.starts_with('/'), "{path}");
        }
    }
}
