use std::collections::BTreeMap;

use perceive_color::{Color, Oklch, apca::apca_contrast, oklch::gamut_map, wcag::contrast_ratio};

use super::{
    ACCENT, ACCENT_FILL, ACCENT_FILL_STRONG, ColorFamily, ColorInputs, ColorPins, FAMILY_ROLES,
    FILL, FILL_STRONG, FOCUS, INK, LINE, LINE_STRONG, MUTED, PAGE, PANEL, PANEL_STRONG, Rgb, Rgba,
    Scheme, Surfaces,
};

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorDiagnostic {
    Contrast {
        foreground: String,
        background: String,
        minimum: f64,
        actual: f64,
    },
    SurfaceOrder,
    NeutralTint,
    UnknownPin(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedColors {
    pub surfaces: Surfaces,
    pub opaque: BTreeMap<String, Rgb>,
    pub overlays: BTreeMap<String, Rgba>,
    pub diagnostics: Vec<ColorDiagnostic>,
}

impl ResolvedColors {
    pub fn css_tokens(&self) -> BTreeMap<String, String> {
        self.opaque
            .iter()
            .map(|(role, color)| (format!("--afui-{role}"), color.to_string()))
            .chain(
                self.overlays
                    .iter()
                    .map(|(role, color)| (format!("--afui-{role}"), color.to_string())),
            )
            .collect()
    }
}

impl From<Rgb> for Color {
    fn from(Rgb(red, green, blue): Rgb) -> Self {
        Self::from_srgb8(red, green, blue)
    }
}

fn tone(seed: Oklch, l: f64) -> Rgb {
    let (red, green, blue) = Color::from_oklch(gamut_map(Oklch { l, ..seed })).to_srgb8();
    Rgb(red, green, blue)
}

fn ratio(foreground: Rgb, background: Rgb) -> f64 {
    contrast_ratio(foreground.into(), background.into())
}

fn lc(foreground: Rgb, background: Rgb) -> f64 {
    apca_contrast(foreground.into(), background.into()).abs()
}

impl Surfaces {
    fn named(self) -> [(&'static str, Rgb); 3] {
        [
            (PAGE, self.page),
            (PANEL, self.panel),
            (PANEL_STRONG, self.panel_strong),
        ]
    }
}

// Choose the nearest lightness to the input among candidates that meet both
// targets. If a pin makes the targets incompatible, prioritize the WCAG floor.
fn solve(seed: Oklch, backgrounds: &[Rgb], floor: f64, target: f64) -> Rgb {
    (0..=512)
        .map(|step| f64::from(step) / 512.0)
        .chain([seed.l])
        .map(|lightness| {
            let color = tone(seed, lightness);
            let ratio = backgrounds
                .iter()
                .map(|&bg| ratio(color, bg))
                .fold(f64::INFINITY, f64::min);
            let lc = backgrounds
                .iter()
                .map(|&bg| lc(color, bg))
                .fold(f64::INFINITY, f64::min);
            let score = (
                (floor - ratio).max(0.0),
                (target - lc).max(0.0),
                (seed.l - lightness).abs(),
            );
            (color, score)
        })
        .min_by(|(_, a), (_, b)| {
            a.0.total_cmp(&b.0)
                .then(a.1.total_cmp(&b.1))
                .then(a.2.total_cmp(&b.2))
        })
        .map_or(Rgb(0, 0, 0), |(color, _)| color)
}

fn overlay(base: Rgb, surfaces: Surfaces, delta: f64) -> Rgba {
    let Rgb(red, green, blue) = base;
    let mut best = (0, f64::INFINITY);
    for alpha in 0..=255 {
        let amount = f64::from(alpha) / 255.0;
        let mix = |back, front| {
            (f64::from(back) * (1.0 - amount) + f64::from(front) * amount).round() as u8
        };
        let error = surfaces
            .named()
            .iter()
            .map(|&(_, background)| {
                let Rgb(r, g, b) = background;
                let mixed = Rgb(mix(r, red), mix(g, green), mix(b, blue));
                let actual =
                    (Color::from(mixed).to_oklch().l - Color::from(background).to_oklch().l).abs();
                (actual - delta).abs()
            })
            .fold(0.0, f64::max);
        if error < best.1 {
            best = (alpha, error);
        }
    }
    Rgba(red, green, blue, best.0)
}

// A mid-tone solid such as a saturated blue reads better with a white label,
// yet white can fall just short of the 4.5 WCAG floor on it, which would turn
// the label black. Deepen such a solid until white meets the floor, as long as
// it still stands out from the page.
fn white_label_solid(solid: Rgb, page: Rgb) -> Rgb {
    let white = Rgb(255, 255, 255);
    let black = Rgb(0, 0, 0);
    if ratio(white, solid) >= 4.5 || lc(white, solid) <= lc(black, solid) {
        return solid;
    }
    let deeper = solve(Color::from(solid).to_oklch(), &[white], 4.5, 0.0);
    if ratio(deeper, page) >= 3.0 {
        deeper
    } else {
        solid
    }
}

fn solid_foreground(solid: Rgb) -> Rgb {
    let black = Rgb(0, 0, 0);
    let white = Rgb(255, 255, 255);
    if ratio(white, solid) >= 4.5
        && (ratio(black, solid) < 4.5 || lc(white, solid) > lc(black, solid))
    {
        white
    } else {
        black
    }
}

#[derive(Default)]
struct FamilyPins {
    solid: Option<Rgb>,
    on: Option<Rgb>,
    bg: Option<Rgb>,
    ink: Option<Rgb>,
}

// `labelled` marks a theme role, whose solid fills buttons and badges with an
// `on` label; a derived family such as an automatic tint keeps its lightness.
fn family(
    identity: Rgb,
    surfaces: Surfaces,
    scheme: Scheme,
    pins: FamilyPins,
    labelled: bool,
) -> ColorFamily {
    let seed = Color::from(identity).to_oklch();
    let solid = pins.solid.unwrap_or_else(|| {
        if ratio(identity, surfaces.page) >= 3.0 {
            identity
        } else {
            solve(seed, &[surfaces.page], 3.0, 0.0)
        }
    });
    let solid = if labelled && pins.solid.is_none() && pins.on.is_none() {
        white_label_solid(solid, surfaces.page)
    } else {
        solid
    };
    let on = pins.on.unwrap_or_else(|| solid_foreground(solid));
    let bg = pins.bg.unwrap_or_else(|| {
        let page = Color::from(surfaces.page).to_oklch().l;
        let lightness = match scheme {
            Scheme::Light => (page - 0.045).clamp(0.88, 1.0),
            Scheme::Dark => (page + 0.045).clamp(0.0, 0.31),
        };
        let c = if seed.c < 0.000_001 {
            0.0
        } else {
            seed.c.clamp(0.012, 0.045)
        };
        tone(Oklch { c, ..seed }, lightness)
    });
    let ink = pins.ink.unwrap_or_else(|| {
        solve(
            seed,
            &[surfaces.page, surfaces.panel, surfaces.panel_strong, bg],
            4.5,
            60.0,
        )
    });
    ColorFamily {
        solid,
        on,
        bg,
        ink,
        fill: overlay(ink, surfaces, 0.055),
    }
}

pub fn derive_color_family(identity: Rgb, surfaces: Surfaces, scheme: Scheme) -> ColorFamily {
    family(identity, surfaces, scheme, FamilyPins::default(), false)
}

pub fn resolve_colors(inputs: &ColorInputs, pins: &ColorPins, scheme: Scheme) -> ResolvedColors {
    let pins = pins.for_scheme(scheme);
    let get = |role: &str| pins.opaque.get(role).copied();
    let seed = Color::from(inputs.neutral).to_oklch();
    let (page_l, panel_l, strong_l) = match scheme {
        Scheme::Light => (0.975, 1.0, 0.93),
        Scheme::Dark => (0.16, 0.21, 0.26),
    };
    let surfaces = Surfaces {
        page: get(PAGE).unwrap_or_else(|| tone(seed, page_l)),
        panel: get(PANEL).unwrap_or_else(|| tone(seed, panel_l)),
        panel_strong: get(PANEL_STRONG).unwrap_or_else(|| tone(seed, strong_l)),
    };
    let mut opaque: BTreeMap<_, _> = surfaces
        .named()
        .map(|(name, color)| (name.to_owned(), color))
        .into();
    let mut backgrounds = surfaces.named().map(|(_, color)| color).to_vec();
    for roles in FAMILY_ROLES {
        let colors = family(
            (roles.identity)(inputs),
            surfaces,
            scheme,
            FamilyPins {
                solid: get(roles.solid),
                on: get(roles.on),
                bg: get(roles.bg),
                ink: get(roles.ink),
            },
            true,
        );
        backgrounds.push(colors.bg);
        opaque.extend([
            (roles.solid.to_owned(), colors.solid),
            (roles.on.to_owned(), colors.on),
            (roles.bg.to_owned(), colors.bg),
            (roles.ink.to_owned(), colors.ink),
        ]);
    }
    let ink = get(INK).unwrap_or_else(|| solve(Oklch { l: 0.5, ..seed }, &backgrounds, 7.0, 75.0));
    let surface_colors = &backgrounds[..3];
    let muted =
        get(MUTED).unwrap_or_else(|| solve(Oklch { l: 0.5, ..seed }, surface_colors, 4.5, 60.0));
    let page_tone = Oklch {
        l: Color::from(surfaces.page).to_oklch().l,
        ..seed
    };
    let line_strong =
        get(LINE_STRONG).unwrap_or_else(|| solve(page_tone, surface_colors, 3.0, 30.0));
    let line =
        get(LINE).unwrap_or_else(|| solve(page_tone, &[surfaces.page, surfaces.panel], 0.0, 12.0));
    let accent_ink = opaque[ACCENT.ink];
    opaque.extend([
        (INK.into(), ink),
        (MUTED.into(), muted),
        (LINE.into(), line),
        (LINE_STRONG.into(), line_strong),
        (FOCUS.into(), get(FOCUS).unwrap_or(accent_ink)),
    ]);
    let overlays: BTreeMap<_, _> = [
        (FILL, ink, 0.035),
        (FILL_STRONG, ink, 0.07),
        (ACCENT_FILL, accent_ink, 0.055),
        (ACCENT_FILL_STRONG, accent_ink, 0.10),
    ]
    .into_iter()
    .map(|(name, base, delta)| {
        (
            name.into(),
            pins.overlays
                .get(name)
                .copied()
                .unwrap_or_else(|| overlay(base, surfaces, delta)),
        )
    })
    .collect();

    let mut diagnostics = Vec::new();
    let mut check = |foreground: &str, background: &str, minimum| {
        let actual = ratio(opaque[foreground], opaque[background]);
        if actual < minimum {
            diagnostics.push(ColorDiagnostic::Contrast {
                foreground: foreground.into(),
                background: background.into(),
                minimum,
                actual,
            });
        }
    };
    for (surface, _) in surfaces.named() {
        for (role, floor) in [(INK, 7.0), (MUTED, 4.5), (LINE_STRONG, 3.0), (FOCUS, 3.0)] {
            check(role, surface, floor);
        }
    }
    for roles in FAMILY_ROLES {
        check(roles.solid, PAGE, 3.0);
        check(roles.on, roles.solid, 4.5);
        check(INK, roles.bg, 7.0);
        check(roles.ink, roles.bg, 4.5);
        for (surface, _) in surfaces.named() {
            check(roles.ink, surface, 4.5);
        }
    }
    let [page, panel, strong] = surfaces
        .named()
        .map(|(_, color)| Color::from(color).to_oklch().l);
    if !match scheme {
        Scheme::Light => strong < page && page < panel,
        Scheme::Dark => page < panel && panel < strong,
    } {
        diagnostics.push(ColorDiagnostic::SurfaceOrder);
    }
    if get(PAGE).is_some() {
        let page = Color::from(surfaces.page).to_oklch();
        let expected = Color::from(tone(seed, page.l)).to_oklch();
        let radians = |color: Oklch| color.h.to_radians();
        let distance = (page.c * radians(page).cos() - expected.c * radians(expected).cos())
            .hypot(page.c * radians(page).sin() - expected.c * radians(expected).sin());
        if distance > 0.025 {
            diagnostics.push(ColorDiagnostic::NeutralTint);
        }
    }
    diagnostics.extend(
        pins.opaque
            .keys()
            .filter(|role| !opaque.contains_key(*role))
            .chain(
                pins.overlays
                    .keys()
                    .filter(|role| !overlays.contains_key(*role)),
            )
            .cloned()
            .map(ColorDiagnostic::UnknownPin),
    );
    ResolvedColors {
        surfaces,
        opaque,
        overlays,
        diagnostics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_random_palettes_meet_output_constraints() {
        let mut random = 0x8dae_47e3_u32;
        let mut rgb = || {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [red, green, blue, _] = random.to_be_bytes();
            Rgb(red, green, blue)
        };
        let default = ColorInputs::default();
        let extremes = [
            Rgb(0, 0, 0),
            Rgb(255, 255, 255),
            Rgb(255, 240, 0),
            Rgb(140, 135, 130),
        ];
        let inputs = std::iter::once(default)
            .chain(extremes.map(|accent| ColorInputs {
                neutral: Rgb(128, 128, 128),
                accent,
                ..default
            }))
            .chain((0..120).map(|_| ColorInputs {
                neutral: rgb(),
                accent: rgb(),
                info: rgb(),
                warn: rgb(),
                danger: rgb(),
                ok: rgb(),
            }));
        for input in inputs {
            for scheme in [Scheme::Light, Scheme::Dark] {
                let colors = resolve_colors(&input, &ColorPins::default(), scheme);
                assert!(
                    colors.diagnostics.is_empty(),
                    "{scheme:?} {input:?}: {:?}",
                    colors.diagnostics
                );
                assert_eq!(colors.css_tokens().len(), 32);
            }
        }
    }

    #[test]
    fn pins_apply_to_one_scheme_and_participate_in_resolution() {
        let input = ColorInputs::default();
        let mut pins = ColorPins::default();
        let default_dark = resolve_colors(&input, &pins, Scheme::Dark);
        pins.light.opaque.insert("warn".into(), Rgb(0, 0, 0));
        let light = resolve_colors(&input, &pins, Scheme::Light);
        assert_eq!(light.opaque["warn"], Rgb(0, 0, 0));
        assert_eq!(light.opaque["on-warn"], Rgb(255, 255, 255));
        assert_eq!(resolve_colors(&input, &pins, Scheme::Dark), default_dark);

        pins.light.opaque.insert(PAGE.into(), Rgb(166, 25, 50));
        pins.light.opaque.insert(INK.into(), Rgb(166, 25, 50));
        let light = resolve_colors(&input, &pins, Scheme::Light);
        assert_eq!(light.opaque[INK], light.surfaces.page);
        assert!(light.diagnostics.contains(&ColorDiagnostic::NeutralTint));
        assert!(light.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            ColorDiagnostic::Contrast { foreground, background, .. }
                if foreground == INK && background == PAGE
        )));
    }

    #[test]
    fn data_color_uses_the_same_family_rules() {
        let input = ColorInputs::default();
        for scheme in [Scheme::Light, Scheme::Dark] {
            let roles = resolve_colors(&input, &ColorPins::default(), scheme);
            let family = derive_color_family(input.accent, roles.surfaces, scheme);
            assert_eq!(family.solid, roles.opaque["accent"]);
            assert_eq!(family.on, roles.opaque["on-accent"]);
            assert_eq!(family.bg, roles.opaque["accent-bg"]);
            assert_eq!(family.ink, roles.opaque[ACCENT.ink]);
            assert_eq!(family.fill, roles.overlays[ACCENT_FILL]);
        }
    }
}
