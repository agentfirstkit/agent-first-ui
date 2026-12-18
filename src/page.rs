//! The other half of a frontend: turning its files into a page.
//!
//! [`crate::UiFrontend`] resolves which bytes a template comes from — a
//! person's override, or a Provider's own. What every Provider still had to
//! write for itself was everything after that: the MiniJinja policy strict
//! enough that a broken template fails loudly, the render, the guard against
//! a rendered value smuggling markup, the check that the elements a runtime
//! binds to actually exist, and the splice point that runtime is injected
//! through. Those steps form one safety boundary: if pages reimplement them,
//! the first page that skips or reorders a guard becomes the page whose
//! override can run code.
//!
//! [`UiPage`] is that assembly, done once. It never reads a document's
//! fields and never chooses what a page contains — only that the page an
//! override produced is safe to serve and complete enough for a Provider's
//! own runtime to bind to. A Provider still owns the template markup, the
//! shape of the document a template renders against, and the runtime script
//! itself; this only checks that the three agree.
//!
//! Nothing here binds a port or mints a credential, which is why this module
//! sits behind its own feature rather than `session`'s: a Provider whose
//! human UI is a compiled-out option still has a template to check.

use std::collections::HashSet;

use minijinja::AutoEscape;
use serde::{Serialize, de::DeserializeOwned};

use crate::frontend::UiFrontend;
use crate::{Error, Result};

mod contract;
mod templates;

use contract::PageContract;
use templates::{PageTemplates, page_render_error};

pub use templates::{UiPageEnvironment, UiPageFilterResult, UiPageSerializedValue, UiPageValue};

/// Namespace for assembling one Provider page. Carries no state of its own —
/// [`UiPage::builder`] is what returns something to call.
pub struct UiPage;

impl UiPage {
    /// Start assembling the page this frontend serves.
    #[must_use]
    pub fn builder(frontend: &UiFrontend) -> UiPageBuilder<'_> {
        UiPageBuilder {
            templates: PageTemplates::new(frontend),
            contract: PageContract::default(),
            runtime_marker: None,
            runtime: None,
        }
    }

    /// Assemble a structured JSON document from the same per-file frontend overlay.
    #[must_use]
    pub fn json_builder(frontend: &UiFrontend) -> UiJsonTemplateBuilder<'_> {
        UiJsonTemplateBuilder(PageTemplates::new(frontend))
    }
}

/// One page's worth of templates and the contract its runtime depends on.
///
pub struct UiPageBuilder<'a> {
    templates: PageTemplates<'a>,
    contract: PageContract,
    runtime_marker: Option<String>,
    runtime: Option<String>,
}

impl<'a> UiPageBuilder<'a> {
    /// The entry template's name, relative to the frontend directory. Also
    /// the name it renders under and the label its errors are reported
    /// against.
    #[must_use]
    pub fn entry(self, name: impl Into<String>) -> Self {
        let name = name.into();
        self.entry_at(name.clone(), name)
    }

    /// Name an entry template separately from its path in the frontend.  This
    /// supports trees whose on-disk layout contains a locale directory while
    /// includes use locale-independent logical names.
    #[must_use]
    pub fn entry_at(mut self, name: impl Into<String>, frontend_path: impl Into<String>) -> Self {
        self.templates.set_entry(name.into(), frontend_path.into());
        self
    }

    /// The Provider's own source for the entry template, used when no
    /// override supplies one.
    #[must_use]
    pub fn fallback(mut self, source: impl Into<String>) -> Self {
        self.templates.set_fallback(source.into());
        self
    }

    /// One more template the entry may `{% include %}`. May be called
    /// repeatedly. Resolved the same way as the entry: the override's file
    /// under this name if it supplied one, `fallback` otherwise.
    #[must_use]
    pub fn template(self, name: impl Into<String>, fallback: impl Into<String>) -> Self {
        let name = name.into();
        self.template_at(name.clone(), name, fallback)
    }

    /// Register a logical template name whose override lives at a different
    /// frontend-relative path.
    #[must_use]
    pub fn template_at(
        mut self,
        name: impl Into<String>,
        frontend_path: impl Into<String>,
        fallback: impl Into<String>,
    ) -> Self {
        self.templates
            .add_template(name.into(), frontend_path.into(), Some(fallback.into()));
        self
    }

    /// Register an override-only logical template at a separate frontend path.
    #[must_use]
    pub fn override_template_at(
        mut self,
        name: impl Into<String>,
        frontend_path: impl Into<String>,
    ) -> Self {
        self.templates
            .add_template(name.into(), frontend_path.into(), None);
        self
    }

    /// Register every override file under `directory` that this builder does
    /// not already name.
    ///
    /// A frontend may break its page into partials the Provider has never
    /// heard of, and `{% include %}` them — that is what makes a real
    /// restructure possible rather than a reskin. Each one still has to be
    /// registered, or the include fails to resolve.
    ///
    /// Registered as override-only, so a partial that disappears between
    /// discovery and render fails the page rather than silently resolving to
    /// some built-in template of the same name. Templates this builder already
    /// registered are skipped: those are the contract, and they keep their own
    /// fallbacks.
    ///
    /// `suffix` is the extension a template file carries; anything else under
    /// the directory is ignored rather than registered as a template that
    /// would never parse.
    pub fn override_templates_under(mut self, directory: &str, suffix: &str) -> Result<Self> {
        self.templates.add_overrides_under(directory, suffix)?;
        Ok(self)
    }

    /// Element ids the Provider's own runtime binds to. A rendered page
    /// missing one is reported by name rather than opened as a page that
    /// silently does nothing. Adds to the ids already required, as every
    /// other `requires_*` call does.
    #[must_use]
    pub fn requires_elements(mut self, ids: &'static [&'static str]) -> Self {
        self.contract
            .required_elements
            .extend(ids.iter().map(|id| (*id).to_owned()));
        self
    }

    /// Take required element ids from a flat serializable object whose values
    /// are strings.  This lets one typed document object be both the template
    /// input and the runtime contract, without maintaining a second list that
    /// can drift from it. Adds to the ids already required.
    pub fn requires_element_map(mut self, ids: &impl Serialize) -> Result<Self> {
        let value = serde_json::to_value(ids).map_err(|error| {
            incomplete(
                self.templates.frontend,
                &format!("the required-element map could not be serialized: {error}"),
            )
        })?;
        let object = value.as_object().ok_or_else(|| {
            incomplete(
                self.templates.frontend,
                "the required-element map must serialize as a flat object",
            )
        })?;
        let mut seen = HashSet::new();
        let mut required = Vec::with_capacity(object.len());
        for (field, value) in object {
            let id = value.as_str().filter(|id| !id.is_empty()).ok_or_else(|| {
                incomplete(
                    self.templates.frontend,
                    &format!("required-element field `{field}` must contain a non-empty string"),
                )
            })?;
            if !seen.insert(id.to_owned()) {
                return Err(incomplete(
                    self.templates.frontend,
                    &format!("required-element id `{id}` appears more than once"),
                ));
            }
            required.push(id.to_owned());
        }
        self.contract.required_elements.extend(required);
        Ok(self)
    }

    /// Every value of one attribute the Provider's own runtime binds to.
    ///
    /// The element check above answers "is the thing my runtime writes into
    /// there?". This answers the other half: "does the page actually declare
    /// the choices my runtime knows how to act on?" — a decide page whose
    /// template dropped its refuse control opens as a question nobody can
    /// answer, and a page that wrote `approve-all` where the runtime expects
    /// `approve` opens with a control bound to nothing.
    ///
    /// Matched by the same rules as an element id and for the same reason: the
    /// whole attribute value, not a prefix, and only on an element a browser
    /// would actually render — a declaration inside `<template>` or a comment
    /// is inert, and a page whose only refuse control is inert is a page with
    /// no refuse control.
    ///
    /// At least one carrier per value rather than exactly one: a runtime binds
    /// every control it finds, so a long page with an approve button at the
    /// top and another at the bottom is a page that works.
    ///
    /// AFUI still does not learn what any of these mean. It checks that the
    /// template and the runtime agree on a vocabulary; the vocabulary, and
    /// everything each word does, remain the Provider's.
    #[must_use]
    pub fn requires_attribute_values(
        mut self,
        attribute: impl Into<String>,
        values: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.contract.required_attribute_values.push((
            attribute.into(),
            values.into_iter().map(Into::into).collect(),
        ));
        self
    }

    /// Every attribute the Provider's own runtime looks for, by name alone.
    ///
    /// The sibling of [`Self::requires_attribute_values`] for a contract whose
    /// vocabulary is the attribute names themselves rather than one
    /// attribute's values — a page that marks several distinct regions, each
    /// with its own `data-*` hook. Same discipline: an active element only, so
    /// a hook that survives in a comment or inside `<template>` does not count
    /// as one a runtime can find.
    #[must_use]
    pub fn requires_attributes(
        mut self,
        names: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.contract
            .required_attributes
            .extend(names.into_iter().map(Into::into));
        self
    }

    /// Where the rendered page makes room for the Provider's runtime. Must
    /// appear in the rendered output exactly once, whether or not a runtime
    /// is actually spliced in — see [`Self::runtime`].
    #[must_use]
    pub fn runtime_marker(mut self, marker: impl Into<String>) -> Self {
        self.runtime_marker = Some(marker.into());
        self
    }

    /// The Provider's own script tag for this render, or `None` for a page
    /// with no runtime to load. Either way the marker still has to appear
    /// exactly once — `None` replaces it with nothing rather than skipping
    /// the check, so a page that quietly dropped the marker is still caught
    /// even on a render that was never going to inject anything.
    #[must_use]
    pub fn runtime(mut self, runtime: Option<String>) -> Self {
        self.runtime = runtime;
        self
    }

    /// Add trusted filters or globals through the restricted extension
    /// surface. The closure runs before templates are registered.
    #[must_use]
    pub fn extend_environment<F>(mut self, extension: F) -> Self
    where
        F: for<'environment> FnOnce(&mut UiPageEnvironment<'environment>) -> Result<()> + 'a,
    {
        self.templates.add_extension(extension);
        self
    }

    /// Also expose the serialized document as the template's root context.
    /// The document is always reachable as `afui.document`; this additionally
    /// lets a template read its top-level fields bare, for a template contract
    /// whose fields are already public.  A document field named `afui` would
    /// shadow the reserved global, so such a document must not use this.
    #[must_use]
    pub fn document_at_root(mut self) -> Self {
        self.templates.expose_document_at_root();
        self
    }

    /// Render, check, and splice — in that order because the order is the
    /// safety property. Checking a page that already has the runtime spliced
    /// in would flag the Provider's own trusted script as a violation the
    /// moment it looked like the markup it is refusing everywhere else.
    pub fn render(self, document: &impl Serialize) -> Result<String> {
        let frontend = self.templates.frontend;
        if !self.templates.has_entry() {
            return Err(incomplete(
                frontend,
                "UiPage::builder has no entry template; call `.entry(...)`",
            ));
        }
        if !self.templates.has_fallback() {
            return Err(incomplete(
                frontend,
                "UiPage::builder has no fallback source; call `.fallback(...)`",
            ));
        }
        let marker = self.runtime_marker.as_deref().ok_or_else(|| {
            incomplete(
                frontend,
                "UiPage::builder has no runtime marker; call `.runtime_marker(...)`",
            )
        })?;
        let page = self.templates.render(document, AutoEscape::Html)?;

        self.contract.check(frontend, &page, marker)?;
        Ok(page.replacen(marker, self.runtime.as_deref().unwrap_or(""), 1))
    }
}

/// A port-free JSON template renderer using the same frontend overlay as HTML pages.
///
/// Write JSON expressions in value positions without surrounding quotes, for
/// example `{"title": {{ afui.document.title }}}`.
pub struct UiJsonTemplateBuilder<'a>(PageTemplates<'a>);

impl<'a> UiJsonTemplateBuilder<'a> {
    /// Select the entry template by its frontend-relative path.
    #[must_use]
    pub fn entry(self, name: impl Into<String>) -> Self {
        let name = name.into();
        self.entry_at(name.clone(), name)
    }

    /// Select an entry template with a separate logical name and lookup path.
    #[must_use]
    pub fn entry_at(mut self, name: impl Into<String>, frontend_path: impl Into<String>) -> Self {
        self.0.set_entry(name.into(), frontend_path.into());
        self
    }

    /// Supply the built-in entry source.
    #[must_use]
    pub fn fallback(mut self, source: impl Into<String>) -> Self {
        self.0.set_fallback(source.into());
        self
    }

    /// Register a partial with a built-in fallback.
    #[must_use]
    pub fn template(self, name: impl Into<String>, fallback: impl Into<String>) -> Self {
        let name = name.into();
        self.template_at(name.clone(), name, fallback)
    }

    /// Register a partial with a separate logical name and lookup path.
    #[must_use]
    pub fn template_at(
        mut self,
        name: impl Into<String>,
        frontend_path: impl Into<String>,
        fallback: impl Into<String>,
    ) -> Self {
        self.0
            .add_template(name.into(), frontend_path.into(), Some(fallback.into()));
        self
    }

    /// Make document fields available at the root as well as under `afui.document`.
    #[must_use]
    pub fn document_at_root(mut self) -> Self {
        self.0.expose_document_at_root();
        self
    }

    /// Register override-only partials with the given suffix.
    pub fn override_templates_under(mut self, directory: &str, suffix: &str) -> Result<Self> {
        self.0.add_overrides_under(directory, suffix)?;
        Ok(self)
    }

    /// Add filters and globals through the restricted page environment.
    #[must_use]
    pub fn extend_environment<F>(mut self, extension: F) -> Self
    where
        F: for<'environment> FnOnce(&mut UiPageEnvironment<'environment>) -> Result<()> + 'a,
    {
        self.0.add_extension(extension);
        self
    }

    /// Render one JSON value.
    pub fn render(self, document: &impl Serialize) -> Result<serde_json::Value> {
        self.render_as(document)
    }

    /// Render and deserialize the result into a Provider type.
    pub fn render_as<T: DeserializeOwned>(self, document: &impl Serialize) -> Result<T> {
        let templates = self.0;
        let frontend = templates.frontend;
        let entry = templates.entry_name().to_owned();
        let rendered = templates.render(document, AutoEscape::Json)?;
        serde_json::from_str(&rendered)
            .map_err(|error| page_render_error(frontend, &entry, None, None, error.to_string()))
    }
}

fn incomplete(frontend: &UiFrontend, what: &str) -> Error {
    Error::PageIncomplete {
        frontend_id: frontend.frontend_id().map(str::to_owned),
        what: what.to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests;
