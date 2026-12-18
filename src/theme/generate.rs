//! The files generated from the parameter table, and the check that page
//! stylesheets write no presentation value of their own.
//!
//! `scripts/test.sh generate` writes every block; `scripts/test.sh static`
//! fails when one is stale or a stylesheet holds a literal the table should.

use std::fmt::Write;

use super::params::{Group, Kind, PARAMS, contract_constants};
use super::{ColorInputs, ColorPins, Scheme, resolve_colors};

/// A generated region of a checked-in file.
#[derive(Debug, Clone, Copy)]
pub struct Block {
    /// Path relative to the crate root.
    pub path: &'static str,
    pub name: &'static str,
    pub begin: &'static str,
    pub end: &'static str,
    pub render: fn() -> String,
}

/// Every generated block, in the files they live in.
pub const BLOCKS: &[Block] = &[
    Block {
        path: "src/page_style.css",
        name: "theme-baseline",
        begin: "  /* BEGIN GENERATED theme-baseline: scripts/test.sh generate */\n",
        end: "  /* END GENERATED theme-baseline */\n",
        render: root_block,
    },
    Block {
        path: "src/page_style.css",
        name: "theme-baseline-dark",
        begin: "    /* BEGIN GENERATED theme-baseline-dark: scripts/test.sh generate */\n",
        end: "    /* END GENERATED theme-baseline-dark */\n",
        render: dark_block,
    },
    Block {
        path: "src/page_runtime/kernel.js",
        name: "theme-names",
        begin: "  // BEGIN GENERATED theme-names: scripts/test.sh generate\n",
        end: "  // END GENERATED theme-names\n",
        render: kernel_names,
    },
    Block {
        path: "docs/theme.md",
        name: "theme-params",
        begin: "<!-- BEGIN GENERATED theme-params: scripts/test.sh generate -->\n",
        end: "<!-- END GENERATED theme-params -->\n",
        render: docs_table,
    },
];

/// The vocabulary file of the conformance suite, written whole.
pub const VOCABULARY_PATH: &str = "spec/afui-view-v1/conformance/theme/params.json";

/// The `:root` declarations of the default light color roles, every
/// parameter's baseline, and the contract constants.
#[must_use]
pub fn root_block() -> String {
    let mut out = String::new();
    let colors = resolve_colors(
        &ColorInputs::default(),
        &ColorPins::default(),
        Scheme::Light,
    );
    for (name, value) in colors.css_tokens() {
        let _ = writeln!(out, "  {name}: {value};");
    }
    for param in PARAMS.iter() {
        let _ = writeln!(
            out,
            "  {}: {};",
            param.css_variable(),
            param.css_value(&param.baseline.to_json())
        );
    }
    for (name, value) in contract_constants() {
        let _ = writeln!(out, "  {name}: {value};");
    }
    out
}

/// What the baseline changes in a dark scheme: the dark color roles, and no
/// shadow is drawn.
#[must_use]
pub fn dark_block() -> String {
    let mut out = String::new();
    let colors = resolve_colors(&ColorInputs::default(), &ColorPins::default(), Scheme::Dark);
    for (name, value) in colors.css_tokens() {
        let _ = writeln!(out, "    {name}: {value};");
    }
    for param in PARAMS.iter() {
        if param.name.starts_with("elevation.") && param.kind == Kind::Percent {
            let _ = writeln!(out, "    {}: 0%;", param.css_variable());
        }
    }
    out
}

/// Every custom property name a host may set: the color roles and the
/// presentation parameters.
#[must_use]
pub fn theme_names() -> Vec<String> {
    let colors = resolve_colors(
        &ColorInputs::default(),
        &ColorPins::default(),
        Scheme::Light,
    );
    let mut names: Vec<String> = colors.css_tokens().into_keys().collect();
    names.extend(PARAMS.iter().map(super::params::Param::css_variable));
    names
}

/// The page kernel's list of known names.
#[must_use]
pub fn kernel_names() -> String {
    let mut out = String::from("  const themeTokens = new Set([\n");
    for name in theme_names() {
        let _ = writeln!(out, "    '{name}',");
    }
    out.push_str("  ]);\n");
    out
}

fn unit(kind: Kind) -> &'static str {
    match kind {
        Kind::Length => "points",
        Kind::Ratio => "ratio",
        Kind::Percent => "percent",
        Kind::Weight => "`regular` `medium` `semibold` `bold`",
        Kind::ControlShape => "`rounded` `capsule`",
        Kind::TextRole => "text role",
        Kind::FontFamily => "font family list",
    }
}

/// The parameter table of the theme guide.
#[must_use]
pub fn docs_table() -> String {
    let mut out = String::from(
        "| Group | Parameter | CSS variable | Unit | Baseline | Use |\n|---|---|---|---|---|---|\n",
    );
    for param in PARAMS.iter() {
        let group = param.group.map_or("independent", Group::key);
        let baseline = match param.baseline.to_json() {
            serde_json::Value::String(text) if param.kind == Kind::FontFamily => {
                format!("`{}`", text.split(',').next().unwrap_or_default().trim())
            }
            serde_json::Value::String(text) => format!("`{text}`"),
            value => {
                let number = value.as_f64().unwrap_or_default();
                format!("{}", (number * 10000.0).round() / 10000.0)
            }
        };
        let _ = writeln!(
            out,
            "| `{group}` | `{}` | `{}` | {} | {baseline} | {} |",
            param.name,
            param.css_variable(),
            unit(param.kind),
            param.about
        );
    }
    out
}

/// The parameter vocabulary for renderers that do not link this crate.
#[must_use]
pub fn vocabulary_json() -> String {
    let params: Vec<_> = PARAMS
        .iter()
        .map(|param| {
            serde_json::json!({
                "name": param.name,
                "group": param.group,
                "kind": param.kind,
                "json_path": param.json_path(),
                "css_variable": param.css_variable(),
                "baseline": param.baseline.to_json(),
            })
        })
        .collect();
    let constants: Vec<_> = contract_constants()
        .into_iter()
        .map(|(name, value)| serde_json::json!({"css_variable": name, "value": value}))
        .collect();
    let document = serde_json::json!({
        "params": params,
        "contract_constants": constants,
        "color_variables": theme_names()
            .into_iter()
            .filter(|name| PARAMS.iter().all(|param| param.css_variable() != *name))
            .collect::<Vec<_>>(),
    });
    let mut text = serde_json::to_string_pretty(&document).unwrap_or_default();
    text.push('\n');
    text
}

/// Writes `content` between a block's markers.
pub fn replace_block(text: &str, block: &Block, content: &str) -> Result<String, String> {
    let start = text
        .find(block.begin)
        .ok_or_else(|| format!("{}: no `{}` begin marker", block.path, block.name))?;
    let inner = start + block.begin.len();
    let end = text[inner..]
        .find(block.end)
        .map(|offset| inner + offset)
        .ok_or_else(|| format!("{}: no `{}` end marker", block.path, block.name))?;
    Ok(format!("{}{}{}", &text[..inner], content, &text[end..]))
}

/// The theme conformance suite: renderer-independent cases that measure a
/// sample view under a theme against the resolved parameters.
pub const CONFORMANCE_ROOT: &str = "spec/afui-view-v1/conformance/theme";

/// What one expectation row expects of `resolved`: a length or count in
/// points (CSS pixels), or `None` when a group it depends on is left to the
/// platform. A page asserts the baseline value then; a native renderer its
/// platform primitive.
#[must_use]
pub fn expected_value(
    measure: &str,
    param_name: &str,
    resolved: &super::ResolvedTheme,
) -> Option<f64> {
    let param = super::params::param(param_name)?;
    let value = resolved.value(param)?;
    let text = resolved.groups.text.values();
    let role_values =
        |role: super::TextRole| text.map(|text| (text.scale_ratio, text.role(role).clone()));
    match (measure, param.kind) {
        ("font_size" | "line_height", Kind::TextRole) => {
            let role: super::TextRole = serde_json::from_value(value).ok()?;
            let (scale, values) = role_values(role)?;
            let size = values.size_pt * scale;
            Some(if measure == "font_size" {
                size
            } else {
                size * values.line_height_ratio
            })
        }
        ("font_size", Kind::Length) | ("line_height", Kind::Ratio) => {
            let name = param.name.strip_prefix("text.")?;
            let role_key = name.split('.').next()?;
            let role = super::TextRole::ALL
                .into_iter()
                .find(|role| role.key() == role_key)?;
            let (scale, values) = role_values(role)?;
            let size = values.size_pt * scale;
            Some(if measure == "font_size" {
                size
            } else {
                size * values.line_height_ratio
            })
        }
        (_, Kind::Length) => value.as_f64(),
        _ => None,
    }
}

fn json_files(directory: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory).map_or_default(|entries| {
        entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".json"))
            .collect()
    });
    names.sort();
    names
}

/// Every generated file of the conformance suite: one case per sample view
/// and theme, with its expectations, and the manifest that names the catalog
/// version and lists every file by path and hash.
///
/// `sha256` gives the lowercase hex SHA-256 of a file's bytes, the hash a
/// renderer in another language checks.
pub fn conformance_files(
    crate_root: &std::path::Path,
    sha256: &dyn Fn(&[u8]) -> String,
) -> Result<Vec<(String, String)>, String> {
    let root = crate_root.join(CONFORMANCE_ROOT);
    let mut files = Vec::new();
    let mut listed = Vec::new();
    let read = |path: &str| -> Result<String, String> {
        std::fs::read_to_string(root.join(path)).map_err(|error| format!("{path}: {error}"))
    };
    for theme_name in json_files(&root.join("themes")) {
        let theme_path = format!("themes/{theme_name}");
        let theme_text = read(&theme_path)?;
        let theme = super::Theme::from_json(&theme_text)
            .map_err(|error| format!("{theme_path}: {error}"))?;
        let resolved = super::resolve_theme(&theme, Scheme::Light);
        if !resolved.diagnostics.is_empty() {
            return Err(format!("{theme_path}: {:?}", resolved.diagnostics));
        }
        listed.push(("themes", theme_path.clone(), theme_text));
        for view_name in json_files(&root.join("views")) {
            let view_path = format!("views/{view_name}");
            let view: serde_json::Value = serde_json::from_str(&read(&view_path)?)
                .map_err(|error| format!("{view_path}: {error}"))?;
            let mut rows = Vec::new();
            for row in view["measure"].as_array().into_iter().flatten() {
                let measure = row["measure"].as_str().unwrap_or_default();
                let param = row["param"].as_str().unwrap_or_default();
                if super::params::param(param).is_none() {
                    return Err(format!("{view_path}: unknown parameter {param}"));
                }
                let mut row = row.clone();
                row["expected"] = match expected_value(measure, param, &resolved) {
                    Some(value) => serde_json::json!((value * 1000.0).round() / 1000.0),
                    None => serde_json::json!("platform"),
                };
                rows.push(row);
            }
            let id = format!(
                "{}-{}",
                view_name.trim_end_matches(".json"),
                theme_name.trim_end_matches(".json")
            );
            let case = serde_json::json!({
                "id": id,
                "view": view_path,
                "theme": theme_path,
                "scheme": "light",
                "expect": rows,
            });
            let mut text = serde_json::to_string_pretty(&case).unwrap_or_default();
            text.push('\n');
            let path = format!("cases/{id}.json");
            listed.push(("cases", path.clone(), text.clone()));
            files.push((format!("{CONFORMANCE_ROOT}/{path}"), text));
        }
    }
    for view_name in json_files(&root.join("views")) {
        let path = format!("views/{view_name}");
        listed.push(("views", path.clone(), read(&path)?));
    }
    for name in json_files(&root.join("interaction")) {
        let path = format!("interaction/{name}");
        listed.push(("interaction", path.clone(), read(&path)?));
    }
    listed.push(("params", "params.json".to_owned(), vocabulary_json()));
    let catalog_path = "spec/afui-view-v1/catalog.json";
    let catalog: serde_json::Value = std::fs::read_to_string(crate_root.join(catalog_path))
        .map_err(|error| format!("{catalog_path}: {error}"))
        .and_then(|text| {
            serde_json::from_str(&text).map_err(|error| format!("{catalog_path}: {error}"))
        })?;
    let mut manifest = serde_json::Map::new();
    // The sample views are View messages, written against this catalog version.
    manifest.insert("catalog_version".to_owned(), catalog["version"].clone());
    for (kind, path, text) in &listed {
        let entry = serde_json::json!({"path": path, "sha256": sha256(text.as_bytes())});
        if *kind == "params" {
            manifest.insert("params".to_owned(), entry);
        } else if let serde_json::Value::Array(entries) = manifest
            .entry(*kind)
            .or_insert_with(|| serde_json::json!([]))
        {
            entries.push(entry);
        }
    }
    let mut text =
        serde_json::to_string_pretty(&serde_json::Value::Object(manifest)).unwrap_or_default();
    text.push('\n');
    files.push((format!("{CONFORMANCE_ROOT}/manifest.json"), text));
    Ok(files)
}

/// A presentation literal a stylesheet wrote instead of reading a parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Literal {
    pub line: usize,
    pub text: String,
}

/// The stylesheets held to the rule.
pub const SCANNED_STYLESHEETS: &[&str] = &["src/page_style.css", "src/view/page.css"];

/// Finds presentation literals in a stylesheet, outside its comments, its
/// `@layer` blocks and its generated blocks.
///
/// Allowed are the geometric and motion constants: zero, `100%`, the full
/// viewport (`100vw`, `100vh`, `100dvh`), `1fr`, `999px` (a capsule),
/// `currentColor`, durations, an `opacity` of 0 or 1, and plain numbers in
/// `calc()` and grid placement. Everything else is a length, a percentage, a
/// weight, an opacity, a line height or a color that belongs in the table.
#[must_use]
pub fn scan_literals(css: &str) -> Vec<Literal> {
    let mut literals = Vec::new();
    let masked = mask(css);
    for (index, line) in masked.lines().enumerate() {
        for declaration in line.split([';', '{', '}']) {
            let Some((property, value)) = declaration.split_once(':') else {
                continue;
            };
            let property = property.trim();
            if property.starts_with("--") && !property.starts_with("--afui-") {
                literals.push(Literal {
                    line: index + 1,
                    text: format!("private custom property {property}"),
                });
            }
            if property.is_empty() || property.contains(' ') || property.starts_with('@') {
                continue;
            }
            for token in value_tokens(value) {
                if is_literal(property, &token) {
                    literals.push(Literal {
                        line: index + 1,
                        text: format!("{property}: {token}"),
                    });
                }
            }
        }
        if let Some(query) = line.trim_start().strip_prefix("@media")
            && query.chars().any(|character| character.is_ascii_digit())
        {
            literals.push(Literal {
                line: index + 1,
                text: format!("@media{query}"),
            });
        }
        if line.trim_start().starts_with("@container") {
            literals.push(Literal {
                line: index + 1,
                text: line.trim().to_owned(),
            });
        }
    }
    literals
}

/// Blanks comments, `@layer` blocks and generated blocks, keeping line
/// numbers.
fn mask(css: &str) -> String {
    let mut out: Vec<char> = css.chars().collect();
    let blank = |out: &mut Vec<char>, from: usize, to: usize| {
        for character in &mut out[from..to] {
            if *character != '\n' {
                *character = ' ';
            }
        }
    };
    let text: String = out.iter().collect();
    // Generated blocks.
    let mut search = 0;
    while let Some(start) = text[search..].find("/* BEGIN GENERATED") {
        let start = search + start;
        let end = text[start..]
            .find("/* END GENERATED")
            .map_or(text.len(), |offset| start + offset);
        let from = text[..start].chars().count();
        let to = text[..end].chars().count();
        blank(&mut out, from, to);
        search = end + 1;
    }
    // Comments.
    let mut index = 0;
    while index + 1 < out.len() {
        if out[index] == '/' && out[index + 1] == '*' {
            let start = index;
            index += 2;
            while index + 1 < out.len() && !(out[index] == '*' && out[index + 1] == '/') {
                index += 1;
            }
            let end = (index + 2).min(out.len());
            blank(&mut out, start, end);
            index = end;
        } else {
            index += 1;
        }
    }
    // `@layer NAME {` blocks; a statement `@layer a, b;` has no body.
    let text: String = out.iter().collect();
    let mut search = 0;
    while let Some(offset) = text[search..].find("@layer") {
        let start = search + offset;
        let statement_end = text[start..].find(';').map(|at| start + at);
        let open = text[start..].find('{').map(|at| start + at);
        match (open, statement_end) {
            (Some(open), Some(end)) if end < open => search = end + 1,
            (Some(open), _) => {
                let mut depth = 0;
                let mut close = text.len();
                for (at, character) in text[open..].char_indices() {
                    match character {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                close = open + at + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let from = text[..start].chars().count();
                let to = text[..close].chars().count();
                blank(&mut out, from, to);
                search = close;
            }
            (None, _) => break,
        }
    }
    out.into_iter().collect()
}

fn value_tokens(value: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for character in value.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '.' | '%' | '#' | '-') {
            current.push(character);
        } else {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            if character == '/' {
                tokens.push("/".to_owned());
            }
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

const UNITS: &[&str] = &[
    "px", "rem", "em", "ch", "ex", "vw", "vh", "dvh", "svh", "lvh", "vmin", "vmax", "lh", "pt", "%",
];
const ALLOWED: &[&str] = &["100%", "100vw", "100vh", "100dvh", "1fr", "999px"];
const NUMERIC_PROPERTIES: &[&str] = &[
    "font-weight",
    "opacity",
    "line-height",
    "line-clamp",
    "-webkit-line-clamp",
    "aspect-ratio",
    "letter-spacing",
];

fn is_literal(property: &str, token: &str) -> bool {
    if token.starts_with("--") || token.starts_with("var") {
        return false;
    }
    if let Some(hex) = token.strip_prefix('#') {
        return hex.chars().all(|character| character.is_ascii_hexdigit()) && !hex.is_empty();
    }
    let token = token.trim_start_matches('-');
    let numeric_end = token
        .find(|character: char| !(character.is_ascii_digit() || character == '.'))
        .unwrap_or(token.len());
    let (number, unit) = token.split_at(numeric_end);
    if number.is_empty() || number == "." {
        return false;
    }
    let value: f64 = number.parse().unwrap_or(f64::NAN);
    if value == 0.0 {
        return false;
    }
    if unit.is_empty() {
        return NUMERIC_PROPERTIES.contains(&property) && !(property == "opacity" && value == 1.0);
    }
    if ALLOWED.contains(&token) {
        return false;
    }
    UNITS.contains(&unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_are_found_outside_layers_comments_and_generated_blocks() {
        let css = "@layer theme, base;\n@layer base {\n  a { margin: 4px; }\n}\n/* 3px */\nb { padding: 3px; width: 100%; opacity: .5; font-weight: 600; }\nc { inset: 0; color: #fff; border-radius: 999px; }\n:root {\n  /* BEGIN GENERATED theme-baseline: x */\n  --afui-x: 2rem;\n  /* END GENERATED theme-baseline */\n  --view-y: var(--afui-x);\n}\n@media (max-width: 40rem) {}\n";
        let found: Vec<_> = scan_literals(css)
            .into_iter()
            .map(|literal| (literal.line, literal.text))
            .collect();
        assert_eq!(
            found,
            [
                (6, "padding: 3px".to_owned()),
                (6, "opacity: .5".to_owned()),
                (6, "font-weight: 600".to_owned()),
                (7, "color: #fff".to_owned()),
                (12, "private custom property --view-y".to_owned()),
                (14, "@media (max-width: 40rem) {}".to_owned()),
            ]
        );
    }

    #[test]
    fn the_vocabulary_lists_every_parameter() {
        let vocabulary: serde_json::Value = serde_json::from_str(&vocabulary_json()).unwrap();
        assert_eq!(vocabulary["params"].as_array().unwrap().len(), PARAMS.len());
        assert_eq!(vocabulary["color_variables"].as_array().unwrap().len(), 32);
    }
}
