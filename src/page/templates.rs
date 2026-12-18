//! Frontend template resolution, MiniJinja policy, and trusted extensions.

use std::collections::{HashMap, HashSet};

use minijinja::functions::Function;
use minijinja::value::{FunctionArgs, FunctionResult, Serde, Value};
use minijinja::{AutoEscape, Environment, UndefinedBehavior};
use serde::Serialize;

use super::incomplete;
use crate::frontend::UiFrontend;
use crate::frontend_script::reject_frontend_script;
use crate::reserved::{APP_ICON_PATH, BASE_STYLE_PATH, SESSION_END_PATH};
use crate::{Error, Result, UiTemplateOrigin};

/// The one reserved template global. It carries AFUI's own routes and, under
/// `afui.document`, the serialized value passed to [`crate::UiPageBuilder::render`].
///
/// An extension or a frontend that could shadow it could point the page's
/// icon, channel or end route somewhere else, which is exactly the kind of
/// decision a replaceable template does not get to make.
const AFUI_GLOBAL: &str = "afui";

pub(super) struct PageTemplates<'a> {
    pub(super) frontend: &'a UiFrontend,
    entry: Option<TemplateLocation>,
    fallback: Option<String>,
    partials: Vec<TemplateRegistration>,
    extensions: Vec<PageExtension<'a>>,
    document_at_root: bool,
}

struct TemplateLocation {
    name: String,
    frontend_path: String,
}

struct TemplateRegistration {
    location: TemplateLocation,
    fallback: Option<String>,
}

type PageExtension<'a> =
    Box<dyn for<'environment> FnOnce(&mut UiPageEnvironment<'environment>) -> Result<()> + 'a>;

mod sealed {
    pub trait PlainValue {}
    pub trait PlainFilterResult {}

    macro_rules! plain_scalars {
        ($($type:ty),+ $(,)?) => {
            $(impl PlainValue for $type {})+
        };
    }

    plain_scalars!(
        (),
        bool,
        char,
        String,
        i8,
        i16,
        i32,
        i64,
        i128,
        isize,
        u8,
        u16,
        u32,
        u64,
        u128,
        usize,
        f32,
        f64,
    );

    impl<T: PlainValue> PlainValue for Option<T> {}
    impl<T: PlainValue> PlainValue for Vec<T> {}
    impl<T: PlainValue, const N: usize> PlainValue for [T; N] {}
    impl PlainValue for super::UiPageSerializedValue {}

    impl<T: PlainValue> PlainFilterResult for T {}
    impl<T: PlainValue> PlainFilterResult for std::result::Result<T, minijinja::Error> {}
}

/// A template value that cannot carry MiniJinja's bypass-autoescaping bit.
///
/// Scalars and collections of these values are supported.  MiniJinja's raw
/// [`Value`] is deliberately not: `Value::from_safe_string` would let a
/// frontend turn domain data back into markup through a trusted extension.
///
/// ```compile_fail
/// fn accepts_plain_value<T: agent_first_ui::UiPageValue>() {}
/// accepts_plain_value::<minijinja::Value>();
/// ```
pub trait UiPageValue: Into<Value> + sealed::PlainValue {}

impl<T> UiPageValue for T where T: Into<Value> + sealed::PlainValue {}

/// A structured filter/global value rebuilt through JSON so MiniJinja safety
/// provenance cannot cross the page-extension boundary.
///
/// Use this when a filter needs to return a sequence or map selected from its
/// input document. Serializing through JSON deliberately drops engine-only
/// state such as the `Value::from_safe_string` bit while preserving the data
/// shape a template can iterate or inspect.
#[derive(Debug)]
pub struct UiPageSerializedValue(Value);

impl UiPageSerializedValue {
    /// Rebuild a serializable value without MiniJinja safety provenance.
    pub fn from_serialize(value: impl Serialize) -> std::result::Result<Self, minijinja::Error> {
        let value = serde_json::to_value(value).map_err(|error| {
            minijinja::Error::new(
                minijinja::ErrorKind::InvalidOperation,
                "a UiPage extension returned a value that could not be serialized",
            )
            .with_source(error)
        })?;
        Ok(Self(Value::from(Serde(value))))
    }

    /// Preserve a filter's “not found” result without exposing raw `Value`.
    #[must_use]
    pub fn undefined() -> Self {
        Self(Value::UNDEFINED)
    }
}

impl From<UiPageSerializedValue> for Value {
    fn from(value: UiPageSerializedValue) -> Self {
        value.0
    }
}

/// A filter result that cannot carry MiniJinja's bypass-autoescaping bit.
///
/// Plain values and `Result<plain value, minijinja::Error>` are supported.
/// Raw [`Value`] results are intentionally excluded for the same reason as
/// [`UiPageValue`].
///
/// ```compile_fail
/// fn accepts_plain_result<T: agent_first_ui::UiPageFilterResult>() {}
/// accepts_plain_result::<minijinja::Value>();
/// ```
pub trait UiPageFilterResult: FunctionResult + sealed::PlainFilterResult {}

impl<T> UiPageFilterResult for T where T: FunctionResult + sealed::PlainFilterResult {}

/// The deliberately small extension surface for a page's template engine.
///
/// Provider code may add plain-value filters and globals.  It cannot add
/// templates, change undefined-value behaviour, disable auto-escaping, or
/// restore MiniJinja's `safe` filter; those remain one invariant owned by
/// [`crate::UiPage`].
pub struct UiPageEnvironment<'a> {
    frontend: &'a UiFrontend,
    environment: &'a mut Environment<'static>,
}

impl UiPageEnvironment<'_> {
    /// Add a trusted Rust filter. The names `safe` and `tojson` are reserved
    /// so an extension cannot restore those built-in escaping bypasses.
    pub fn add_filter<F, Rv, Args>(&mut self, name: impl Into<String>, filter: F) -> Result<()>
    where
        F: Function<Rv, Args>,
        Rv: UiPageFilterResult,
        Args: for<'value> FunctionArgs<'value>,
    {
        let name = name.into();
        if UNESCAPED_FILTERS.contains(&name.as_str()) {
            return Err(incomplete(
                self.frontend,
                &format!("a UiPage extension may not register the reserved `{name}` filter"),
            ));
        }
        self.environment.add_filter(name, filter);
        Ok(())
    }

    /// Add a trusted global value.  `afui` is supplied by [`crate::UiPage`] at render
    /// time, carrying AFUI's own reserved routes and the page document, and
    /// cannot be shadowed by an extension.
    pub fn add_global(&mut self, name: impl Into<String>, value: impl UiPageValue) -> Result<()> {
        let name = name.into();
        if name == AFUI_GLOBAL {
            return Err(incomplete(
                self.frontend,
                "a UiPage extension may not register the reserved `afui` global",
            ));
        }
        self.environment.add_global(name, value);
        Ok(())
    }
}

impl<'a> PageTemplates<'a> {
    pub(super) fn new(frontend: &'a UiFrontend) -> Self {
        Self {
            frontend,
            entry: None,
            fallback: None,
            partials: Vec::new(),
            extensions: Vec::new(),
            document_at_root: false,
        }
    }

    pub(super) fn set_entry(&mut self, name: String, frontend_path: String) {
        self.entry = Some(TemplateLocation {
            name,
            frontend_path,
        });
    }

    pub(super) fn has_entry(&self) -> bool {
        self.entry.is_some()
    }

    pub(super) fn entry_name(&self) -> &str {
        self.entry.as_ref().map_or("", |entry| entry.name.as_str())
    }

    pub(super) fn set_fallback(&mut self, source: String) {
        self.fallback = Some(source);
    }

    pub(super) fn has_fallback(&self) -> bool {
        self.fallback.is_some()
    }

    pub(super) fn add_template(
        &mut self,
        name: String,
        frontend_path: String,
        fallback: Option<String>,
    ) {
        self.partials.push(TemplateRegistration {
            location: TemplateLocation {
                name,
                frontend_path,
            },
            fallback,
        });
    }

    pub(super) fn add_overrides_under(&mut self, directory: &str, suffix: &str) -> Result<()> {
        let registered: HashSet<&str> = self
            .partials
            .iter()
            .map(|template| &template.location)
            .chain(self.entry.iter())
            .map(|location| location.frontend_path.as_str())
            .collect();
        let discovered: Vec<String> = self
            .frontend
            .files_under(directory)?
            .into_iter()
            .filter(|name| name.ends_with(suffix) && !registered.contains(name.as_str()))
            .collect();
        for path in discovered {
            self.add_template(path.clone(), path, None);
        }
        Ok(())
    }

    pub(super) fn add_extension(
        &mut self,
        extension: impl for<'environment> FnOnce(&mut UiPageEnvironment<'environment>) -> Result<()>
        + 'a,
    ) {
        self.extensions.push(Box::new(extension));
    }

    pub(super) fn expose_document_at_root(&mut self) {
        self.document_at_root = true;
    }

    pub(super) fn render(self, document: &impl Serialize, escape: AutoEscape) -> Result<String> {
        let frontend = self.frontend;
        let json = escape == AutoEscape::Json;
        let location = self.entry.ok_or_else(|| {
            page_render_error(
                frontend,
                "",
                None,
                None,
                "no entry template; call `.entry(...)`".to_owned(),
            )
        })?;
        let entry = location.name.clone();
        let entry_template = TemplateRegistration {
            location,
            fallback: self.fallback,
        };
        let templates = std::iter::once(entry_template).chain(self.partials);
        let mut environment = Environment::new();
        environment.set_undefined_behavior(if json {
            UndefinedBehavior::Strict
        } else {
            UndefinedBehavior::SemiStrict
        });
        environment.set_auto_escape_callback(move |_| escape.clone());
        remove_unescaped_filters(&mut environment);
        if json {
            // Emit JSON literals even for engine-generated safe strings or inside
            // an autoescape block. The format's escaping policy is fixed.
            environment.set_formatter(|out, _, value| {
                if value.is_undefined() {
                    return Err(minijinja::Error::from(minijinja::ErrorKind::UndefinedError));
                }
                let literal = serde_json::to_string(value).map_err(|error| {
                    minijinja::Error::from(minijinja::ErrorKind::BadSerialization)
                        .with_source(error)
                })?;
                out.write_str(&literal).map_err(minijinja::Error::from)
            });
        }
        for extension in self.extensions {
            extension(&mut UiPageEnvironment {
                frontend,
                environment: &mut environment,
            })?;
        }
        let value = Value::from(Serde(document));
        if self.document_at_root
            && value
                .get_attr(AFUI_GLOBAL)
                .is_ok_and(|value| !value.is_undefined())
        {
            return Err(page_render_error(
                frontend,
                &entry,
                None,
                None,
                "the root document reserves the `afui` name".to_owned(),
            ));
        }
        environment.add_global(AFUI_GLOBAL, afui_global(frontend, value.clone()));
        let mut loaded = HashMap::new();
        for TemplateRegistration {
            location:
                TemplateLocation {
                    name,
                    frontend_path,
                },
            fallback,
        } in templates
        {
            let (source, origin) = if json {
                match frontend.text(&frontend_path)? {
                    Some(source) => (source, UiTemplateOrigin::Override),
                    None => (
                        fallback.ok_or_else(|| {
                            page_render_error(
                                frontend,
                                &name,
                                None,
                                None,
                                format!("frontend template `{frontend_path}` is missing"),
                            )
                        })?,
                        UiTemplateOrigin::Fallback,
                    ),
                }
            } else {
                resolve_html_source(frontend, &frontend_path, fallback)?
            };
            loaded.insert(name.clone(), (frontend_path, origin));
            environment
                .add_template_owned(name.clone(), source)
                .map_err(|error| render_error(frontend, &loaded, &name, &error))?;
        }
        let template = environment
            .get_template(&entry)
            .map_err(|error| render_error(frontend, &loaded, &entry, &error))?;
        if self.document_at_root {
            template.render(value)
        } else {
            template.render(())
        }
        .map_err(|error| render_error(frontend, &loaded, &entry, &error))
    }
}

/// One template's source: the override's file under `name` if it supplied
/// one, `fallback` otherwise. An override's bytes are checked at the source
/// level here — before they ever reach MiniJinja — so a smuggled `<script>`
/// or a `{% filter safe %}` block is refused by name rather than by a render
/// failure that does not say which file it came from.
fn resolve_html_source(
    frontend: &UiFrontend,
    name: &str,
    fallback: Option<String>,
) -> Result<(String, UiTemplateOrigin)> {
    match frontend.text(name)? {
        Some(source) => {
            reject_frontend_script(name, &source)?;
            Ok((source, UiTemplateOrigin::Override))
        }
        None => fallback
            .map(|source| (source, UiTemplateOrigin::Fallback))
            .ok_or_else(|| {
                incomplete(
                    frontend,
                    &format!("frontend template `{name}` was discovered but is no longer present"),
                )
            }),
    }
}

/// The built-in filters whose output skips HTML escaping.
const UNESCAPED_FILTERS: [&str; 2] = ["safe", "tojson"];

fn remove_unescaped_filters(environment: &mut Environment<'static>) {
    for name in UNESCAPED_FILTERS {
        environment.remove_filter(name);
    }
}

/// What a template needs from AFUI to reference AFUI's own routes.
///
/// Templates need only the routes they may render directly. The live runtime
/// is deliberately absent: Provider JavaScript reaches it through
/// `afui.connect()` rather than naming AFUI's transport path.
///
/// These are the one kind of value that crosses into a template already
/// escaped, and the reason is that there is nothing here to escape: each is a
/// `&'static str` literal in this crate's own source, matching
/// `[a-z0-9_./-]+`, with no input of any kind reaching it. Left to the HTML
/// escaper the separators would render as `&#x2f;`, which every browser
/// resolves identically but which no one reading view-source, or grepping a
/// rendered page, would recognise as the route they wrote. The invariant this
/// does not touch is the one that matters: no *document* field and no
/// *frontend* byte becomes markup, ever.
///
/// The `document` field uses the ordinary serialized value.
fn afui_global(frontend: &UiFrontend, document: Value) -> Value {
    let mut fields = [
        ("app_icon_path", APP_ICON_PATH),
        ("base_style_path", BASE_STYLE_PATH),
        ("end_path", SESSION_END_PATH),
    ]
    .into_iter()
    .map(|(name, path)| (name, Value::from_safe_string(path.to_owned())))
    .collect::<std::collections::BTreeMap<_, _>>();
    fields.insert(
        "provider_slug",
        Value::from(frontend.provider_slug().to_owned()),
    );
    fields.insert(
        "ui_kind_slug",
        Value::from(frontend.ui_kind_slug().to_owned()),
    );
    fields.insert(
        "frontend_id",
        Value::from(frontend.frontend_id().map(str::to_owned)),
    );
    fields.insert("document", document);
    Value::from(fields)
}

/// A MiniJinja failure, named to the template it came from. MiniJinja's own
/// top-level message is often only "template error" — the useful part is in
/// the `source()` chain underneath it, so this unwraps every layer rather
/// than reporting the outermost one.
fn render_error(
    frontend: &UiFrontend,
    loaded: &HashMap<String, (String, UiTemplateOrigin)>,
    fallback_name: &str,
    error: &minijinja::Error,
) -> Error {
    let mut location = error;
    let mut detail = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(next) = source {
        // MiniJinja wraps an included template's error at the include site.
        if let Some(inner) = next.downcast_ref::<minijinja::Error>()
            && inner.name().is_some()
        {
            location = inner;
        }
        detail.push_str(": ");
        detail.push_str(&next.to_string());
        source = next.source();
    }
    let template = location.name().unwrap_or(fallback_name);
    if let Some(line) = location.line() {
        detail = format!("line {line}: {detail}");
    }
    let (path, origin) = loaded.get(template).map_or((None, None), |(path, origin)| {
        (Some(path.as_str()), Some(*origin))
    });
    page_render_error(frontend, template, path, origin, detail)
}

pub(super) fn page_render_error(
    frontend: &UiFrontend,
    template: &str,
    frontend_path: Option<&str>,
    origin: Option<UiTemplateOrigin>,
    detail: String,
) -> Error {
    Error::PageRender {
        frontend_id: frontend.frontend_id().map(str::to_owned),
        template: template.to_owned(),
        frontend_path: frontend_path.map(str::to_owned),
        origin,
        detail,
    }
}
