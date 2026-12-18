//! Themes as partial assignments, their one composition, and their resolution.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

use super::params::{ControlShape, Density, Group, Kind, PARAMS, Param, TextRole, Weight};
use super::{ColorDiagnostic, ColorInputs, ColorPins, ResolvedColors, Rgb, Scheme, resolve_colors};

/// Declares each group's two shapes from one list of fields: the partial
/// shape a theme writes, where every field may be omitted, and the full shape
/// a resolved group carries. The parameter table checks both.
macro_rules! group_types {
    ($(
        $(#[$meta:meta])*
        $partial:ident / $full:ident {
            $( $(#[$field_meta:meta])* $field:ident : $partial_type:ty => $full_type:ty ),* $(,)?
        }
    )*) => {$(
        $(#[$meta])*
        #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
        #[serde(deny_unknown_fields)]
pub struct $partial {
            $(
                $(#[$field_meta])*
                #[serde(default, skip_serializing_if = "Option::is_none")]
                pub $field: Option<$partial_type>,
            )*
        }

        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        pub struct $full {
            $( $(#[$field_meta])* pub $field: $full_type, )*
        }
    )*};
}

group_types! {
    /// One text role.
    TextRoleTheme / TextRoleValues {
        size_pt: f64 => f64,
        weight: Weight => Weight,
        line_height_ratio: f64 => f64,
    }

    /// Text sizes, weights and line heights by role.
    TextTheme / TextValues {
        scale_ratio: f64 => f64,
        title: TextRoleTheme => TextRoleValues,
        title2: TextRoleTheme => TextRoleValues,
        title3: TextRoleTheme => TextRoleValues,
        headline: TextRoleTheme => TextRoleValues,
        body: TextRoleTheme => TextRoleValues,
        callout: TextRoleTheme => TextRoleValues,
        caption: TextRoleTheme => TextRoleValues,
        label: TextRoleTheme => TextRoleValues,
        mono: TextRoleTheme => TextRoleValues,
    }

    /// Insets and gaps.
    SpaceTheme / SpaceValues {
        page_pt: f64 => f64,
        segment_pt: f64 => f64,
        section_pt: f64 => f64,
        field_pt: f64 => f64,
        grid_pt: f64 => f64,
        row_pt: f64 => f64,
        inline_pt: f64 => f64,
        stack_pt: f64 => f64,
        label_pt: f64 => f64,
        inset_pt: f64 => f64,
        page_max_width_pt: f64 => f64,
    }

    /// Corner radii.
    RadiusTheme / RadiusValues {
        control_pt: f64 => f64,
        field_pt: f64 => f64,
        tile_pt: f64 => f64,
        group_pt: f64 => f64,
        icon_pt: f64 => f64,
    }

    /// Border widths.
    BorderTheme / BorderValues {
        width_pt: f64 => f64,
        strong_width_pt: f64 => f64,
    }

    /// The keyboard focus ring.
    FocusTheme / FocusValues {
        width_pt: f64 => f64,
        offset_pt: f64 => f64,
    }

    /// One shadow level. The color is always ink.
    ElevationLevelTheme / ElevationLevelValues {
        y_pt: f64 => f64,
        blur_pt: f64 => f64,
        opacity_percent: f64 => f64,
    }

    /// Shadow levels.
    ElevationTheme / ElevationValues {
        #[serde(rename = "1")]
        level1: ElevationLevelTheme => ElevationLevelValues,
        #[serde(rename = "2")]
        level2: ElevationLevelTheme => ElevationLevelValues,
    }

    /// Outlines: control shape, radii, borders, focus ring and shadows.
    ShapeTheme / ShapeValues {
        control: ControlShape => ControlShape,
        radius: RadiusTheme => RadiusValues,
        border: BorderTheme => BorderValues,
        focus: FocusTheme => FocusValues,
        elevation: ElevationTheme => ElevationValues,
    }

    /// One control size.
    ControlSizeTheme / ControlSizeValues {
        height_pt: f64 => f64,
        padding_x_pt: f64 => f64,
        min_width_pt: f64 => f64,
        icon_pt: f64 => f64,
        text: TextRole => TextRole,
    }

    /// Buttons, inputs, pickers, steppers, chips and checkboxes.
    ControlTheme / ControlValues {
        small: ControlSizeTheme => ControlSizeValues,
        regular: ControlSizeTheme => ControlSizeValues,
        large: ControlSizeTheme => ControlSizeValues,
        number_width_pt: f64 => f64,
        disabled_opacity_percent: f64 => f64,
        menu_min_width_pt: f64 => f64,
        menu_max_width_pt: f64 => f64,
    }

    /// Lists, tables and toolbars.
    CollectionTheme / CollectionValues {
        row_min_height_pt: f64 => f64,
        media_column_pt: f64 => f64,
        rail_pt: f64 => f64,
        avatar_pt: f64 => f64,
        media_min_height_pt: f64 => f64,
        media_max_height_pt: f64 => f64,
        trailing_max_width_pt: f64 => f64,
        cell_max_width_pt: f64 => f64,
        bar_height_pt: f64 => f64,
        bar_threshold_pt: f64 => f64,
        narrow_threshold_pt: f64 => f64,
    }

    /// Form layout.
    FormTheme / FormValues {
        label_min_width_pt: f64 => f64,
        label_max_width_pt: f64 => f64,
        label_width_percent: f64 => f64,
        wide_threshold_pt: f64 => f64,
        dialog_width_pt: f64 => f64,
    }
}

/// Font families. Each is independent; an omitted one is the platform's.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FontTheme {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mono: Option<String>,
}

/// Color identities a theme sets; the rest keep their defaults.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ColorInputsTheme {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neutral: Option<Rgb>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<Rgb>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<Rgb>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn: Option<Rgb>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub danger: Option<Rgb>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<Rgb>,
}

impl ColorInputsTheme {
    fn over(&self, base: ColorInputs) -> ColorInputs {
        ColorInputs {
            neutral: self.neutral.unwrap_or(base.neutral),
            accent: self.accent.unwrap_or(base.accent),
            info: self.info.unwrap_or(base.info),
            warn: self.warn.unwrap_or(base.warn),
            danger: self.danger.unwrap_or(base.danger),
            ok: self.ok.unwrap_or(base.ok),
        }
    }
}

/// A theme's colors: identities and fixed roles.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ThemeColors {
    #[serde(default, skip_serializing_if = "is_default")]
    pub inputs: ColorInputsTheme,
    #[serde(default, skip_serializing_if = "ColorPins::is_empty")]
    pub pins: ColorPins,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// A theme: a partial assignment of presentation parameters.
///
/// Every field may be omitted. [`overlay`] is the only way two themes
/// combine, and [`resolve_theme`] the only way one becomes values.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<ThemeColors>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<FontTheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density: Option<Density>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextTheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceTheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<ShapeTheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<ControlTheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection: Option<CollectionTheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<FormTheme>,
}

/// Why a theme document could not be read as a theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeError {
    /// `invalid_json` when the text is not JSON, `invalid_theme` when a
    /// field has the wrong structure or type.
    pub kind: ThemeErrorKind,
    /// The JSON Pointer to the offending field; empty for a syntax error.
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeErrorKind {
    InvalidJson,
    InvalidTheme,
}

impl std::fmt::Display for ThemeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.path.is_empty() {
            write!(formatter, "{}", self.message)
        } else {
            write!(formatter, "{}: {}", self.path, self.message)
        }
    }
}

impl std::error::Error for ThemeError {}

#[cfg(feature = "template")]
fn theme_finding(finding: &agent_first_data::SchemaViolation) -> ThemeError {
    ThemeError {
        kind: ThemeErrorKind::InvalidTheme,
        path: finding.pointer.clone(),
        message: finding.message.clone(),
    }
}

static BASELINE: LazyLock<Theme> = LazyLock::new(|| {
    let mut root = Value::Object(Map::new());
    for param in PARAMS.iter() {
        set_path(&mut root, &param.json_path(), param.baseline.to_json());
    }
    // The parameter table describes a complete theme; the tests hold it to that.
    let mut theme: Theme = serde_json::from_value(root).unwrap_or_default();
    theme.colors = Some(ThemeColors {
        inputs: ColorInputsTheme {
            neutral: Some(ColorInputs::default().neutral),
            accent: Some(ColorInputs::default().accent),
            info: Some(ColorInputs::default().info),
            warn: Some(ColorInputs::default().warn),
            danger: Some(ColorInputs::default().danger),
            ok: Some(ColorInputs::default().ok),
        },
        pins: ColorPins::default(),
    });
    theme
});

impl Theme {
    /// The AFUI baseline: every parameter written, from the parameter table.
    #[must_use]
    pub fn baseline() -> Self {
        BASELINE.clone()
    }

    /// Reads a theme from JSON text and reports invalid fields.
    pub fn from_json(text: &str) -> Result<Self, ThemeError> {
        #[cfg(feature = "template")]
        {
            let value = serde_json::from_str(text).map_err(|_| ThemeError {
                kind: ThemeErrorKind::InvalidJson,
                path: String::new(),
                message: "Invalid theme JSON".to_owned(),
            })?;
            let schema = crate::schema::selected(crate::schema::THEME_ID)
                .map_err(|error| theme_finding(&error))?;
            schema.validate(&value).map_err(|findings| {
                findings.first().map_or_else(
                    || ThemeError {
                        kind: ThemeErrorKind::InvalidTheme,
                        path: String::new(),
                        message: "Invalid theme".to_owned(),
                    },
                    theme_finding,
                )
            })?;
        }
        Self::deserialize_theme(text)
    }

    fn deserialize_theme(text: &str) -> Result<Self, ThemeError> {
        let mut deserializer = serde_json::Deserializer::from_str(text);
        serde_path_to_error::deserialize(&mut deserializer).map_err(|error| {
            use serde_path_to_error::Segment;
            let mut path = String::new();
            for segment in error.path() {
                match segment {
                    Segment::Seq { index } => path.push_str(&format!("/{index}")),
                    Segment::Map { key } | Segment::Enum { variant: key } => {
                        path.push('/');
                        path.push_str(&key.replace('~', "~0").replace('/', "~1"));
                    }
                    Segment::Unknown => break,
                }
            }
            let inner = error.into_inner();
            let kind = if inner.is_data() {
                ThemeErrorKind::InvalidTheme
            } else {
                ThemeErrorKind::InvalidJson
            };
            ThemeError {
                kind,
                path,
                message: inner.to_string(),
            }
        })
    }

    /// Reads a theme from a JSON value, as [`Theme::from_json`] does.
    pub fn from_value(value: &Value) -> Result<Self, ThemeError> {
        Self::from_json(&value.to_string())
    }

    /// The theme with nothing written: every group left to the platform.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        leaves(&self.to_value()).is_empty()
    }

    fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// Whether this theme writes any field of `group`.
    #[must_use]
    pub fn writes(&self, group: Group) -> bool {
        self.to_value()
            .get(group.key())
            .is_some_and(|value| !leaves(value).is_empty())
    }
}

/// `upper` over `lower`: every field `upper` writes replaces the same field
/// of `lower`. The only way themes combine; it is associative.
#[must_use]
pub fn overlay(lower: &Theme, upper: &Theme) -> Theme {
    let mut merged = lower.to_value();
    merge(&mut merged, upper.to_value());
    serde_json::from_value(merged).unwrap_or_default()
}

fn merge(lower: &mut Value, upper: Value) {
    match (lower, upper) {
        (Value::Object(lower), Value::Object(upper)) => {
            for (key, value) in upper {
                match lower.get_mut(&key) {
                    Some(existing) => merge(existing, value),
                    None => {
                        lower.insert(key, value);
                    }
                }
            }
        }
        (lower, upper) => *lower = upper,
    }
}

fn set_path(root: &mut Value, path: &[&str], value: Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut node = root;
    for key in parents {
        if !node.is_object() {
            *node = Value::Object(Map::new());
        }
        let Value::Object(map) = node else { return };
        node = map.entry(*key).or_insert_with(|| Value::Object(Map::new()));
    }
    if !node.is_object() {
        *node = Value::Object(Map::new());
    }
    if let Value::Object(map) = node {
        map.insert((*last).to_owned(), value);
    }
}

fn get_path<'a>(root: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(root, |node, key| node.get(key))
}

fn leaves(value: &Value) -> Vec<&Value> {
    match value {
        Value::Object(map) => map.values().flat_map(leaves).collect(),
        Value::Null => Vec::new(),
        other => vec![other],
    }
}

/// Whether a group is drawn with the platform's own primitives or with values.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", content = "values", rename_all = "lowercase")]
pub enum GroupState<T> {
    /// The theme left the whole group out: native renderers use system
    /// controls and text styles, a page uses the AFUI baseline.
    Platform,
    /// The theme wrote the group, or its density: every value is given.
    Resolved(T),
}

impl<T> GroupState<T> {
    #[must_use]
    pub fn values(&self) -> Option<&T> {
        match self {
            Self::Platform => None,
            Self::Resolved(values) => Some(values),
        }
    }

    #[must_use]
    pub fn is_platform(&self) -> bool {
        matches!(self, Self::Platform)
    }
}

/// Every group of a resolved theme.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedGroups {
    pub text: GroupState<TextValues>,
    pub space: GroupState<SpaceValues>,
    pub shape: GroupState<ShapeValues>,
    pub control: GroupState<ControlValues>,
    pub collection: GroupState<CollectionValues>,
    pub form: GroupState<FormValues>,
}

/// Font families; `None` is the platform font.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ResolvedFont {
    pub ui: Option<String>,
    pub mono: Option<String>,
}

/// A contradiction within a theme, true for every renderer.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeDiagnostic {
    /// A length below zero.
    NegativeLength {
        param: String,
        value_pt: f64,
    },
    /// A spacing or control height that is zero after density.
    NotPositive {
        param: String,
        value_pt: f64,
    },
    /// A control lower than one line of its own text.
    ControlShorterThanText {
        param: String,
        height_pt: f64,
        text: TextRole,
        minimum_pt: f64,
    },
    /// A control's minimum width below twice its horizontal padding.
    MinWidthBelowPadding {
        param: String,
        min_width_pt: f64,
        padding_x_pt: f64,
    },
    Color(ColorDiagnostic),
}

/// A theme resolved for one scheme: the canonical exit every renderer reads.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResolvedTheme {
    pub scheme: Scheme,
    #[serde(serialize_with = "serialize_colors")]
    pub colors: ResolvedColors,
    pub font: ResolvedFont,
    pub groups: ResolvedGroups,
    pub diagnostics: Vec<ThemeDiagnostic>,
}

fn serialize_colors<S: Serializer>(
    colors: &ResolvedColors,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Colors<'a> {
        opaque: &'a BTreeMap<String, Rgb>,
        overlays: &'a BTreeMap<String, super::Rgba>,
    }
    Colors {
        opaque: &colors.opaque,
        overlays: &colors.overlays,
    }
    .serialize(serializer)
}

/// Resolves `theme` for `scheme`: `overlay(density(baseline), theme)`, with
/// each group either left to the platform or given in full.
#[must_use]
pub fn resolve_theme(theme: &Theme, scheme: Scheme) -> ResolvedTheme {
    let written = theme.to_value();
    let mut values = Theme::baseline().to_value();
    if let Some(density) = theme.density {
        for param in PARAMS.iter() {
            if param.kind == Kind::Length && param.group.is_some_and(Group::follows_density) {
                let path = param.json_path();
                let length = get_path(&values, &path)
                    .and_then(Value::as_f64)
                    .unwrap_or_default();
                set_path(&mut values, &path, serde_json::json!(density.apply(length)));
            }
        }
    }
    merge(&mut values, written.clone());
    if scheme == Scheme::Dark {
        for level in ["1", "2"] {
            set_path(
                &mut values,
                &["shape", "elevation", level, "opacity_percent"],
                serde_json::json!(0),
            );
        }
    }

    let resolved = |group: Group| {
        written
            .get(group.key())
            .is_some_and(|value| !leaves(value).is_empty())
            || (theme.density.is_some() && group.follows_density())
    };
    fn state<T: serde::de::DeserializeOwned>(
        resolved: bool,
        values: &Value,
        group: Group,
    ) -> GroupState<T> {
        // The baseline fills every group, so a resolved group always reads.
        match serde_json::from_value(values[group.key()].clone()) {
            Ok(group_values) if resolved => GroupState::Resolved(group_values),
            _ => GroupState::Platform,
        }
    }
    let groups = ResolvedGroups {
        text: state(resolved(Group::Text), &values, Group::Text),
        space: state(resolved(Group::Space), &values, Group::Space),
        shape: state(resolved(Group::Shape), &values, Group::Shape),
        control: state(resolved(Group::Control), &values, Group::Control),
        collection: state(resolved(Group::Collection), &values, Group::Collection),
        form: state(resolved(Group::Form), &values, Group::Form),
    };

    let colors_theme = theme.colors.clone().unwrap_or_default();
    let colors = resolve_colors(
        &colors_theme.inputs.over(ColorInputs::default()),
        &colors_theme.pins,
        scheme,
    );
    let font = theme.font.clone().unwrap_or_default();
    let mut diagnostics = diagnose(&values, &groups);
    diagnostics.extend(
        colors
            .diagnostics
            .iter()
            .cloned()
            .map(ThemeDiagnostic::Color),
    );
    ResolvedTheme {
        scheme,
        colors,
        font: ResolvedFont {
            ui: font.ui,
            mono: font.mono,
        },
        groups,
        diagnostics,
    }
}

fn diagnose(values: &Value, groups: &ResolvedGroups) -> Vec<ThemeDiagnostic> {
    let mut diagnostics = Vec::new();
    for param in PARAMS.iter().filter(|param| param.kind == Kind::Length) {
        let length = get_path(values, &param.json_path())
            .and_then(Value::as_f64)
            .unwrap_or_default();
        if length < 0.0 {
            diagnostics.push(ThemeDiagnostic::NegativeLength {
                param: param.name.to_owned(),
                value_pt: length,
            });
        } else if length == 0.0
            && (param.group == Some(Group::Space) || param.name.ends_with(".height_pt"))
        {
            diagnostics.push(ThemeDiagnostic::NotPositive {
                param: param.name.to_owned(),
                value_pt: length,
            });
        }
    }
    if let GroupState::Resolved(control) = &groups.control {
        for (size, values) in [
            ("small", &control.small),
            ("regular", &control.regular),
            ("large", &control.large),
        ] {
            if let GroupState::Resolved(text) = &groups.text {
                let role = text.role(values.text);
                let minimum = role.size_pt * text.scale_ratio * role.line_height_ratio;
                if values.height_pt < minimum {
                    diagnostics.push(ThemeDiagnostic::ControlShorterThanText {
                        param: format!("control.{size}.height_pt"),
                        height_pt: values.height_pt,
                        text: values.text,
                        minimum_pt: minimum,
                    });
                }
            }
            if values.min_width_pt < 2.0 * values.padding_x_pt {
                diagnostics.push(ThemeDiagnostic::MinWidthBelowPadding {
                    param: format!("control.{size}.min_width_pt"),
                    min_width_pt: values.min_width_pt,
                    padding_x_pt: values.padding_x_pt,
                });
            }
        }
    }
    diagnostics
}

impl TextValues {
    /// The values of one role.
    #[must_use]
    pub fn role(&self, role: TextRole) -> &TextRoleValues {
        match role {
            TextRole::Title => &self.title,
            TextRole::Title2 => &self.title2,
            TextRole::Title3 => &self.title3,
            TextRole::Headline => &self.headline,
            TextRole::Body => &self.body,
            TextRole::Callout => &self.callout,
            TextRole::Caption => &self.caption,
            TextRole::Label => &self.label,
            TextRole::Mono => &self.mono,
        }
    }
}

impl ResolvedTheme {
    /// The state of a group without its values.
    #[must_use]
    pub fn is_platform(&self, group: Group) -> bool {
        match group {
            Group::Text => self.groups.text.is_platform(),
            Group::Space => self.groups.space.is_platform(),
            Group::Shape => self.groups.shape.is_platform(),
            Group::Control => self.groups.control.is_platform(),
            Group::Collection => self.groups.collection.is_platform(),
            Group::Form => self.groups.form.is_platform(),
        }
    }

    /// The resolved value of one parameter, or `None` when its group (or
    /// font family) is left to the platform.
    #[must_use]
    pub fn value(&self, param: &Param) -> Option<Value> {
        let groups = serde_json::to_value(&self.groups).ok()?;
        match param.group {
            Some(group) => {
                let values = groups[group.key()].get("values")?;
                get_path(values, &param.group_path()).cloned()
            }
            None => match param.name {
                "font.ui" => self.font.ui.clone().map(Value::String),
                "font.mono" => self.font.mono.clone().map(Value::String),
                _ => None,
            },
        }
    }

    /// The CSS projection: every color role, each font family that is set,
    /// and every parameter of every resolved group. A group left to the
    /// platform writes nothing, so a page falls back to its `:root` baseline.
    #[must_use]
    pub fn css_tokens(&self) -> BTreeMap<String, String> {
        let mut tokens = self.colors.css_tokens();
        for param in PARAMS.iter() {
            if let Some(value) = self.value(param) {
                tokens.insert(param.css_variable(), param.css_value(&value));
            }
        }
        tokens
    }
}

#[cfg(test)]
mod tests {
    use super::super::params::param;
    use super::*;
    use serde_json::json;

    fn theme(value: Value) -> Theme {
        serde_json::from_value(value).unwrap()
    }

    fn all_states(resolved: &ResolvedTheme) -> Vec<(Group, bool)> {
        Group::ALL
            .iter()
            .map(|&group| (group, resolved.is_platform(group)))
            .collect()
    }

    #[test]
    fn an_empty_theme_leaves_every_group_to_the_platform() {
        for scheme in [Scheme::Light, Scheme::Dark] {
            let resolved = resolve_theme(&Theme::default(), scheme);
            assert!(all_states(&resolved).iter().all(|(_, platform)| *platform));
            assert_eq!(resolved.font, ResolvedFont::default());
            assert!(
                resolved.diagnostics.is_empty(),
                "{:?}",
                resolved.diagnostics
            );
            assert_eq!(resolved.css_tokens(), resolved.colors.css_tokens());
        }
        let json = serde_json::to_value(resolve_theme(&Theme::default(), Scheme::Light)).unwrap();
        assert_eq!(json["groups"]["text"], json!({"state": "platform"}));
        assert!(json["colors"]["opaque"]["page"].is_string());
    }

    #[test]
    fn the_baseline_is_complete_and_matches_the_table() {
        let value = serde_json::to_value(Theme::baseline()).unwrap();
        let mut count = 0;
        for param in PARAMS.iter() {
            let written = get_path(&value, &param.json_path()).unwrap();
            let expected = param.baseline.to_json();
            match (written.as_f64(), expected.as_f64()) {
                (Some(written), Some(expected)) => assert_eq!(written, expected, "{}", param.name),
                _ => assert_eq!(written, &expected, "{}", param.name),
            }
            count += 1;
        }
        let group_leaves: usize = Group::ALL
            .iter()
            .map(|group| leaves(&value[group.key()]).len())
            .sum();
        assert_eq!(group_leaves + leaves(&value["font"]).len(), count);
        let resolved = resolve_theme(&Theme::baseline(), Scheme::Light);
        assert!(all_states(&resolved).iter().all(|(_, platform)| !platform));
        assert!(
            resolved.diagnostics.is_empty(),
            "{:?}",
            resolved.diagnostics
        );
        for param in PARAMS.iter() {
            assert!(resolved.value(param).is_some(), "{}", param.name);
        }
    }

    #[test]
    fn overlay_is_associative() {
        let a = theme(
            json!({"density": "compact", "space": {"page_pt": 10}, "colors": {"pins": {"light": {"opaque": {"ink": "#101010"}}}}}),
        );
        let b = theme(
            json!({"space": {"grid_pt": 4}, "control": {"regular": {"height_pt": 40}}, "font": {"ui": "Inter"}}),
        );
        let c = theme(
            json!({"density": "comfortable", "space": {"page_pt": 30}, "control": {"regular": {"text": "label"}}, "colors": {"pins": {"light": {"opaque": {"page": "#ffffff"}}}}}),
        );
        assert_eq!(overlay(&overlay(&a, &b), &c), overlay(&a, &overlay(&b, &c)));
        let combined = overlay(&overlay(&a, &b), &c);
        assert_eq!(combined.density, Some(Density::Comfortable));
        assert_eq!(combined.space.as_ref().unwrap().page_pt, Some(30.0));
        assert_eq!(combined.space.as_ref().unwrap().grid_pt, Some(4.0));
        let pins = &combined.colors.as_ref().unwrap().pins.light.opaque;
        assert_eq!(pins.len(), 2);
        assert_eq!(overlay(&Theme::default(), &a), a);
        assert_eq!(overlay(&a, &Theme::default()), a);
    }

    #[test]
    fn a_full_theme_resolves_the_same_at_every_density() {
        let full = Theme::baseline();
        let plain = resolve_theme(&full, Scheme::Light);
        for density in [Density::Compact, Density::Regular, Density::Comfortable] {
            let dense = Theme {
                density: Some(density),
                ..full.clone()
            };
            let resolved = resolve_theme(&dense, Scheme::Light);
            assert_eq!(resolved.groups, plain.groups, "{density:?}");
        }
    }

    #[test]
    fn density_alone_resolves_space_and_control() {
        let resolved = resolve_theme(&theme(json!({"density": "compact"})), Scheme::Light);
        for (group, platform) in all_states(&resolved) {
            assert_eq!(!platform, group.follows_density(), "{group:?}");
        }
        let control = resolved.groups.control.values().unwrap();
        assert_eq!(control.regular.height_pt, 37.5);
        assert_eq!(control.disabled_opacity_percent, 55.0);
        assert_eq!(resolved.groups.space.values().unwrap().page_pt, 13.5);
    }

    #[test]
    fn one_field_resolves_its_whole_group_from_the_baseline() {
        let resolved = resolve_theme(
            &theme(json!({"control": {"regular": {"height_pt": 30}}})),
            Scheme::Light,
        );
        let control = resolved.groups.control.values().unwrap();
        assert_eq!(control.regular.height_pt, 30.0);
        assert_eq!(control.small.height_pt, 36.0);
        assert!(resolved.groups.space.is_platform());
        let tokens = resolved.css_tokens();
        assert_eq!(tokens["--afui-control-regular-height"], "1.875rem");
        assert!(tokens.contains_key("--afui-control-small-height"));
        assert!(!tokens.contains_key("--afui-space-page"));
        assert!(!tokens.contains_key("--afui-font-ui"));
    }

    #[test]
    fn a_dark_scheme_draws_no_shadow() {
        let resolved = resolve_theme(&Theme::baseline(), Scheme::Dark);
        let shape = resolved.groups.shape.values().unwrap();
        assert_eq!(shape.elevation.level1.opacity_percent, 0.0);
        assert_eq!(shape.elevation.level2.opacity_percent, 0.0);
        let light = resolve_theme(&Theme::baseline(), Scheme::Light);
        assert_eq!(
            light
                .groups
                .shape
                .values()
                .unwrap()
                .elevation
                .level1
                .opacity_percent,
            8.0
        );
    }

    #[test]
    fn each_diagnostic_has_its_trigger() {
        let diagnose = |value: Value| resolve_theme(&theme(value), Scheme::Light).diagnostics;
        assert_eq!(
            diagnose(json!({"shape": {"radius": {"tile_pt": -1}}})),
            [ThemeDiagnostic::NegativeLength {
                param: "radius.tile_pt".into(),
                value_pt: -1.0
            }]
        );
        assert_eq!(
            diagnose(json!({"space": {"grid_pt": 0}})),
            [ThemeDiagnostic::NotPositive {
                param: "space.grid_pt".into(),
                value_pt: 0.0
            }]
        );
        assert_eq!(
            diagnose(
                json!({"density": "compact", "control": {"small": {"height_pt": 0, "min_width_pt": 26}}})
            ),
            [ThemeDiagnostic::NotPositive {
                param: "control.small.height_pt".into(),
                value_pt: 0.0
            }]
        );
        assert_eq!(
            diagnose(json!({"text": {"headline": {"size_pt": 30}}})),
            Vec::<ThemeDiagnostic>::new(),
            "a control group left to the platform is not measured against text"
        );
        assert_eq!(
            diagnose(
                json!({"text": {"headline": {"size_pt": 30}}, "control": {"small": {"height_pt": 40, "min_width_pt": 40}}})
            ),
            [
                ThemeDiagnostic::ControlShorterThanText {
                    param: "control.small.height_pt".into(),
                    height_pt: 40.0,
                    text: TextRole::Headline,
                    minimum_pt: 45.0,
                },
                ThemeDiagnostic::ControlShorterThanText {
                    param: "control.regular.height_pt".into(),
                    height_pt: 44.0,
                    text: TextRole::Headline,
                    minimum_pt: 45.0,
                },
            ]
        );
        assert_eq!(
            diagnose(json!({"control": {"large": {"min_width_pt": 40}}})),
            [ThemeDiagnostic::MinWidthBelowPadding {
                param: "control.large.min_width_pt".into(),
                min_width_pt: 40.0,
                padding_x_pt: 24.0,
            }]
        );
        assert!(matches!(
            diagnose(json!({"colors": {"pins": {"light": {"opaque": {"brand": "#123456"}}}}})).as_slice(),
            [ThemeDiagnostic::Color(ColorDiagnostic::UnknownPin(role))] if role == "brand"
        ));
    }

    #[test]
    fn structure_errors_name_the_field_and_unknown_fields_are_rejected() {
        let error =
            Theme::from_json(r#"{"control": {"regular": {"height_pt": "tall"}}}"#).unwrap_err();
        assert_eq!(error.kind, ThemeErrorKind::InvalidTheme);
        assert!(error.path.starts_with("/control"), "{error}");
        let error = Theme::from_json("{").unwrap_err();
        assert_eq!(error.kind, ThemeErrorKind::InvalidJson);
        for text in [r#"{"future": 1}"#, r#"{"space": {"later_pt": 9}}"#] {
            assert_eq!(
                Theme::from_json(text).unwrap_err().kind,
                ThemeErrorKind::InvalidTheme
            );
        }
    }

    #[test]
    fn a_written_but_empty_group_is_left_to_the_platform() {
        let resolved = resolve_theme(
            &theme(json!({"text": {}, "control": {"regular": {}}})),
            Scheme::Light,
        );
        assert!(resolved.groups.text.is_platform());
        assert!(resolved.groups.control.is_platform());
    }

    #[test]
    fn the_resolved_json_has_the_canonical_shape() {
        let resolved = resolve_theme(
            &theme(json!({"control": {"regular": {"height_pt": 28}}})),
            Scheme::Light,
        );
        let json = serde_json::to_value(&resolved).unwrap();
        assert_eq!(json["scheme"], "light");
        assert_eq!(json["font"], json!({"ui": null, "mono": null}));
        assert_eq!(json["groups"]["control"]["state"], "resolved");
        assert_eq!(
            json["groups"]["control"]["values"]["regular"]["height_pt"],
            json!(28.0)
        );
        assert_eq!(json["diagnostics"], json!([]));
        let height = param("control.regular.height_pt").unwrap();
        assert_eq!(resolved.value(height), Some(json!(28.0)));
    }
}
