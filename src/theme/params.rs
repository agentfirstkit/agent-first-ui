//! The presentation parameters, declared once.
//!
//! Every parameter a theme can set is one row of [`PARAMS`]: its name, the
//! group it belongs to, what kind of value it holds, and its AFUI baseline.
//! The serde shape of [`super::Theme`] and [`super::ResolvedTheme`], the CSS
//! variable names, the `:root` baseline in the page stylesheet, the page
//! kernel's list of known names, the parameter table in the theme guide and
//! the vocabulary file of the conformance suite are all generated from or
//! checked against this table.
//!
//! Units are part of a name: `_pt` is a length in logical points (one CSS
//! pixel at the default text size, one native point), `_ratio` a multiplier
//! and `_percent` a percentage. Enumerations carry no suffix.

use serde::{Deserialize, Serialize};

/// The groups a theme sets or leaves to the platform as a whole.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    Text,
    Space,
    Shape,
    Control,
    Collection,
    Form,
}

impl Group {
    pub const ALL: [Self; 6] = [
        Self::Text,
        Self::Space,
        Self::Shape,
        Self::Control,
        Self::Collection,
        Self::Form,
    ];

    /// The group's key in theme JSON and in the resolved theme's `groups`.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Space => "space",
            Self::Shape => "shape",
            Self::Control => "control",
            Self::Collection => "collection",
            Self::Form => "form",
        }
    }

    /// Whether `density` scales this group's `_pt` lengths.
    #[must_use]
    pub const fn follows_density(self) -> bool {
        matches!(self, Self::Space | Self::Control)
    }
}

/// A font weight. Pages write it as 400, 500, 600 and 700.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
    Bold,
}

impl Weight {
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Medium => "medium",
            Self::Semibold => "semibold",
            Self::Bold => "bold",
        }
    }

    #[must_use]
    pub const fn css(self) -> u16 {
        match self {
            Self::Regular => 400,
            Self::Medium => 500,
            Self::Semibold => 600,
            Self::Bold => 700,
        }
    }
}

/// The outline of a control: rounded corners of `radius.control_pt`, or ends
/// that are half circles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ControlShape {
    Rounded,
    Capsule,
}

impl ControlShape {
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Rounded => "rounded",
            Self::Capsule => "capsule",
        }
    }
}

/// A text role: the closed set of text styles a renderer maps its parts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TextRole {
    Title,
    Title2,
    Title3,
    Headline,
    Body,
    Callout,
    Caption,
    Label,
    Mono,
}

impl TextRole {
    pub const ALL: [Self; 9] = [
        Self::Title,
        Self::Title2,
        Self::Title3,
        Self::Headline,
        Self::Body,
        Self::Callout,
        Self::Caption,
        Self::Label,
        Self::Mono,
    ];

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Title2 => "title2",
            Self::Title3 => "title3",
            Self::Headline => "headline",
            Self::Body => "body",
            Self::Callout => "callout",
            Self::Caption => "caption",
            Self::Label => "label",
            Self::Mono => "mono",
        }
    }
}

/// How roomy a theme is. Applied to the baseline before the theme's own
/// values, it scales the `_pt` lengths of `space` and `control`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    Compact,
    Regular,
    Comfortable,
}

impl Density {
    #[must_use]
    pub const fn factor(self) -> f64 {
        match self {
            Self::Compact => 0.85,
            Self::Regular => 1.0,
            Self::Comfortable => 1.15,
        }
    }

    /// Scales a baseline length and rounds it to the nearest half point.
    #[must_use]
    pub fn apply(self, length_pt: f64) -> f64 {
        match self {
            Self::Regular => length_pt,
            _ => (length_pt * self.factor() * 2.0).round() / 2.0,
        }
    }
}

/// What a parameter holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A length in logical points (`_pt`).
    Length,
    /// A multiplier (`_ratio`).
    Ratio,
    /// A percentage (`_percent`).
    Percent,
    Weight,
    ControlShape,
    TextRole,
    /// A CSS font-family list.
    FontFamily,
}

/// A baseline value, in the form the table can hold as a constant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Baseline {
    Number(f64),
    Weight(Weight),
    ControlShape(ControlShape),
    TextRole(TextRole),
    Text(&'static str),
}

impl Baseline {
    #[must_use]
    pub fn to_json(self) -> serde_json::Value {
        match self {
            Self::Number(number) if number.fract() == 0.0 => serde_json::json!(number as i64),
            Self::Number(number) => serde_json::json!(number),
            Self::Weight(weight) => serde_json::json!(weight.key()),
            Self::ControlShape(shape) => serde_json::json!(shape.key()),
            Self::TextRole(role) => serde_json::json!(role.key()),
            Self::Text(text) => serde_json::json!(text),
        }
    }
}

/// One presentation parameter.
#[derive(Debug, Clone, Copy)]
pub struct Param {
    /// The parameter's name, such as `control.regular.height_pt`.
    pub name: &'static str,
    /// The group, or `None` for the independent font families.
    pub group: Option<Group>,
    pub kind: Kind,
    pub baseline: Baseline,
    pub about: &'static str,
}

impl Param {
    /// The key path of this parameter inside a theme's JSON object.
    ///
    /// A name that starts with its group's key sits under that key; a shape
    /// parameter named for its part (`radius.tile_pt`) sits under `shape`.
    #[must_use]
    pub fn json_path(&self) -> Vec<&'static str> {
        let mut path = Vec::new();
        let rest = match self.group {
            Some(group) => {
                path.push(group.key());
                self.name
                    .strip_prefix(group.key())
                    .and_then(|rest| rest.strip_prefix('.'))
                    .unwrap_or(self.name)
            }
            None => self.name,
        };
        path.extend(rest.split('.'));
        path
    }

    /// The path inside the group's own object (the resolved theme's `values`).
    #[must_use]
    pub fn group_path(&self) -> Vec<&'static str> {
        let path = self.json_path();
        if self.group.is_some() {
            path[1..].to_vec()
        } else {
            path
        }
    }

    /// The CSS custom property: the name without its unit suffix, with dots
    /// and underscores as hyphens. `control.regular.height_pt` is
    /// `--afui-control-regular-height`.
    #[must_use]
    pub fn css_variable(&self) -> String {
        let bare = ["_pt", "_ratio", "_percent"]
            .iter()
            .find_map(|suffix| self.name.strip_suffix(suffix))
            .unwrap_or(self.name);
        format!("--afui-{}", bare.replace(['.', '_'], "-"))
    }

    /// Whether a page writes this length in CSS pixels rather than `rem`.
    /// Borders, focus rings and shadows stay crisp at any text size.
    #[must_use]
    pub fn is_pixel_length(&self) -> bool {
        self.kind == Kind::Length
            && ["border.", "focus.", "elevation."]
                .iter()
                .any(|prefix| self.name.starts_with(prefix))
    }

    /// The CSS text for one value of this parameter.
    ///
    /// Lengths become `rem` (the value over 16, so a browser's text size
    /// setting still applies) or `px`; a control's text role becomes the
    /// `font` shorthand of that role; `shape.control` becomes the corner
    /// radius it implies.
    #[must_use]
    pub fn css_value(&self, value: &serde_json::Value) -> String {
        match self.kind {
            Kind::Length => {
                let points = value.as_f64().unwrap_or_default();
                if self.is_pixel_length() {
                    format!("{}px", number(points))
                } else {
                    format!("{}rem", number(points / 16.0))
                }
            }
            Kind::Ratio => number(value.as_f64().unwrap_or_default()),
            Kind::Percent => format!("{}%", number(value.as_f64().unwrap_or_default())),
            Kind::Weight => serde_json::from_value::<Weight>(value.clone())
                .map_or_default(|weight| weight.css().to_string()),
            Kind::ControlShape => match serde_json::from_value::<ControlShape>(value.clone()) {
                Ok(ControlShape::Capsule) => "999px".to_owned(),
                _ => "var(--afui-radius-control)".to_owned(),
            },
            Kind::TextRole => {
                let role = value.as_str().unwrap_or("body");
                format!(
                    "var(--afui-text-{role}-weight) calc(var(--afui-text-{role}-size) * var(--afui-text-scale))/var(--afui-text-{role}-line-height) var(--afui-font-ui)"
                )
            }
            Kind::FontFamily => value.as_str().unwrap_or_default().to_owned(),
        }
    }
}

/// A number as CSS writes it: no trailing zeros, at most four decimals.
fn number(value: f64) -> String {
    let text = format!("{value:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

/// The smallest hit area, in points, a renderer gives an activatable element
/// under a coarse pointer, in both directions. A contract rule, not a theme
/// parameter: it holds whatever the theme says.
pub const HIT_TARGET_MIN_PT: f64 = 44.0;

/// Contract constants a page stylesheet reads by name, with their CSS value.
#[must_use]
pub fn contract_constants() -> Vec<(&'static str, String)> {
    vec![(
        "--afui-hit-target",
        format!("{}rem", number(HIT_TARGET_MIN_PT / 16.0)),
    )]
}

macro_rules! param {
    ($name:expr, $group:ident, $kind:ident, $baseline:expr, $about:expr) => {
        Param {
            name: $name,
            group: param!(@group $group),
            kind: Kind::$kind,
            baseline: $baseline,
            about: $about,
        }
    };
    (@group None) => { None };
    (@group $group:ident) => { Some(Group::$group) };
}

macro_rules! text_role {
    ($role:literal, $size:expr, $weight:ident, $line:expr, $about:literal) => {
        [
            param!(
                concat!("text.", $role, ".size_pt"),
                Text,
                Length,
                Baseline::Number($size),
                $about
            ),
            param!(
                concat!("text.", $role, ".weight"),
                Text,
                Weight,
                Baseline::Weight(Weight::$weight),
                $about
            ),
            param!(
                concat!("text.", $role, ".line_height_ratio"),
                Text,
                Ratio,
                Baseline::Number($line),
                $about
            ),
        ]
    };
}

macro_rules! control_size {
    ($size:literal, $height:expr, $padding:expr, $min:expr, $icon:expr, $text:ident) => {
        [
            param!(
                concat!("control.", $size, ".height_pt"),
                Control,
                Length,
                Baseline::Number($height),
                "Height of a control of this size"
            ),
            param!(
                concat!("control.", $size, ".padding_x_pt"),
                Control,
                Length,
                Baseline::Number($padding),
                "Space between a control's edge and its content"
            ),
            param!(
                concat!("control.", $size, ".min_width_pt"),
                Control,
                Length,
                Baseline::Number($min),
                "Narrowest a control of this size is drawn"
            ),
            param!(
                concat!("control.", $size, ".icon_pt"),
                Control,
                Length,
                Baseline::Number($icon),
                "Icon size inside a control of this size"
            ),
            param!(
                concat!("control.", $size, ".text"),
                Control,
                TextRole,
                Baseline::TextRole(TextRole::$text),
                "Text role of a control's label"
            ),
        ]
    };
}

macro_rules! elevation {
    ($level:literal, $y:expr, $blur:expr, $opacity:expr, $about:literal) => {
        [
            param!(
                concat!("elevation.", $level, ".y_pt"),
                Shape,
                Length,
                Baseline::Number($y),
                $about
            ),
            param!(
                concat!("elevation.", $level, ".blur_pt"),
                Shape,
                Length,
                Baseline::Number($blur),
                $about
            ),
            param!(
                concat!("elevation.", $level, ".opacity_percent"),
                Shape,
                Percent,
                Baseline::Number($opacity),
                "Shadow opacity of ink; a dark scheme draws no shadow"
            ),
        ]
    };
}

const FONTS: [Param; 2] = [
    param!(
        "font.ui",
        None,
        FontFamily,
        Baseline::Text(
            "-apple-system, BlinkMacSystemFont, \"Segoe UI\", system-ui, ui-sans-serif, sans-serif"
        ),
        "Interface font family; omitted means the platform font"
    ),
    param!(
        "font.mono",
        None,
        FontFamily,
        Baseline::Text("ui-monospace, SFMono-Regular, \"SF Mono\", Menlo, Consolas, monospace"),
        "Monospaced font family; omitted means the platform font"
    ),
];

const TEXT_SCALE: [Param; 1] = [param!(
    "text.scale_ratio",
    Text,
    Ratio,
    Baseline::Number(1.0),
    "Multiplies every text size"
)];
const TITLE: [Param; 3] = text_role!("title", 28.0, Bold, 1.25, "Page and view titles");
const TITLE2: [Param; 3] = text_role!("title2", 22.0, Bold, 1.25, "Second-level headings");
const TITLE3: [Param; 3] = text_role!(
    "title3",
    18.0,
    Semibold,
    1.3,
    "Third-level headings and dialog titles"
);
const HEADLINE: [Param; 3] = text_role!(
    "headline",
    15.0,
    Semibold,
    1.5,
    "Entry titles, section titles and emphasized labels"
);
const BODY: [Param; 3] = text_role!("body", 15.0, Regular, 1.5, "Running text");
const CALLOUT: [Param; 3] = text_role!(
    "callout",
    14.0,
    Regular,
    1.5,
    "Descriptions, hints and secondary lines"
);
const CAPTION: [Param; 3] = text_role!("caption", 12.8, Regular, 1.4, "Small annotations");
const LABEL: [Param; 3] = text_role!("label", 14.4, Semibold, 1.5, "Form field labels");
const MONO: [Param; 3] = text_role!("mono", 15.0, Regular, 1.5, "Code and fixed-width values");

const SPACE: [Param; 11] = [
    param!(
        "space.page_pt",
        Space,
        Length,
        Baseline::Number(16.0),
        "Inset of a panel's content from its edges"
    ),
    param!(
        "space.segment_pt",
        Space,
        Length,
        Baseline::Number(24.0),
        "Gap between the segments of a segmented panel"
    ),
    param!(
        "space.section_pt",
        Space,
        Length,
        Baseline::Number(16.0),
        "Gap between sections, and a section's own inset"
    ),
    param!(
        "space.field_pt",
        Space,
        Length,
        Baseline::Number(12.0),
        "Gap between the fields of a form"
    ),
    param!(
        "space.grid_pt",
        Space,
        Length,
        Baseline::Number(12.0),
        "Gap between and around the tiles of a grid"
    ),
    param!(
        "space.row_pt",
        Space,
        Length,
        Baseline::Number(12.0),
        "Horizontal inset of a row's content"
    ),
    param!(
        "space.inline_pt",
        Space,
        Length,
        Baseline::Number(8.0),
        "Gap between items on one line: an icon and its label, buttons in a group"
    ),
    param!(
        "space.stack_pt",
        Space,
        Length,
        Baseline::Number(4.0),
        "Gap between closely related lines, such as a title and its description"
    ),
    param!(
        "space.label_pt",
        Space,
        Length,
        Baseline::Number(6.4),
        "Gap between a field's label and its control"
    ),
    param!(
        "space.inset_pt",
        Space,
        Length,
        Baseline::Number(12.0),
        "Inset inside a small framed box: a callout, a code block, a menu"
    ),
    param!(
        "space.page_max_width_pt",
        Space,
        Length,
        Baseline::Number(1056.0),
        "Widest a panel's content column is drawn"
    ),
];

const SHAPE: [Param; 10] = [
    param!(
        "radius.control_pt",
        Shape,
        Length,
        Baseline::Number(8.0),
        "Corner radius of buttons and menu items when controls are rounded"
    ),
    param!(
        "radius.field_pt",
        Shape,
        Length,
        Baseline::Number(12.0),
        "Corner radius of text fields, pickers and choice cards"
    ),
    param!(
        "radius.tile_pt",
        Shape,
        Length,
        Baseline::Number(12.0),
        "Corner radius of tiles and form sections"
    ),
    param!(
        "radius.group_pt",
        Shape,
        Length,
        Baseline::Number(16.0),
        "Corner radius of cards, dialogs and the panel surface"
    ),
    param!(
        "radius.icon_pt",
        Shape,
        Length,
        Baseline::Number(8.0),
        "Corner radius of icon tiles and media thumbnails"
    ),
    param!(
        "shape.control",
        Shape,
        ControlShape,
        Baseline::ControlShape(ControlShape::Capsule),
        "Outline of buttons, chips and pickers: rounded or capsule"
    ),
    param!(
        "border.width_pt",
        Shape,
        Length,
        Baseline::Number(1.0),
        "Width of borders and dividers"
    ),
    param!(
        "border.strong_width_pt",
        Shape,
        Length,
        Baseline::Number(3.0),
        "Width of emphasized borders and the selection indicator"
    ),
    param!(
        "focus.width_pt",
        Shape,
        Length,
        Baseline::Number(3.0),
        "Width of the keyboard focus ring"
    ),
    param!(
        "focus.offset_pt",
        Shape,
        Length,
        Baseline::Number(2.0),
        "Gap between an element and its focus ring"
    ),
];

const ELEVATION_1: [Param; 3] = elevation!("1", 8.0, 24.0, 8.0, "Raised surfaces");
const ELEVATION_2: [Param; 3] = elevation!("2", 10.0, 32.0, 22.0, "Floating menus and popovers");

const CONTROL_SMALL: [Param; 5] = control_size!("small", 36.0, 12.8, 36.0, 16.0, Headline);
const CONTROL_REGULAR: [Param; 5] = control_size!("regular", 44.0, 16.0, 44.0, 20.0, Headline);
const CONTROL_LARGE: [Param; 5] = control_size!("large", 52.0, 24.0, 52.0, 24.0, Headline);
const CONTROL: [Param; 4] = [
    param!(
        "control.number_width_pt",
        Control,
        Length,
        Baseline::Number(96.0),
        "Width of a number input"
    ),
    param!(
        "control.disabled_opacity_percent",
        Control,
        Percent,
        Baseline::Number(55.0),
        "How opaque a control is drawn while it is out of service"
    ),
    param!(
        "control.menu_min_width_pt",
        Control,
        Length,
        Baseline::Number(176.0),
        "Narrowest a menu is drawn"
    ),
    param!(
        "control.menu_max_width_pt",
        Control,
        Length,
        Baseline::Number(352.0),
        "Widest a menu is drawn"
    ),
];

const COLLECTION: [Param; 11] = [
    param!(
        "collection.row_min_height_pt",
        Collection,
        Length,
        Baseline::Number(52.0),
        "Shortest a list row is drawn"
    ),
    param!(
        "collection.media_column_pt",
        Collection,
        Length,
        Baseline::Number(48.0),
        "Size of a row's media"
    ),
    param!(
        "collection.rail_pt",
        Collection,
        Length,
        Baseline::Number(40.0),
        "Width of the column that holds an entry's more button"
    ),
    param!(
        "collection.avatar_pt",
        Collection,
        Length,
        Baseline::Number(40.0),
        "Size of a standalone icon and an avatar picture"
    ),
    param!(
        "collection.media_min_height_pt",
        Collection,
        Length,
        Baseline::Number(144.0),
        "Shortest a video is drawn"
    ),
    param!(
        "collection.media_max_height_pt",
        Collection,
        Length,
        Baseline::Number(192.0),
        "Tallest a banner picture is drawn"
    ),
    param!(
        "collection.trailing_max_width_pt",
        Collection,
        Length,
        Baseline::Number(160.0),
        "Widest a row's trailing status is drawn"
    ),
    param!(
        "collection.cell_max_width_pt",
        Collection,
        Length,
        Baseline::Number(336.0),
        "Widest a table cell is drawn before its text wraps"
    ),
    param!(
        "collection.bar_height_pt",
        Collection,
        Length,
        Baseline::Number(48.0),
        "Height of a panel's toolbar"
    ),
    param!(
        "collection.bar_threshold_pt",
        Collection,
        Length,
        Baseline::Number(544.0),
        "Toolbar width below which a button with an icon shows only the icon"
    ),
    param!(
        "collection.narrow_threshold_pt",
        Collection,
        Length,
        Baseline::Number(640.0),
        "Panel width below which tables, fact lists and buttons take their narrow layout"
    ),
];

const FORM: [Param; 5] = [
    param!(
        "form.label_min_width_pt",
        Form,
        Length,
        Baseline::Number(128.0),
        "Narrowest the label column of a wide form is drawn"
    ),
    param!(
        "form.label_max_width_pt",
        Form,
        Length,
        Baseline::Number(224.0),
        "Widest the label column of a wide form is drawn"
    ),
    param!(
        "form.label_width_percent",
        Form,
        Percent,
        Baseline::Number(30.0),
        "Share of a wide form's width the label column takes between its bounds"
    ),
    param!(
        "form.wide_threshold_pt",
        Form,
        Length,
        Baseline::Number(544.0),
        "Form width from which labels sit beside their controls"
    ),
    param!(
        "form.dialog_width_pt",
        Form,
        Length,
        Baseline::Number(576.0),
        "Widest a dialog is drawn"
    ),
];

/// Every presentation parameter, in table order.
pub static PARAMS: std::sync::LazyLock<Vec<Param>> = std::sync::LazyLock::new(|| {
    [
        &FONTS[..],
        &TEXT_SCALE,
        &TITLE,
        &TITLE2,
        &TITLE3,
        &HEADLINE,
        &BODY,
        &CALLOUT,
        &CAPTION,
        &LABEL,
        &MONO,
        &SPACE,
        &SHAPE,
        &ELEVATION_1,
        &ELEVATION_2,
        &CONTROL_SMALL,
        &CONTROL_REGULAR,
        &CONTROL_LARGE,
        &CONTROL,
        &COLLECTION,
        &FORM,
    ]
    .concat()
});

/// The parameter with this name.
#[must_use]
pub fn param(name: &str) -> Option<&'static Param> {
    PARAMS.iter().find(|param| param.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_carry_their_unit() {
        let mut names = std::collections::BTreeSet::new();
        let mut variables = std::collections::BTreeSet::new();
        for param in PARAMS.iter() {
            assert!(names.insert(param.name), "duplicate {}", param.name);
            assert!(
                variables.insert(param.css_variable()),
                "duplicate {}",
                param.css_variable()
            );
            let suffix = match param.kind {
                Kind::Length => Some("_pt"),
                Kind::Ratio => Some("_ratio"),
                Kind::Percent => Some("_percent"),
                _ => None,
            };
            match suffix {
                Some(suffix) => assert!(param.name.ends_with(suffix), "{}", param.name),
                None => {
                    for unit in ["_pt", "_ratio", "_percent"] {
                        assert!(!param.name.ends_with(unit), "{}", param.name);
                    }
                }
            }
        }
    }

    #[test]
    fn css_names_and_values_follow_the_rules() {
        let height = param("control.regular.height_pt").unwrap();
        assert_eq!(height.css_variable(), "--afui-control-regular-height");
        assert_eq!(height.css_value(&serde_json::json!(44)), "2.75rem");
        let border = param("border.width_pt").unwrap();
        assert_eq!(border.css_value(&serde_json::json!(1)), "1px");
        let scale = param("text.scale_ratio").unwrap();
        assert_eq!(scale.css_variable(), "--afui-text-scale");
        assert_eq!(scale.css_value(&serde_json::json!(1.25)), "1.25");
        let shape = param("shape.control").unwrap();
        assert_eq!(shape.json_path(), ["shape", "control"]);
        assert_eq!(shape.css_value(&serde_json::json!("capsule")), "999px");
        let radius = param("radius.tile_pt").unwrap();
        assert_eq!(radius.json_path(), ["shape", "radius", "tile_pt"]);
        assert_eq!(radius.group_path(), ["radius", "tile_pt"]);
        assert_eq!(param("font.ui").unwrap().css_variable(), "--afui-font-ui");
    }

    #[test]
    fn density_rounds_to_half_points() {
        assert_eq!(Density::Compact.apply(44.0), 37.5);
        assert_eq!(Density::Comfortable.apply(44.0), 50.5);
        assert_eq!(Density::Regular.apply(6.4), 6.4);
    }
}
