//! The view model: the AFUI catalog, the judgement of a message stream against
//! it, the state a stream builds up, and the request shape a show is made from.
//!
//! None of it knows a session, a port or a runtime, so a build that only has to
//! prove its messages valid takes this layer without a server. Binding a view
//! to a live session is a separate step, provided by the Web adapter.

mod edits;
pub mod expr;
mod frames;
mod message;
mod request;
mod schema;
mod state;
mod template;
mod validate;

pub use edits::{ViewEdit, ViewEditOverlay, ViewEditOverlayFull, ViewModelChange};
pub use frames::{replace, standard_requires, update_components, update_data, update_view_content};
pub use request::ShowRequest;
pub use state::{ViewCommit, ViewState, ViewStream, apply_messages_v1};
pub use template::ViewTemplate;
pub use validate::{ViewViolation, afui_catalog_v1, catalog_version, validate_messages_v1};

mod binding;
mod decision;
pub use binding::*;
pub use decision::Decision;

/// The render contract of every session drawn with View, which is how a host
/// recognises that it can draw the session natively. A session's panels, their
/// titles and focus keys are the Provider's to declare, as for a page: the
/// renderer fixes only this contract.
pub const VIEW_CONTRACT: &str = "afui.view";

/// What a session drawn with this build asks of its renderer: the `view` version of the catalog
/// it validates against, and no extension.
pub fn session_requires() -> crate::UiContract {
    crate::UiContract::new(crate::view::catalog_version())
}

/// Declare native View content without constructing a web renderer.
pub fn declaration(
    default_panel: impl Into<String>,
    panels: Vec<crate::UiPanelDeclaration>,
) -> crate::UiSurfaceDeclaration {
    crate::UiSurfaceDeclaration {
        contract: VIEW_CONTRACT.into(),
        requires: session_requires(),
        cardinality: crate::UiSurfaceCardinality::Multiple,
        default_panel: default_panel.into(),
        panels,
        schemas: std::collections::BTreeMap::new(),
    }
}
