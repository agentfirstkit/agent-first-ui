//! AFUI snapshot and restore protocol.
//!
//! Provides types and helpers for taking surface snapshots before ending sessions
//! and restoring sessions later.

use serde::{Deserialize, Serialize};

/// The snapshot document returned by `POST <access_url>__afui/snapshot`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct UiSnapshot {
    /// Epoch millisecond when the snapshot was taken.
    pub taken_epoch_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declaration: Option<crate::UiSurfaceDeclaration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    /// Human-readable static view of the surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<UiSnapshotDocument>,
    /// Instructions and state for restoring or relaunching the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<RestoreConfig>,
}

/// A human-readable view of a surface snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct UiSnapshotDocument {
    /// MIME type of the content, currently only "text/html".
    pub media_type: String,
    /// Complete self-contained document content without scripts or external resources.
    pub content: String,
}

/// Information needed to restore a surface.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct RestoreConfig {
    /// Provider-defined opaque state preserved across relaunch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<serde_json::Value>,
    /// How the host can relaunch this provider process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relaunch: Option<Relaunch>,
}

/// Process launch arguments and working directory.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct Relaunch {
    /// Command line arguments (argv[0] included).
    pub argv: Vec<String>,
    /// Working directory for the process.
    pub cwd: String,
}

impl Relaunch {
    /// Capture the current process argv and current working directory.
    pub fn current_process() -> Result<Self, std::io::Error> {
        let argv = std::env::args().collect();
        let cwd = std::env::current_dir()?.to_string_lossy().into_owned();
        Ok(Self { argv, cwd })
    }
}

/// The result returned by a provider's registered snapshot callback.
#[derive(Debug, Clone, Default)]
pub struct ProviderSnapshot {
    /// Provider-owned reconnect data.
    pub data: Option<serde_json::Value>,
    /// Fragment to be placed inside `<body>`.
    pub body_html: Option<String>,
    /// Opaque state to be returned on restore.
    pub state: Option<serde_json::Value>,
    /// How to relaunch the provider.
    pub relaunch: Option<Relaunch>,
}

/// What a session calls when its host asks for a snapshot of what it shows.
#[cfg(feature = "web")]
pub(crate) type SnapshotFn = std::sync::Arc<dyn Fn() -> ProviderSnapshot + Send + Sync + 'static>;

/// Escape HTML special characters (&, <, >, ", ').
#[cfg(feature = "web")]
pub(crate) fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Read the Provider state claimed from the current launch file.
pub fn restore_state() -> Option<serde_json::Value> {
    #[cfg(feature = "web")]
    {
        crate::launch::restore()?.state.clone()
    }
    #[cfg(not(feature = "web"))]
    None
}

/// Wrap a body HTML fragment into a complete, self-contained HTML document.
///
/// Uses theme variables with fallbacks and contains no scripts or external links.
#[cfg(feature = "web")]
pub(crate) fn wrap_html_document(subject: &str, body_html: &str) -> String {
    let title = escape_html(subject);
    format!(
        r#"<!DOCTYPE html>
<html lang="en" data-afui-color-roles="3">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<style>
:root {{
  color-scheme: light dark;
}}
body {{
  margin: 0;
  padding: max(var(--afui-space-page, 1rem), 16px);
  background: var(--afui-page, #f6f7f8);
  color: var(--afui-ink, #1c2329);
  font-family: var(--afui-font-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif);
}}
pre, code {{
  font-family: var(--afui-font-mono, ui-monospace, Menlo, monospace);
}}
h1, h2, h3 {{
  color: var(--afui-ink, #1c2329);
}}
a {{
  color: var(--afui-accent, #08745f);
}}
</style>
</head>
<body>
{body_html}
</body>
</html>"#
    )
}

#[cfg(all(test, feature = "web"))]
mod tests {
    use super::escape_html;

    #[test]
    fn escape_html_escapes_special_characters() {
        assert_eq!(
            escape_html("<script>alert(\"hello\" & 'world')</script>"),
            "&lt;script&gt;alert(&quot;hello&quot; &amp; &#39;world&#39;)&lt;/script&gt;"
        );
    }
}
