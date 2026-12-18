//! Themes shared by web stylesheets and native hosts: color roles and the
//! presentation parameters.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An opaque sRGB color, stored at the precision used for CSS output.
/// Written in JSON as `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// An sRGB overlay with independent opacity. Written in JSON as `#rrggbbaa`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

fn hex_bytes<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != N * 2 || !digits.is_ascii() {
        return None;
    }
    let mut bytes = [0; N];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digits[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

impl std::str::FromStr for Rgb {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        hex_bytes::<3>(text)
            .map(|[red, green, blue]| Self(red, green, blue))
            .ok_or_else(|| format!("expected an sRGB color as #rrggbb, found {text:?}"))
    }
}

impl std::str::FromStr for Rgba {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        hex_bytes::<4>(text)
            .map(|[red, green, blue, alpha]| Self(red, green, blue, alpha))
            .ok_or_else(|| format!("expected an sRGB overlay as #rrggbbaa, found {text:?}"))
    }
}

macro_rules! hex_serde {
    ($($type:ty),*) => {$(
        impl Serialize for $type {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $type {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    )*};
}

hex_serde!(Rgb, Rgba);

macro_rules! hex_schema {
    ($ty:ident, $pattern:literal) => {
        impl schemars::JsonSchema for $ty {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                stringify!($ty).into()
            }

            fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
                schemars::json_schema!({"type": "string", "pattern": $pattern})
            }
        }
    };
}

hex_schema!(Rgb, "^#[0-9a-fA-F]{6}$");
hex_schema!(Rgba, "^#[0-9a-fA-F]{8}$");

impl std::fmt::Display for Rgb {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self(red, green, blue) = *self;
        write!(formatter, "#{red:02x}{green:02x}{blue:02x}")
    }
}

impl std::fmt::Display for Rgba {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self(red, green, blue, alpha) = *self;
        write!(formatter, "#{red:02x}{green:02x}{blue:02x}{alpha:02x}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scheme {
    Light,
    Dark,
}

/// Color identities shared between light and dark schemes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorInputs {
    pub neutral: Rgb,
    pub accent: Rgb,
    pub info: Rgb,
    pub warn: Rgb,
    pub danger: Rgb,
    pub ok: Rgb,
}

impl Default for ColorInputs {
    fn default() -> Self {
        Self {
            neutral: Rgb(108, 112, 116),
            accent: Rgb(8, 116, 95),
            info: Rgb(23, 105, 210),
            warn: Rgb(178, 106, 0),
            danger: Rgb(194, 54, 74),
            ok: Rgb(26, 127, 69),
        }
    }
}

/// Fixed colors for one scheme. Role names use CSS spelling without the prefix.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SchemePins {
    pub opaque: BTreeMap<String, Rgb>,
    pub overlays: BTreeMap<String, Rgba>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ColorPins {
    pub light: SchemePins,
    pub dark: SchemePins,
}

impl SchemePins {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.opaque.is_empty() && self.overlays.is_empty()
    }
}

impl ColorPins {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.light.is_empty() && self.dark.is_empty()
    }

    pub fn for_scheme(&self, scheme: Scheme) -> &SchemePins {
        match scheme {
            Scheme::Light => &self.light,
            Scheme::Dark => &self.dark,
        }
    }
}

/// The surface colors used to derive a family or measure its contrast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surfaces {
    pub page: Rgb,
    pub panel: Rgb,
    pub panel_strong: Rgb,
}

/// The five colors available for an arbitrary data-driven color identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorFamily {
    pub solid: Rgb,
    pub on: Rgb,
    pub bg: Rgb,
    pub ink: Rgb,
    pub fill: Rgba,
}

/// The files generated from the parameter table. Used by `scripts/test.sh`.
#[doc(hidden)]
pub mod generate;
mod model;
pub mod params;
mod resolve;
pub use model::{
    BorderTheme, BorderValues, CollectionTheme, CollectionValues, ColorInputsTheme,
    ControlSizeTheme, ControlSizeValues, ControlTheme, ControlValues, ElevationLevelTheme,
    ElevationLevelValues, ElevationTheme, ElevationValues, FocusTheme, FocusValues, FontTheme,
    FormTheme, FormValues, GroupState, RadiusTheme, RadiusValues, ResolvedFont, ResolvedGroups,
    ResolvedTheme, ShapeTheme, ShapeValues, SpaceTheme, SpaceValues, TextRoleTheme, TextRoleValues,
    TextTheme, TextValues, Theme, ThemeColors, ThemeDiagnostic, ThemeError, ThemeErrorKind,
    overlay, resolve_theme,
};
pub use params::{ControlShape, Density, Group, PARAMS, Param, TextRole, Weight};
pub use resolve::{ColorDiagnostic, ResolvedColors, derive_color_family, resolve_colors};

/// The storage type for a role named with its unprefixed CSS spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleKind {
    Opaque,
    Overlay,
}

/// Returns the storage type for a known role such as `panel` or `accent-fill`.
/// Names are case-sensitive and omit the `--afui-` CSS prefix.
pub fn role_kind(name: &str) -> Option<RoleKind> {
    if OVERLAY_ROLES.contains(&name) {
        Some(RoleKind::Overlay)
    } else if OPAQUE_ROLES.contains(&name)
        || FAMILY_ROLES
            .iter()
            .any(|roles| roles.names().contains(&name))
    {
        Some(RoleKind::Opaque)
    } else {
        None
    }
}

macro_rules! role_names {
    ($list:ident: $($key:ident = $name:literal),+ $(,)?) => {
        $(const $key: &str = $name;)+
        const $list: &[&str] = &[$($key),+];
    };
}

role_names! {
    OPAQUE_ROLES:
    PAGE = "page",
    PANEL = "panel",
    PANEL_STRONG = "panel-strong",
    INK = "ink",
    MUTED = "muted",
    LINE = "line",
    LINE_STRONG = "line-strong",
    FOCUS = "focus",
}

role_names! {
    OVERLAY_ROLES:
    FILL = "fill",
    FILL_STRONG = "fill-strong",
    ACCENT_FILL = "accent-fill",
    ACCENT_FILL_STRONG = "accent-fill-strong",
}

#[derive(Clone, Copy)]
struct FamilyRoles {
    identity: fn(&ColorInputs) -> Rgb,
    solid: &'static str,
    on: &'static str,
    bg: &'static str,
    ink: &'static str,
}

impl FamilyRoles {
    fn names(self) -> [&'static str; 4] {
        [self.solid, self.on, self.bg, self.ink]
    }
}

macro_rules! family_roles {
    ($($key:ident = $name:literal => $input:ident),+ $(,)?) => {
        $(const $key: FamilyRoles = FamilyRoles {
            identity: |inputs| inputs.$input,
            solid: $name,
            on: concat!("on-", $name),
            bg: concat!($name, "-bg"),
            ink: concat!($name, "-ink"),
        };)+
        const FAMILY_ROLES: &[FamilyRoles] = &[$($key),+];
    };
}

family_roles! {
    ACCENT = "accent" => accent,
    INFO = "info" => info,
    WARN = "warn" => warn,
    DANGER = "danger" => danger,
    OK = "ok" => ok,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_kind_matches_every_resolved_role() {
        for scheme in [Scheme::Light, Scheme::Dark] {
            let colors = resolve_colors(&ColorInputs::default(), &ColorPins::default(), scheme);
            assert_eq!(colors.opaque.len(), 28);
            assert_eq!(colors.overlays.len(), 4);
            for role in colors.opaque.keys() {
                assert_eq!(role_kind(role), Some(RoleKind::Opaque), "{scheme:?} {role}");
            }
            for role in colors.overlays.keys() {
                assert_eq!(
                    role_kind(role),
                    Some(RoleKind::Overlay),
                    "{scheme:?} {role}"
                );
            }
            for role in OPAQUE_ROLES
                .iter()
                .copied()
                .chain(FAMILY_ROLES.iter().flat_map(|family| family.names()))
            {
                assert!(colors.opaque.contains_key(role), "{scheme:?} {role}");
            }
            for role in OVERLAY_ROLES {
                assert!(colors.overlays.contains_key(*role), "{scheme:?} {role}");
            }
        }

        for unknown in [
            "",
            "brand",
            "--afui-panel",
            "Panel",
            " panel",
            "accent-fill-bg",
            "warn-fill",
            "on-warn-bg",
            "on-accent-ink",
            "accent-bg-ink",
        ] {
            assert_eq!(role_kind(unknown), None, "{unknown:?}");
        }
    }
}
