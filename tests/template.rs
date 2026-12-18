//! Templates: loading, the contract, and rendering data into a request.
#![cfg(all(feature = "web", feature = "template"))]
#![allow(clippy::unwrap_used)]

use std::path::Path;

use std::time::Duration;

use agent_first_ui::runtime_client::UiRuntimeClient;
use agent_first_ui::{Outcome, UiDeliveryMode, UiDeliveryPlan};
use agent_first_ui::{TemplateContract, template::Template};
use serde_json::{Value, json};

const MANIFEST: &str = r#"{"contract":{"name":"note","version":"1.0"},"view":"1.0"}"#;

const REQUEST: &str = r#"{"title": {{ title }}, "messages": [
  {"update_data_model":{"value":{}}},
  {"update_components":{"components":[
    {"id":"root","component":"Text","text": {{ text }} }]}},{"update_view":{"content":["root"]}}
]}"#;

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
}

fn template(
    files: &[(&str, &str)],
) -> (
    tempfile::TempDir,
    Result<Template, agent_first_ui::template::TemplateError>,
) {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), files);
    let loaded = Template::from_dir(dir.path());
    (dir, loaded)
}

fn working() -> (tempfile::TempDir, Template) {
    let (dir, loaded) = template(&[("template.json", MANIFEST), ("request.json.j2", REQUEST)]);
    (dir, loaded.unwrap())
}

#[test]
fn a_directory_without_a_template_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let missing = Template::from_dir(&dir.path().join("absent")).unwrap_err();
    assert_eq!(missing.code, "template_not_found");
    let empty = Template::from_dir(dir.path()).unwrap_err();
    assert_eq!(
        empty.code, "template_invalid",
        "a directory with no template.json"
    );
    assert_eq!(
        Template::preset("nothing").unwrap_err().code,
        "template_not_found"
    );
}

/// The manifest reports invalid or unsupported View versions before rendering.
#[test]
fn invalid_view_versions_are_refused_before_rendering() {
    let current = agent_first_ui::template::supported_view_version();
    assert_eq!(
        current.to_string(),
        "1.0",
        "the catalog file says which version this is"
    );
    let (major, minor) = (current.major, current.minor);
    let higher_minor = format!("{major}.{}", minor + 1);
    let other_major = format!("{}.0", major + 1);
    for declared in [
        higher_minor.as_str(),
        other_major.as_str(),
        "0.9",
        "1",
        "one.0",
    ] {
        let manifest =
            format!(r#"{{"contract":{{"name":"note","version":"1.0"}},"view":"{declared}"}}"#);
        // The request template is not even valid Jinja: it is never reached.
        let (_dir, loaded) = template(&[
            ("template.json", &manifest),
            ("request.json.j2", "{% if %}"),
        ]);
        let error = loaded.unwrap_err();
        let expected = if matches!(declared, "1" | "one.0") {
            "schema_invalid"
        } else {
            "view_version_unsupported"
        };
        assert_eq!(error.code, expected, "{declared}");
        assert_eq!(error.path.as_deref(), Some("/view"));
    }
    // The same version, and any lower minor of the same major, is drawn.
    let manifest =
        format!(r#"{{"contract":{{"name":"note","version":"1.0"}},"view":"{major}.0"}}"#);
    let (_dir, loaded) = template(&[("template.json", &manifest), ("request.json.j2", REQUEST)]);
    assert_eq!(
        loaded.unwrap().view_version().to_string(),
        format!("{major}.0")
    );
}

#[test]
fn the_manifest_names_a_contract_and_a_supported_view_version() {
    let (_dir, loaded) = working();
    assert_eq!(loaded.contract(), &contract("note"));
    for bad in [
        json!("note@1.0"),
        json!({"name":"","version":"1.0"}),
        json!({"name":"two words","version":"1.0"}),
        json!({"name":"bad\u{0085}key","version":"1.0"}),
        json!({"name":"note","version":"1.x"}),
        json!({"name":"note"}),
    ] {
        let manifest = json!({"contract":bad,"view":"1.0"}).to_string();
        let (_dir, loaded) =
            template(&[("template.json", &manifest), ("request.json.j2", REQUEST)]);
        assert!(loaded.is_err(), "{bad}");
    }
    let name = "1.note@review";
    let value = json!({"name":name,"version":"1.0"});
    let decoded: TemplateContract = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(decoded, contract(name));
    assert_eq!(serde_json::to_value(&decoded).unwrap(), value);
    let manifest = json!({"contract":decoded,"view":"1.0"}).to_string();
    let (_dir, loaded) = template(&[("template.json", &manifest), ("request.json.j2", REQUEST)]);
    assert_eq!(loaded.unwrap().contract(), &decoded);

    let (_dir, loaded) = template(&[
        (
            "template.json",
            r#"{"contract":{"name":"note","version":"1.0"},"view":"0.9"}"#,
        ),
        ("request.json.j2", REQUEST),
    ]);
    let error = loaded.unwrap_err();
    assert_eq!(error.code, "view_version_unsupported");
    assert_eq!(error.path.as_deref(), Some("/view"));
    let (_dir, loaded) = template(&[("template.json", MANIFEST)]);
    assert_eq!(
        loaded.unwrap_err().code,
        "template_invalid",
        "request.json.j2 is required"
    );
    let (_dir, loaded) = template(&[("template.json", "{"), ("request.json.j2", REQUEST)]);
    assert_eq!(loaded.unwrap_err().code, "template_invalid");
}

#[test]
fn without_an_input_schema_the_data_only_has_to_be_an_object() {
    let (_dir, loaded) = working();
    let request = loaded
        .render(json!({"title": "T", "text": "hello"}))
        .unwrap();
    assert_eq!(request.title.as_deref(), Some("T"));
    assert_eq!(request.messages.len(), 3);
    assert_eq!(
        request.messages[1]["update_components"]["components"][0]["text"],
        "hello"
    );
    let error = loaded.render(json!(["not", "an", "object"])).unwrap_err();
    assert_eq!(error.code, "data_invalid");
}

#[test]
fn an_input_schema_refuses_data_with_a_pointer_and_never_the_value() {
    let schema = r#"{"type":"object","required":["title","text"],"additionalProperties":false,
        "properties":{"title":{"type":"string","maxLength":5},"text":{"type":"string"}}}"#;
    let (_dir, loaded) = template(&[
        ("template.json", MANIFEST),
        ("request.json.j2", REQUEST),
        ("input.schema.json", schema),
    ]);
    let loaded = loaded.unwrap();
    assert!(loaded.render(json!({"title": "ok", "text": "x"})).is_ok());
    let too_long = loaded
        .render(json!({"title": "PRIVATE_TITLE", "text": "x"}))
        .unwrap_err();
    assert_eq!(too_long.code, "data_invalid");
    assert_eq!(too_long.path.as_deref(), Some("/title"));
    let missing = loaded.render(json!({"title": "ok"})).unwrap_err();
    assert_eq!(missing.path.as_deref(), Some("/text"));
    let extra = loaded
        .render(json!({"title": "ok", "text": "x", "SECRET": 1}))
        .unwrap_err();
    assert_eq!(extra.path.as_deref(), Some("/SECRET"));
    for error in [&too_long, &missing, &extra] {
        let said = format!("{error:?}");
        assert!(!said.contains("PRIVATE_TITLE"), "{said}");
    }
}

#[test]
fn data_cannot_change_the_shape_of_what_is_rendered() {
    let (_dir, loaded) = working();
    for text in [
        "quote \" and backslash \\ and newline \n and braces }} {{ and \"}], \"messages\": [",
        "tab\t, unicode é 😀, control \u{1}",
        "{\"text\": 1}",
    ] {
        let request = loaded.render(json!({"title": "T", "text": text})).unwrap();
        assert_eq!(request.messages.len(), 3, "{text}");
        assert_eq!(
            request.messages[1]["update_components"]["components"][0]["text"],
            Value::String(text.to_owned()),
            "the value is kept exactly"
        );
    }
    let numbers = loaded.render(json!({"title": "T", "text": 7})).unwrap_err();
    assert!(
        numbers.code.starts_with("view_"),
        "a value of the wrong type is the schema's to refuse: {numbers}"
    );
}

#[test]
fn a_template_that_cannot_render_says_so() {
    let broken = |request: &str| {
        let (_dir, loaded) = template(&[("template.json", MANIFEST), ("request.json.j2", request)]);
        loaded
            .unwrap()
            .render(json!({"title": "T", "text": "x"}))
            .unwrap_err()
    };
    assert_eq!(
        broken("{{ undefined_name }}").code,
        "template_render_failed"
    );
    assert_eq!(broken("{% for %}").code, "template_render_failed");
    assert_eq!(
        broken("not json {{ title }}").code,
        "template_render_failed"
    );
    assert_eq!(broken("[1, 2]").code, "template_render_failed");
}

#[test]
fn what_is_rendered_passes_every_check_a_hand_written_request_does() {
    let broken = |request: &str| {
        let (_dir, loaded) = template(&[("template.json", MANIFEST), ("request.json.j2", request)]);
        loaded
            .unwrap()
            .render(json!({"title": "T", "text": "x"}))
            .unwrap_err()
    };
    // A message is its kind and nothing beside it, a version included.
    let beside_kind =
        broken(r#"{"messages":[{"version":"1.0","update_data_model":{"value":{}}}]}"#);
    assert_eq!(beside_kind.code, "view_message_kind_invalid");
    let unknown_component = broken(
        r#"{"messages":[{"update_data_model":{"value":{}}},
        {"update_components":{"components":[{"id":"root","component":"Gauge"}]}},{"update_view":{"content":["root"]}}]}"#,
    );
    assert_eq!(unknown_component.code, "view_component_unknown");
    assert_eq!(
        unknown_component.path.as_deref(),
        Some("/messages/1/update_components/components/0/component")
    );
    // A namespaced name is refused by its own rule, whether or not anything defines it.
    let namespaced = broken(
        r#"{"messages":[{"update_data_model":{"value":{}}},
        {"update_components":{"components":[{"id":"root","component":"acme.Gauge"}]}},{"update_view":{"content":["root"]}}]}"#,
    );
    assert_eq!(namespaced.code, "view_name_namespaced");
    assert_eq!(
        namespaced.path.as_deref(),
        Some("/messages/1/update_components/components/0/component")
    );
    assert_eq!(broken(r#"{"messages":[]}"#).code, "view_messages_empty");
    assert_eq!(
        broken(r#"{"messages":[{"update_data_model":{"value":1}}]}"#).code,
        "view_components_missing"
    );
}

/// Sessions register in one directory for the whole test binary.
fn registry() -> &'static std::path::Path {
    static DIRECTORY: std::sync::OnceLock<(tempfile::TempDir, agent_first_ui::UiLaunchFileHandle)> =
        std::sync::OnceLock::new();
    DIRECTORY
        .get_or_init(|| {
            let directory = tempfile::tempdir().unwrap();
            let launch = agent_first_ui::UiLaunchFile {
                sessions_directory_path: Some(directory.path().to_owned()),
                config_directory_path: Some(directory.path().join("config")),
                ..Default::default()
            }
            .write_temporary()
            .unwrap();
            // Set once, before any session starts, and never changed.
            unsafe { std::env::set_var(agent_first_ui::LAUNCH_FILE_ENV, launch.path()) };
            (directory, launch)
        })
        .0
        .path()
}

fn plan() -> UiDeliveryPlan {
    registry();
    UiDeliveryPlan::resolve(Some(UiDeliveryMode::Hosted)).unwrap()
}

/// What the page reports when a button is pressed.
fn pressed(name: &str, context: Value) -> Value {
    json!({"name":name,"source_component_id":name,
        "timestamp":"2026-01-01T00:00:00Z","context":context})
}

const PICK_REQUEST: &str = r#"{"title":"Pick","messages":[
  {"update_data_model":{"value":{}}},
  {"update_components":{"components":[
    {"id":"root","component":"Text","text": {{ question }} }]}},{"update_view":{"content":["root"]}}
]}"#;

const PICK_SUBMIT: &str = r#"{"type":"object","required":["name","context"],"properties":{
  "name":{"enum":["pick","skip"]},
  "context":{"type":"object","properties":{"choice":{"enum": {{ options }} }}}}}"#;

fn contract(name: &str) -> TemplateContract {
    TemplateContract {
        name: name.to_owned(),
        version: agent_first_ui::UiVersion::new(1, 0),
    }
}

fn pick_template(extra: &[(&str, &str)]) -> (tempfile::TempDir, Template) {
    let mut files = vec![
        (
            "template.json",
            r#"{"contract":{"name":"pick","version":"1.0"},"view":"1.0"}"#,
        ),
        ("request.json.j2", PICK_REQUEST),
        ("submit.schema.json.j2", PICK_SUBMIT),
    ];
    files.extend_from_slice(extra);
    let (dir, loaded) = template(&files);
    (dir, loaded.unwrap())
}

async fn page_of(active: &agent_first_ui::template::ActiveTemplate, id: &str) -> UiRuntimeClient {
    let session_id = active.facts().session_id;
    let entry = agent_first_ui::find_session_in(registry(), &session_id)
        .unwrap()
        .unwrap();
    UiRuntimeClient::connect(
        &entry.endpoint.logical_url_secret().unwrap(),
        id,
        agent_first_ui::UiParticipantRole::Viewer {
            panel: None,
            locale: None,
            implements: Some(agent_first_ui::UiContract::new(
                agent_first_ui::view::catalog_version(),
            )),
        },
    )
    .unwrap()
}

#[tokio::test]
async fn a_contract_the_caller_did_not_expect_stops_before_anything_opens() {
    let (_dir, template) = pick_template(&[]);
    let data = json!({"question": "Which?", "options": ["a", "b"]});
    let mismatch = template
        .start(data.clone(), plan(), Some(&contract("ask")))
        .await
        .err()
        .unwrap();
    assert_eq!(mismatch.code, "template_contract_mismatch");
    // The right contract starts; no contract expected starts too.
    for expected in [Some(&contract("pick")), None] {
        let active = template
            .start(data.clone(), plan(), expected)
            .await
            .unwrap();
        drop(active);
    }
}

#[tokio::test]
async fn an_action_the_schema_refuses_leaves_the_page_open_and_the_first_good_one_ends_it() {
    let (_dir, template) = pick_template(&[]);
    let active = template
        .start(
            json!({"question": "Which?", "options": ["a", "b"]}),
            plan(),
            Some(&contract("pick")),
        )
        .await
        .unwrap();
    let page = page_of(&active, "page-submit").await;
    let waiting = tokio::spawn(active.wait());

    let refused = page
        .request_value(&pressed("pick", json!({"choice": "forged"})))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap_err();
    assert_eq!(refused.code(), "submit_invalid");
    assert!(
        refused.message().contains("/context/choice"),
        "{}",
        refused.message()
    );
    assert!(!refused.message().contains("forged"));
    let unknown_name = page
        .request_value(&pressed("delete", json!({"choice": "a"})))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap_err();
    assert_eq!(unknown_name.code(), "submit_invalid");

    page.request_value(&pressed("pick", json!({"choice": "b"})))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Outcome::Completed(done) = outcome else {
        panic!("expected a completed session");
    };
    assert_eq!(done.contract.name, "pick");
    assert_eq!(done.action["name"], "pick");
    assert_eq!(
        done.result,
        json!({"choice": "b"}),
        "without a result template the result is the context"
    );
}

#[tokio::test]
async fn a_result_template_shapes_what_the_caller_gets() {
    let (_dir, template) = pick_template(&[(
        "result.json.j2",
        r#"{"picked": {{ action.context.choice }}, "asked": {{ data.question }}, "by": {{ action.name }}}"#,
    )]);
    let active = template
        .start(
            json!({"question": "Which?", "options": ["a", "b"]}),
            plan(),
            None,
        )
        .await
        .unwrap();
    let page = page_of(&active, "page-result").await;
    let waiting = tokio::spawn(active.wait());
    page.request_value(&pressed("pick", json!({"choice": "zzz"})))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap_err();
    page.request_value(&pressed("pick", json!({"choice": "a"})))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let Outcome::Completed(done) = waiting.await.unwrap().unwrap() else {
        panic!("expected a completed session");
    };
    assert_eq!(
        done.result,
        json!({"picked": "a", "asked": "Which?", "by": "pick"})
    );
}

#[tokio::test]
async fn the_snapshot_contains_the_view_reconnect_packet() {
    let (_dir, template) = pick_template(&[]);
    let active = template
        .start(
            json!({"question": "<b>Which?</b>", "options": ["a"]}),
            plan(),
            None,
        )
        .await
        .unwrap();
    let url = agent_first_ui::find_session_in(registry(), &active.facts().session_id)
        .unwrap()
        .unwrap()
        .endpoint
        .logical_url_secret()
        .unwrap();
    let snapshot: agent_first_ui::snapshot::UiSnapshot = reqwest::Client::new()
        .post(format!("{url}__afui/snapshot"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(snapshot.view.is_none());
    let declaration = snapshot.declaration.unwrap();
    assert_eq!(declaration.contract, "afui.view");
    let announced = agent_first_ui::find_session_in(registry(), &active.facts().session_id)
        .unwrap()
        .unwrap();
    let requires = declaration.requires;
    assert_eq!(requires, announced.declaration.unwrap().requires);
    assert_eq!(requires.version, agent_first_ui::view::catalog_version());
    assert!(requires.extensions.is_empty());
    let data = snapshot.data.unwrap();
    assert!(data["decision"].is_null());
    let messages = data["views"]["surface"].as_array().unwrap();
    assert!(
        messages.iter().any(|message| {
            message["update_components"]
                .to_string()
                .contains("<b>Which?</b>")
        }),
        "{messages:?}"
    );
    drop(active);
}
