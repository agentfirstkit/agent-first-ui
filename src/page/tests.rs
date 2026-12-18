use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use minijinja::value::Value;
use serde::Serialize;

use super::*;
use crate::{Error, UiTemplateOrigin};

#[derive(Serialize)]
struct EmptyDocument {}

fn builtin_frontend() -> UiFrontend {
    UiFrontend::builtin("reviewer", "console", crate::UiVersion::new(1, 0))
}

#[test]
fn a_broken_partial_is_named_instead_of_the_entry() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page")
        .fallback("{% include 'panel' %}<!-- marker -->")
        .template_at("panel", "templates/panel.html", "{% if %}")
        .runtime_marker("<!-- marker -->")
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(
        matches!(&error, Error::PageRender {
        template, origin: Some(UiTemplateOrigin::Fallback), ..
    } if template == "panel"),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("(built-in fallback for `templates/panel.html`): line 1:")
    );
}

#[test]
fn a_broken_override_file_is_named_with_its_path() {
    let root = temp_root("broken-partial");
    let path = "templates/panel.json.j2";
    let frontend = overridden_frontend(&root, path, "{% if %}");
    let error = UiPage::json_builder(&frontend)
        .entry("page")
        .fallback("{% include 'panel' %}")
        .template_at("panel", path, "null")
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(
        matches!(&error, Error::PageRender {
        template, frontend_path: Some(file), origin: Some(UiTemplateOrigin::Override), ..
    } if template == "panel" && file == path),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("(override file `templates/panel.json.j2`)")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_runtime_error_inside_an_included_partial_names_the_partial() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page")
        .fallback("{% include 'panel' %}<!-- marker -->")
        .template("panel", "\n{{ 'text' | missing_filter }}")
        .runtime_marker("<!-- marker -->")
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(
        matches!(&error, Error::PageRender { template, detail, .. }
        if template == "panel" && detail.starts_with("line 2:") && detail.contains("missing_filter")),
        "{error}"
    );
}

#[test]
fn a_missing_entry_reports_no_file_and_no_origin() {
    let frontend = builtin_frontend();
    let error = UiPage::json_builder(&frontend)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(
        matches!(
            error,
            Error::PageRender {
                frontend_path: None,
                origin: None,
                ..
            }
        ),
        "{error}"
    );
}

/// A page with every builder call satisfied, no override involved.
#[test]
fn a_complete_page_gets_its_runtime_spliced_in_and_nothing_else() {
    let frontend = builtin_frontend();
    let page = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<main><p id=\"status\">ok</p><!-- marker --></main>")
        .requires_elements(&["status"])
        .runtime_marker("<!-- marker -->")
        .runtime(Some("<script>run()</script>".to_owned()))
        .render(&EmptyDocument {})
        .unwrap();
    assert!(page.contains("<script>run()</script>"));
    assert!(!page.contains("<!-- marker -->"));
}

/// `None` still requires the marker to be present — it is replaced with
/// nothing, not skipped.
#[test]
fn no_runtime_still_requires_the_marker_and_replaces_it_with_nothing() {
    let frontend = builtin_frontend();
    let page = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<main><!-- marker --></main>")
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap();
    assert_eq!(page, "<main></main>");
}

/// A missing element id is reported by name, not as a generic failure.
#[test]
fn a_missing_required_element_is_named_in_the_error() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<main id=\"tree\"><!-- marker --></main>")
        .requires_elements(&["tree", "status"])
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }));
    assert!(error.to_string().contains("`status`"), "{error}");
}

/// Everything a page is missing is named in one failure, across all three
/// kinds of hook.
///
/// Somebody writing a replacement page cannot read the contract from
/// where they are standing — they find it by rendering. Naming one miss
/// at a time turns a page that is missing five hooks into five renders,
/// each of which sends them back for a fix they could have made in the
/// same sitting as the others.
#[test]
fn every_missing_hook_is_named_in_one_failure() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<main id=\"tree\"><!-- marker --></main>")
        .requires_elements(&["tree", "status", "viewer"])
        .requires_attribute_values("data-decision", ["approve", "refuse"])
        .requires_attributes(["data-live"])
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
    let reported = error.to_string();
    for hook in [
        "`status`",
        "`viewer`",
        "data-decision=\\\"approve\\\"",
        "data-decision=\\\"refuse\\\"",
        "`data-live`",
    ] {
        let hook = hook.replace("\\\"", "\"");
        assert!(reported.contains(&hook), "`{hook}` missing from {reported}");
    }
    assert!(!reported.contains("`tree`"), "{reported}");
}

/// A required id must match exactly — a page that only has a longer id
/// sharing the same prefix has not satisfied the contract.
#[test]
fn a_required_element_id_is_matched_exactly_not_as_a_prefix() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<main id=\"tree-empty\"><!-- marker --></main>")
        .requires_elements(&["tree"])
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }));
}

/// Attribute names and comments are inert text, not element identities.
#[test]
fn data_attributes_and_comments_do_not_satisfy_an_element_contract() {
    let frontend = builtin_frontend();
    for fallback in [
        "<main data-id=\"status\"><!-- marker --></main>",
        "<main><!-- id=\"status\" --><!-- marker --></main>",
    ] {
        let error = UiPage::builder(&frontend)
            .entry("page.html.j2")
            .fallback(fallback)
            .requires_elements(&["status"])
            .runtime_marker("<!-- marker -->")
            .runtime(None)
            .render(&EmptyDocument {})
            .unwrap_err();
        assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
    }
}

#[test]
fn an_element_inside_an_inert_template_does_not_satisfy_the_runtime_contract() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<template><p id=\"status\"></p></template><!-- marker -->")
        .requires_elements(&["status"])
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
    assert!(error.to_string().contains("`status`"), "{error}");
}

#[derive(Serialize)]
struct ElementMap {
    status: &'static str,
    decision: &'static str,
}

#[test]
fn a_serialized_element_map_is_the_runtime_contract() {
    let frontend = builtin_frontend();
    let ids = ElementMap {
        status: "status",
        decision: "decision",
    };
    let page = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback(
            "<main><p id=\"status\"></p><button id=\"decision\"></button><!-- marker --></main>",
        )
        .requires_element_map(&ids)
        .unwrap()
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap();
    assert!(page.contains("id=\"decision\""));
}

/// Each `requires_*` call adds to the contract. A list followed by a map
/// used to keep only the map, so a page missing a listed id opened anyway.
#[test]
fn required_element_calls_add_to_one_another() {
    let frontend = builtin_frontend();
    let ids = ElementMap {
        status: "status",
        decision: "decision",
    };
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback(
            "<main><p id=\"status\"></p><button id=\"decision\"></button><!-- marker --></main>",
        )
        .requires_elements(&["tree"])
        .requires_element_map(&ids)
        .unwrap()
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
    assert!(error.to_string().contains("tree"), "{error}");
}

/// A page that dropped one of its decide controls opens as a question
/// nobody can answer, so it is refused and the missing declaration named.
#[test]
fn a_missing_declaration_is_named_in_the_error() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<button data-decision=\"approve\">yes</button><!-- marker -->")
        .requires_attribute_values("data-decision", ["approve", "refuse"])
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
    assert!(error.to_string().contains("refuse"), "{error}");
}

/// The one failure this check exists to catch that a looser match would
/// let through: a declaration the runtime maps to nothing looks like a
/// control and does nothing.
#[test]
fn a_declaration_is_matched_whole_not_as_a_prefix() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<button data-decision=\"approve-all\">yes</button><!-- marker -->")
        .requires_attribute_values("data-decision", ["approve"])
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
}

/// Inert declarations do not count, for the same reason inert elements do
/// not: a runtime binds what a browser rendered.
#[test]
fn a_declaration_inside_an_inert_template_or_a_comment_does_not_count() {
    let frontend = builtin_frontend();
    for fallback in [
        "<template><button data-decision=\"approve\"></button></template><!-- marker -->",
        "<!-- <button data-decision=\"approve\"></button> --><!-- marker -->",
    ] {
        let error = UiPage::builder(&frontend)
            .entry("page.html.j2")
            .fallback(fallback)
            .requires_attribute_values("data-decision", ["approve"])
            .runtime_marker("<!-- marker -->")
            .runtime(None)
            .render(&EmptyDocument {})
            .unwrap_err();
        assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
    }
}

/// A hook that only survives in a comment is a hook no runtime can find.
#[test]
fn a_required_attribute_must_be_on_an_element_a_browser_renders() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<!-- <div data-snapshot></div> --><!-- marker -->")
        .requires_attributes(["data-snapshot"])
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
    assert!(error.to_string().contains("data-snapshot"), "{error}");

    let page = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<div data-snapshot></div><!-- marker -->")
        .requires_attributes(["data-snapshot"])
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap();
    assert!(page.contains("data-snapshot"));
}

/// A runtime binds every control it finds, so more than one carrier is a
/// page that works — an approve button at the top and another at the
/// bottom of a long page is not a contract violation.
#[test]
fn more_than_one_carrier_for_a_declaration_is_accepted() {
    let frontend = builtin_frontend();
    let page = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback(
            "<button data-decision=\"approve\">yes</button>\
             <button data-decision=\"approve\">yes</button><!-- marker -->",
        )
        .requires_attribute_values("data-decision", ["approve"])
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap();
    assert!(page.contains("data-decision=\"approve\""));
}

/// One list: what the Provider declares is what the page must carry.
#[test]
fn the_declared_decisions_are_the_page_contract() {
    let frontend = builtin_frontend();
    let decisions = crate::UiDecisions::new("data-decision")
        .unwrap()
        .with_decision("approve", &"approve")
        .unwrap()
        .with_decision("refuse", &"refuse")
        .unwrap();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<button data-decision=\"approve\">yes</button><!-- marker -->")
        .requires_attribute_values(decisions.attribute(), decisions.declarations())
        .runtime_marker("<!-- marker -->")
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(error.to_string().contains("refuse"), "{error}");
}

/// A marker written twice would load a runtime twice — refused before
/// `replace` ever gets the chance.
#[test]
fn a_marker_that_appears_twice_is_refused() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<!-- marker --><!-- marker -->")
        .runtime_marker("<!-- marker -->")
        .runtime(Some("<script></script>".to_owned()))
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }));
    assert!(error.to_string().contains("2 times"), "{error}");
}

/// A marker that never appears at all is the same kind of failure.
#[test]
fn a_missing_marker_is_refused() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<main></main>")
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }));
}

/// A comment inside `<template>` is parsed but inert: replacing its source
/// would load the runtime only when unrelated page code cloned it later.
#[test]
fn a_marker_inside_an_inert_template_is_refused() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<template><!-- marker --></template>")
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
}

#[test]
fn inert_marker_text_cannot_steal_the_runtime_splice() {
    let frontend = builtin_frontend();
    for fallback in [
        "<main data-marker=\"<!-- marker -->\"></main><!-- marker -->",
        "<template><!-- marker --></template><!-- marker -->",
    ] {
        let error = UiPage::builder(&frontend)
            .entry("page.html.j2")
            .fallback(fallback)
            .runtime_marker("<!-- marker -->")
            .runtime(Some("<script>run()</script>".to_owned()))
            .render(&EmptyDocument {})
            .unwrap_err();
        assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
        assert!(error.to_string().contains("2 times"), "{error}");
    }
}

#[test]
fn a_runtime_marker_must_be_an_html_comment() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<main>marker</main>")
        .runtime_marker("marker")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
}

/// The `safe` filter is removed from the environment, so a template that
/// reaches for it fails to render rather than silently turning escaping
/// back off. This is the defense that still holds even for a Provider's
/// own fallback, which the source-level guard below does not scan.
#[test]
fn a_template_reaching_for_the_removed_safe_filter_fails_to_render() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("{{ afui.document|safe }}<!-- marker -->")
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageRender { .. }), "{error}");
    assert!(
        error.to_string().to_ascii_lowercase().contains("safe"),
        "{error}"
    );
}

/// `tojson` is marked safe and keeps a string's own quotes, so a value
/// printed through it into an attribute could write attributes of its own.
#[test]
fn a_template_reaching_for_tojson_fails_to_render() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<p data-x=\"{{ afui.document|tojson }}\"></p><!-- marker -->")
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageRender { .. }), "{error}");
    assert!(error.to_string().contains("tojson"), "{error}");

    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<!-- marker -->")
        .extend_environment(|environment| environment.add_filter("tojson", |v: String| v))
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
}

/// A template references AFUI's own routes through AFUI, so moving one is
/// a render that changes rather than six pages that quietly stop working.
#[test]
fn the_reserved_paths_reach_the_template_as_a_global() {
    let frontend = builtin_frontend();
    let page = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback(
            "<link rel=\"icon\" href=\"{{ afui.app_icon_path }}\">\
             <link rel=\"stylesheet\" href=\"{{ afui.base_style_path }}\">\
             <p data-end=\"{{ afui.end_path }}\"></p>\
             <!-- marker -->",
        )
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap();
    assert!(page.contains("href=\"__afui/app-icon.svg\""), "{page}");
    assert!(page.contains("href=\"__afui/base.css\""), "{page}");
    assert!(page.contains("data-end=\"__afui/end\""), "{page}");
}

/// `afui` is reserved: an extension that
/// could shadow it could point the page's icon or end route somewhere else,
/// which is not a decision a replaceable layer gets to make.
#[test]
fn a_page_extension_may_not_shadow_the_reserved_afui_global() {
    let frontend = builtin_frontend();
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<!-- marker -->")
        .extend_environment(|environment| environment.add_global("afui", "mine".to_owned()))
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
    assert!(error.to_string().contains("`afui`"), "{error}");
}

#[test]
fn a_page_extension_can_add_a_filter_but_not_restore_safe() {
    let frontend = builtin_frontend();
    let page = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback(
            "<p>{{ badge }} {{ afui.document.name|initials }} {{ 'x'|normalized }}</p><!-- marker -->",
        )
        .extend_environment(|environment| {
            environment.add_filter("initials", |value: String| {
                value.chars().next().unwrap_or_default().to_string()
            })?;
            environment.add_filter("normalized", |_value: String| {
                UiPageSerializedValue::from_serialize(Value::from_safe_string(
                    "<normalized>".to_owned(),
                ))
            })?;
            environment.add_global("badge", "<review>".to_owned())
        })
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&serde_json::json!({ "name": "Reviewer" }))
        .unwrap();
    assert!(
        page.contains("<p>&lt;review&gt; R &lt;normalized&gt;</p>"),
        "{page}"
    );

    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<!-- marker -->")
        .extend_environment(|environment| environment.add_filter("safe", |v: String| v))
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageIncomplete { .. }), "{error}");
}

/// A non-entry template participates in the same override/fallback
/// resolution, and the entry can include it by the name it was
/// registered under.
#[test]
fn an_included_template_is_registered_under_its_own_name() {
    let frontend = builtin_frontend();
    let page = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("{% include \"layout.html.j2\" %}")
        .template("layout.html.j2", "<main><!-- marker --></main>")
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap();
    assert_eq!(page, "<main></main>");
}

// ── Override behaviour needs a real frontend on disk ──────────────────

fn temp_root(name: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or_default(|duration| duration.as_nanos());
    std::env::temp_dir().join(format!("afui-page-{name}-{stamp}"))
}

/// A trusted override at the global scope, with one file already written
/// into it.
fn overridden_frontend(root: &Path, file: &str, contents: &str) -> UiFrontend {
    let directory = root.join("frontends").join("reviewer").join("console");
    fs::create_dir_all(directory.join(Path::new(file).parent().unwrap_or(Path::new("")))).unwrap();
    fs::write(
        directory.join("frontend.json"),
        r#"{"frontend_id":"custom","ui_api_version":"1.0"}"#,
    )
    .unwrap();
    fs::write(directory.join(file), contents).unwrap();
    UiFrontend::resolve_with_config_root(
        Path::new("/nonexistent"),
        "reviewer",
        "console",
        crate::UiVersion::new(1, 0),
        false,
        root,
    )
    .unwrap()
}

#[test]
fn json_templates_render_complete_literals_with_the_frontend_context() {
    let frontend = builtin_frontend();
    let title = "\"}, \"injected\": true, \"{\n<script>ü";
    let rendered = UiPage::json_builder(&frontend)
        .entry("templates/surface.json.j2")
        .fallback(
            r#"{
            "title": {{ title }},
            "object": {{ afui.document.object }},
            "provider": {{ afui.provider_slug }},
            "kind": {{ afui.ui_kind_slug }},
            "frontend": {{ afui.frontend_id }}
        }"#,
        )
        .document_at_root()
        .render(&serde_json::json!({"title": title, "object": {"items": [false, 42, null]}}))
        .unwrap();
    assert_eq!(
        rendered,
        serde_json::json!({
            "title": title,
            "object": {"items": [false, 42, null]},
            "provider": "reviewer",
            "kind": "console",
            "frontend": null,
        })
    );
}

#[test]
fn json_templates_overlay_each_file_and_report_broken_overrides() {
    let root = temp_root("json-templates");
    let entry = "templates/surface.json.j2";
    let partials = root.join("frontends/reviewer/console/templates");
    fs::create_dir_all(&partials).unwrap();
    fs::write(partials.join("new.json.j2"), "{{ afui.frontend_id }}").unwrap();
    let frontend = overridden_frontend(
        &root,
        entry,
        r#"{"kept": {% include "kept" %}, "added": {% include "templates/new.json.j2" %}}"#,
    );
    let rendered = UiPage::json_builder(&frontend)
        .entry_at("surface", entry)
        .fallback("{}")
        .template_at("kept", "templates/kept.json.j2", "{{ enabled }}")
        .document_at_root()
        .extend_environment(|env| env.add_global("enabled", true))
        .override_templates_under("templates", ".json.j2")
        .unwrap()
        .render(&EmptyDocument {})
        .unwrap();
    assert_eq!(
        rendered,
        serde_json::json!({"kept": true, "added": "custom"})
    );

    for source in [
        "{",
        "{{ missing }}",
        "{{ 'text' | safe }}",
        "{{ 'text' | tojson }}",
        "{% if %}",
    ] {
        let frontend = overridden_frontend(&root, entry, source);
        let error = UiPage::json_builder(&frontend)
            .entry(entry)
            .fallback("null")
            .render(&EmptyDocument {})
            .unwrap_err();
        assert!(
            matches!(&error, Error::PageRender { frontend_id: Some(id), template, .. }
            if id == "custom" && template == entry),
            "{error}"
        );
        assert_eq!(error.hint(), Some(crate::frontend::SAFE_MODE_HINT));
    }
    let error = UiPage::json_builder(&frontend)
        .entry("missing.json.j2")
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::PageRender { .. }));
    fs::remove_dir_all(root).unwrap();
}

/// A frontend may add partials the Provider never heard of and include
/// them; what it may not do is shadow a template that is part of the
/// contract, because that one keeps its own fallback.
#[test]
fn open_ended_partials_are_registered_and_contract_templates_are_left_alone() {
    let root = temp_root("partials");
    let frontend = overridden_frontend(
        &root,
        "templates/extra.html.j2",
        "<p id=\"status\">mine</p>",
    );
    fs::write(
        root.join("frontends/reviewer/console/templates/notes.txt"),
        "not a template",
    )
    .unwrap();
    let page = UiPage::builder(&frontend)
        .entry("templates/page.html.j2")
        .fallback("{% include \"templates/extra.html.j2\" %}<!-- marker -->")
        .template("templates/layout.html.j2", "<main></main>")
        .override_templates_under("templates", ".j2")
        .unwrap()
        .requires_elements(&["status"])
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap();
    assert!(page.contains("mine"), "{page}");
    let _ = fs::remove_dir_all(root);
}

/// A script hiding inside an override's entry template is refused before
/// it ever reaches MiniJinja — the whole reason the source-level check
/// exists rather than trusting the rendered-output guard alone.
#[test]
fn a_script_hidden_inside_an_override_is_refused() {
    let root = temp_root("script");
    let frontend = overridden_frontend(
        &root,
        "page.html.j2",
        "<main><script>alert(1)</script><!-- marker --></main>",
    );
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<main><!-- marker --></main>")
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::FrontendScript { .. }), "{error}");
    let _ = fs::remove_dir_all(root);
}

/// The same refusal applies to a non-entry template an override supplies.
#[test]
fn a_script_hidden_inside_an_included_override_template_is_refused() {
    let root = temp_root("included-script");
    let frontend = overridden_frontend(
        &root,
        "layout.html.j2",
        "<main onclick=\"go()\"><!-- marker --></main>",
    );
    let error = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("{% include \"layout.html.j2\" %}")
        .template("layout.html.j2", "<main><!-- marker --></main>")
        .runtime_marker("<!-- marker -->")
        .runtime(None)
        .render(&EmptyDocument {})
        .unwrap_err();
    assert!(matches!(error, Error::FrontendScript { .. }), "{error}");
    let _ = fs::remove_dir_all(root);
}

/// An override's entry replaces the fallback outright; the rest of the
/// contract still applies to whatever it produced.
#[test]
fn an_override_entry_is_used_in_place_of_the_fallback() {
    let root = temp_root("entry");
    let frontend = overridden_frontend(
        &root,
        "page.html.j2",
        "<main id=\"status\">mine<!-- marker --></main>",
    );
    let page = UiPage::builder(&frontend)
        .entry("page.html.j2")
        .fallback("<main id=\"status\">builtin<!-- marker --></main>")
        .requires_elements(&["status"])
        .runtime_marker("<!-- marker -->")
        .runtime(Some("<script></script>".to_owned()))
        .render(&EmptyDocument {})
        .unwrap();
    assert!(page.contains("mine"));
    assert!(!page.contains("builtin"));
    let _ = fs::remove_dir_all(root);
}
