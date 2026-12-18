//! Native host addressing contract, without an HTTP stack or server runtime.
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum UiSessionIsolation {
    #[serde(rename = "opaque-origin")]
    Opaque,
    #[serde(rename = "own-origin")]
    Host,
    #[serde(rename = "port-origin")]
    Port,
}

/// A session route operated by HTTP POST with the session's own capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiSessionControl {
    End,
    Snapshot,
}

/// Derive the control address without moving the session credential to another origin.
pub fn session_control_url(access_url_secret: &str, control: UiSessionControl) -> Option<Url> {
    let mut url = Url::parse(access_url_secret).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let route = match control {
        UiSessionControl::End => crate::SESSION_END_PATH,
        UiSessionControl::Snapshot => crate::SESSION_SNAPSHOT_PATH,
    };
    let path = format!("{}/{route}", url.path().trim_end_matches('/'));
    url.set_path(&path);
    url.set_fragment(None);
    Some(url)
}

/// Reject a capability that escapes the host's declared addressing boundary.
/// Port isolation still requires an independent nonpersistent browser data
/// store for every mounted session. A distinct port alone does not isolate
/// host-scoped cookies. Returned URLs are credentials, never ordinary logs.
pub fn resolve_session_mount(
    base: &Url,
    address: &str,
    isolation: UiSessionIsolation,
) -> Option<Url> {
    if !matches!(base.scheme(), "http" | "https")
        || base.host_str().is_none()
        || !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return None;
    }
    let url = base.join(address).ok()?;
    if url.scheme() != base.scheme()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let credential_path = |prefix: &str| {
        url.path()
            .strip_prefix(prefix)
            .and_then(|value| value.strip_suffix('/'))
            .is_some_and(|value| {
                value.len() == 64
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
    };
    let valid = match isolation {
        UiSessionIsolation::Opaque => {
            url.host_str() == base.host_str()
                && url.port_or_known_default() == base.port_or_known_default()
                && credential_path("/s/")
        }
        UiSessionIsolation::Port => {
            address.starts_with("http://")
                && url.scheme() == "http"
                && url.host_str() == base.host_str()
                && url.port().is_some_and(|port| port > 0)
                && url.port_or_known_default() != base.port_or_known_default()
                && credential_path("/")
        }
        UiSessionIsolation::Host => {
            let suffix = format!(".{}", base.host_str()?);
            url.host_str()
                .and_then(|host| host.strip_suffix(&suffix))
                .and_then(|label| label.strip_prefix("s-"))
                .is_some_and(|label| {
                    label.len() == 52
                        && label
                            .bytes()
                            .all(|byte| byte.is_ascii_lowercase() || (b'2'..=b'7').contains(&byte))
                })
                && url.port_or_known_default() == base.port_or_known_default()
                && url.path() == "/"
        }
    };
    valid.then_some(url)
}

/// The alphabet a session's own name is written in.
///
/// RFC 4648 base32, lowercased: letters and digits that are all legal in a DNS
/// label, in an encoding that is case-insensitive the way a hostname is. The
/// credential is re-encoded rather than shortened because hex would spell it in
/// 64 characters and a label may have 63.
pub(crate) const LABEL_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// The label that names the mount this credential opens.
pub(crate) fn origin_label(secret: &str) -> Option<String> {
    let bytes = decode_hex(secret)?;
    let mut label = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let mut buffer = 0_u16;
    let mut bits = 0_u32;
    for byte in bytes {
        buffer = (buffer << 8) | u16::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            label.push(char::from(
                LABEL_ALPHABET[usize::from((buffer >> bits) & 0x1f)],
            ));
        }
    }
    if bits > 0 {
        label.push(char::from(
            LABEL_ALPHABET[usize::from((buffer << (5 - bits)) & 0x1f)],
        ));
    }
    Some(label)
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let digit = |byte: u8| {
        char::from(byte)
            .to_digit(16)
            .and_then(|d| u8::try_from(d).ok())
    };
    text.as_bytes()
        .chunks(2)
        .map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?))
        .collect()
}

/// Where a mount is reached, from the host's base address and the credential
/// the control connection published for it.
///
/// The three isolation modes spell the address differently; whichever it is,
/// the result passes the same checks as [`resolve_session_mount`], so a
/// credential that would escape the declared boundary yields `None`. The
/// result is a credential, never an ordinary log line.
pub fn session_mount_url(
    base: &Url,
    isolation: UiSessionIsolation,
    mount_secret: &str,
    mount_port: Option<u16>,
) -> Option<Url> {
    let address = match isolation {
        UiSessionIsolation::Opaque => format!("/s/{mount_secret}/"),
        UiSessionIsolation::Port => {
            let mut url = base.clone();
            url.set_port(Some(mount_port?)).ok()?;
            url.set_path(&format!("/{mount_secret}/"));
            url.to_string()
        }
        UiSessionIsolation::Host => {
            let label = origin_label(mount_secret)?;
            let authority = match base.port() {
                Some(port) => format!("{}:{port}", base.host_str()?),
                None => base.host_str()?.to_owned(),
            };
            format!("{}://s-{label}.{authority}/", base.scheme())
        }
    };
    resolve_session_mount(base, &address, isolation)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    #[test]
    fn mount_capabilities_cannot_change_the_declared_boundary() {
        let base = Url::parse("http://127.0.0.1:8787/control/").unwrap();
        let token = "a".repeat(64);
        for address in [
            "file:///tmp/control/",
            "ftp://localhost/control/",
            "http://user:secret@localhost/control/",
            "http://localhost/control/?credential=wrong",
        ] {
            let invalid = Url::parse(address).unwrap();
            assert!(
                resolve_session_mount(
                    &invalid,
                    &format!("/s/{token}/"),
                    UiSessionIsolation::Opaque
                )
                .is_none()
            );
        }
        assert!(
            resolve_session_mount(
                &base,
                &format!("http://127.0.0.1:49152/{token}/"),
                UiSessionIsolation::Port
            )
            .is_some()
        );
        assert!(
            resolve_session_mount(&base, &format!("/s/{token}/"), UiSessionIsolation::Opaque)
                .is_some()
        );
        for address in [
            format!("http://foreign.example:49152/{token}/"),
            format!("http://127.0.0.1:8787/{token}/"),
            format!("http://127.0.0.1:49152/{token}/?credential=wrong"),
            format!("http://user:secret@127.0.0.1:49152/{token}/"),
        ] {
            assert!(resolve_session_mount(&base, &address, UiSessionIsolation::Port).is_none());
        }
        let host = Url::parse("http://localhost:8787/control/").unwrap();
        assert!(
            resolve_session_mount(
                &host,
                &format!("http://s-{}.localhost:8787/", "a".repeat(52)),
                UiSessionIsolation::Host
            )
            .is_some()
        );
        assert!(
            resolve_session_mount(
                &host,
                &format!("http://s-{}.foreign.example:8787/", "a".repeat(52)),
                UiSessionIsolation::Host
            )
            .is_none()
        );
    }

    #[test]
    fn a_mount_address_is_spelled_from_the_credential_inside_the_declared_boundary() {
        let secret = "ab".repeat(32);
        let base = Url::parse("http://localhost:8787/control/").unwrap();
        assert_eq!(
            session_mount_url(&base, UiSessionIsolation::Opaque, &secret, None)
                .unwrap()
                .as_str(),
            format!("http://localhost:8787/s/{secret}/")
        );
        assert_eq!(
            session_mount_url(&base, UiSessionIsolation::Port, &secret, Some(49152))
                .unwrap()
                .as_str(),
            format!("http://localhost:49152/{secret}/")
        );
        // The port is the credential's second half: without it there is no address.
        assert!(session_mount_url(&base, UiSessionIsolation::Port, &secret, None).is_none());
        let host = session_mount_url(&base, UiSessionIsolation::Host, &secret, None).unwrap();
        assert_eq!(host.port(), Some(8787));
        assert!(host.host_str().unwrap().starts_with("s-"));
        assert!(host.host_str().unwrap().ends_with(".localhost"));
        assert_eq!(host.path(), "/");
        // A credential that is not one cannot be spelled as a name.
        assert!(session_mount_url(&base, UiSessionIsolation::Host, "not-hex", None).is_none());
        assert!(session_mount_url(&base, UiSessionIsolation::Opaque, "short", None).is_none());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod session_control_tests {
    use super::*;

    #[test]
    fn controls_keep_the_session_origin_path_and_query_credential() {
        let source = "http://127.0.0.1:1234/s/a%20b?handoff_secret=fixture#view";
        assert_eq!(
            session_control_url(source, UiSessionControl::End)
                .unwrap()
                .as_str(),
            "http://127.0.0.1:1234/s/a%20b/__afui/end?handoff_secret=fixture"
        );
        assert_eq!(
            session_control_url(source, UiSessionControl::Snapshot)
                .unwrap()
                .path(),
            "/s/a%20b/__afui/snapshot"
        );
        assert!(session_control_url("file:///s/path", UiSessionControl::End).is_none());
        assert!(
            session_control_url("http://person@127.0.0.1/s/path", UiSessionControl::End).is_none()
        );
    }
}
