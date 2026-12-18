//! The `ask` and `view` presets: what they render and what they accept back.
#![cfg(feature = "template")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use agent_first_ui::template::Template;
use serde_json::{Value, json};

#[cfg(feature = "cli")]
fn ask() -> Template {
    agent_first_ui::template::COMMAND_TEMPLATES
        .preset("ask")
        .unwrap()
}

#[cfg(feature = "cli")]
fn request() -> Value {
    json!({"questions":[{"id":"q","question":"Choose","options":[{"id":"yes","label":"Yes"}],"multiple":false,"allow_custom":true}]})
}

#[cfg(feature = "cli")]
fn translate(data: &Value) -> Vec<Value> {
    let rendered = ask().render(data.clone()).unwrap();
    assert_eq!(
        agent_first_ui::view::validate_messages_v1(&rendered.messages),
        Ok(())
    );
    rendered.messages
}

#[cfg(feature = "cli")]
fn component<'a>(messages: &'a [Value], id: &str) -> &'a Value {
    messages[0]["update_components"]["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no component {id}"))
}

/// What the page sends when a button is pressed.
#[cfg(feature = "cli")]
fn pressed(name: &str, context: Value) -> Value {
    json!({"name": name, "context": context})
}

#[cfg(feature = "cli")]
fn accepts(data: &Value, action: &Value) -> bool {
    ask().check_submission(data, action).is_ok()
}

#[cfg(feature = "cli")]
fn refusal(data: &Value, action: &Value) -> String {
    let error = ask().check_submission(data, action).unwrap_err();
    assert_eq!(error.code, "submit_invalid");
    error.message
}

#[cfg(feature = "cli")]
#[test]
fn the_question_preset_is_registered() {
    assert_eq!(
        agent_first_ui::template::COMMAND_TEMPLATES
            .presets()
            .collect::<Vec<_>>(),
        ["view", "ask"]
    );
    assert_eq!(
        agent_first_ui::template::COMMAND_TEMPLATES
            .preset("ask")
            .unwrap()
            .contract()
            .name,
        "ask"
    );
}

#[test]
fn only_the_view_preset_is_registered() {
    assert_eq!(Template::presets(), ["view"]);
    assert_eq!(
        Template::preset("ask").unwrap_err().code,
        "template_not_found"
    );
}

#[cfg(feature = "cli")]
#[test]
fn required_fields_are_enough_to_render_the_request_and_submit_schema() {
    let minimal = json!({"questions": [{"id": "q", "question": "Continue?"}]});
    let mut empty_table = minimal.clone();
    empty_table["context"] = json!([{"type": "table", "columns": ["Heading"], "rows": []}]);
    let submit = pressed(
        "submit",
        json!({"answers": [{"choice": null, "text": "Yes"}]}),
    );

    for data in [minimal, empty_table] {
        let messages = translate(&data);
        assert_eq!(component(&messages, "question_0")["text"], "Continue?");
        if data.get("context").is_some() {
            assert_eq!(component(&messages, "context_0")["text"], "Heading");
        }
        ask().check_submission(&data, &submit).unwrap();
    }
}

#[cfg(feature = "cli")]
#[test]
fn the_snapshot_covers_blocks_and_question_shapes() {
    let directory = tempfile::tempdir().unwrap();
    let image = directory.path().join("local.png");
    std::fs::write(&image, b"\x89PNG\r\n\x1a\n").unwrap();
    let input = json!({"context":[{"type":"paragraph","text":"paragraph"},{"type":"list","items":["item","two"]},{"type":"code","text":"let x = 1;"},{"type":"image","path":image,"title":"picture"},{"type":"table","columns":["Head"],"rows":[["Cell"]]},{"type":"diff","text":"+after"}],"questions":[{"id":"single","question":"Single?","options":[{"id":"one","label":"One","recommended":true}]},{"id":"multi","question":"Multiple?","options":[{"id":"a","label":"A"}],"multiple":true,"allow_custom":false},{"id":"free","question":"Free?","options":[]}]});
    let rendered = ask().render(input).unwrap();
    assert_eq!(rendered.assets["image_3"], image);
    assert_eq!(rendered.title.as_deref(), Some("Single?"));
    let messages = rendered.messages;
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[2], json!({"update_view":{"content":["form"]}}));
    assert_eq!(component(&messages, "context_0")["text"], "paragraph");
    assert_eq!(component(&messages, "context_1")["text"], "• item\n• two");
    assert_eq!(component(&messages, "context_2")["text"], "let x = 1;");
    assert_eq!(component(&messages, "context_3")["url"], "asset:image_3");
    assert_eq!(component(&messages, "context_3")["description"], "picture");
    assert_eq!(component(&messages, "context_4")["text"], "Head\nCell");
    assert_eq!(component(&messages, "context_5")["text"], "+after");
    assert_eq!(component(&messages, "choices_0")["multiple"], false);
    assert_eq!(component(&messages, "choices_1")["multiple"], true);
    assert_eq!(
        component(&messages, "choices_0")["options"][0],
        json!({"label":"One","value":"one","description":"Recommended"})
    );
    let ids: Vec<&str> = messages[0]["update_components"]["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert!(!ids.contains(&"choices_2"), "no options, no picker");
    assert!(!ids.contains(&"written_1"), "no custom answer, no field");
    assert_eq!(component(&messages, "written_2")["component"], "TextInput");
    // A question with options offers its written answer as the choice's custom entry, mounted only there.
    assert_eq!(component(&messages, "choices_0")["custom"], "written_0");
    assert_eq!(component(&messages, "written_0")["component"], "TextInput");
    assert!(component(&messages, "choices_1").get("custom").is_none());
    assert_eq!(
        component(&messages, "form")["children"],
        json!([
            "context_0",
            "context_1",
            "context_2",
            "context_3",
            "context_4",
            "context_5",
            "question_0",
            "choices_0",
            "question_1",
            "choices_1",
            "question_2",
            "written_2"
        ])
    );
    assert_eq!(component(&messages, "question_0")["heading"], 1);
    assert_eq!(component(&messages, "question_1")["heading"], 2);
    assert_eq!(component(&messages, "question_2")["heading"], 2);
    assert_eq!(component(&messages, "form")["component"], "Form");
    assert_eq!(component(&messages, "form")["primary_action"], "submit");
    assert_eq!(component(&messages, "form")["actions"], json!(["cancel"]));
    assert_eq!(component(&messages, "cancel")["label"], "Cancel");
    assert_eq!(component(&messages, "submit")["label"], "Submit answer");
    assert_eq!(component(&messages, "submit")["variant"], "primary");
    assert_eq!(
        messages[1]["update_data_model"]["value"]["answers"],
        json!([{"choice":null,"text":""},{"choice":[],"text":""},{"choice":null,"text":""}])
    );
    assert_eq!(
        component(&messages, "submit")["action"]["event"]["context"]["answers"]["@path"],
        "/answers"
    );
}

#[cfg(feature = "cli")]
#[test]
fn an_option_is_resolved_by_id_with_its_label_and_description() {
    let mut data = request();
    data["questions"][0]["options"] = json!([
        {"id":"yes","label":"Yes"},
        {"id":"no","label":"No","description":"not now","recommended":true}
    ]);
    let m = translate(&data);
    assert_eq!(
        component(&m, "choices_0")["options"],
        json!([
            {"label":"Yes","value":"yes"},
            {"label":"No","value":"no","description":"not now (Recommended)"}
        ])
    );
    assert_eq!(
        component(&m, "choices_0")["value"]["@path"],
        "/answers/0/choice"
    );
    assert_eq!(
        component(&m, "written_0")["value"]["@path"],
        "/answers/0/text"
    );
    assert_eq!(
        m[1]["update_data_model"]["value"],
        json!({"answers":[{"choice":null,"text":""}]})
    );
}

#[cfg(feature = "cli")]
#[test]
fn text_in_the_data_cannot_break_out_of_the_messages() {
    let mut data = request();
    data["questions"][0]["question"] = json!("Is \"this\" }}{{ ok?\n\\ and <b>");
    let m = translate(&data);
    assert_eq!(
        component(&m, "question_0")["text"],
        "Is \"this\" }}{{ ok?\n\\ and <b>"
    );
}

#[cfg(feature = "cli")]
#[test]
fn custom_text_and_the_choice_mode_follow_the_request() {
    let mut data = request();
    data["questions"][0]["allow_custom"] = json!(false);
    let m = translate(&data);
    assert!(
        !m[0]["update_components"]["components"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "written_0")
    );
    assert!(component(&m, "choices_0").get("custom").is_none());
    let mut data = request();
    data["questions"][0]["multiple"] = json!(true);
    let m = translate(&data);
    assert_eq!(component(&m, "choices_0")["multiple"], true);
    assert_eq!(component(&m, "written_0")["component"], "TextInput");
    assert_eq!(component(&m, "choices_0")["custom"], "written_0");
}

#[cfg(feature = "cli")]
#[test]
fn a_request_that_is_not_a_question_is_refused_with_a_pointer_and_never_the_value() {
    let cases: Vec<(Value, &str)> = vec![
        (json!({"questions":[]}), "/questions"),
        (json!({}), "/questions"),
        (
            json!({"questions":[{"id":"q","question":" \n"}]}),
            "/questions/0/question",
        ),
        (
            json!({"questions":[{"id":"has space","question":"Q"}]}),
            "/questions/0/id",
        ),
        (
            json!({"questions":[{"id":"q","question":"Q","options":[{"id":"x","label":"X","command":"PRIVATE_CANARY"}]}]}),
            "/questions/0/options/0/command",
        ),
        (
            json!({"questions":[{"id":"q","question":"Q","options":[{"id":"a","label":"A","recommended":true},{"id":"b","label":"B","recommended":true}]}]}),
            "/questions/0/options",
        ),
        (
            json!({"questions":[{"id":"q","question":"Q","options":[],"allow_custom":false}]}),
            "/questions/0",
        ),
        (
            json!({"questions":[{"id":"q","question":"Q"}],"context":[{"type":"html","text":"<b>"}]}),
            "/context/0",
        ),
        (
            json!({"questions":[{"id":"q","question":"Q"}],"context":[{"type":"paragraph","text":"x".repeat(8193)}]}),
            "/context/0",
        ),
        (
            json!({"questions":[{"id":"q","question":"x".repeat(8193)}]}),
            "/questions/0/question",
        ),
    ];
    for (data, path) in cases {
        let error = ask().render(data).unwrap_err();
        assert_eq!(error.code, "data_invalid", "{path}");
        assert_eq!(error.path.as_deref(), Some(path));
        assert!(!format!("{error:?}").contains("PRIVATE_CANARY"));
    }
    // What the schema cannot say is not said: a table row that does not fit its columns, and a
    // repeated id, are left to whoever writes the request.
    assert!(
        ask()
            .render(json!({"questions":[{"id":"q","question":"Q"},{"id":"q","question":"R"}]}))
            .is_ok()
    );
}

#[cfg(feature = "cli")]
#[test]
fn a_single_choice_takes_one_option_or_written_words_never_both() {
    let data = request();
    assert!(accepts(
        &data,
        &pressed("submit", json!({"answers":[{"choice":"yes","text":""}]}))
    ));
    assert!(accepts(
        &data,
        &pressed(
            "submit",
            json!({"answers":[{"choice":null,"text":"  另一种办法\n "}]})
        )
    ));
    let both = refusal(
        &data,
        &pressed(
            "submit",
            json!({"answers":[{"choice":"yes","text":"own words"}]}),
        ),
    );
    assert!(both.contains("/context/answers/0"), "{both}");
    assert!(!both.contains("own words"));
    let unknown = refusal(
        &data,
        &pressed("submit", json!({"answers":[{"choice":"forged","text":""}]})),
    );
    assert!(unknown.contains("/context/answers/0/choice"), "{unknown}");
    assert!(!unknown.contains("forged"));
    let twice = refusal(
        &data,
        &pressed(
            "submit",
            json!({"answers":[{"choice":["yes","yes"],"text":""}]}),
        ),
    );
    assert!(twice.contains("/context/answers/0/choice"), "{twice}");
}

#[cfg(feature = "cli")]
#[test]
fn an_answer_is_required_and_blank_words_are_no_answer() {
    let data = request();
    for text in ["", " \n", "\t"] {
        let message = refusal(
            &data,
            &pressed("submit", json!({"answers":[{"choice":null,"text":text}]})),
        );
        assert!(message.contains("/context/answers/0"), "{message}");
    }
    let missing = refusal(&data, &pressed("submit", json!({"answers":[]})));
    assert!(missing.contains("/context/answers"), "{missing}");
    let short = refusal(&data, &pressed("submit", json!({})));
    assert!(short.contains("/context"), "{short}");
}

#[cfg(feature = "cli")]
#[test]
fn written_words_are_bounded_in_characters_not_bytes() {
    let data = request();
    // 6000 characters of three bytes each is far past 16 KiB of bytes and well within the limit.
    let long_but_allowed = "字".repeat(6000);
    assert!(accepts(
        &data,
        &pressed(
            "submit",
            json!({"answers":[{"choice":null,"text":long_but_allowed}]})
        )
    ));
    let too_long = refusal(
        &data,
        &pressed(
            "submit",
            json!({"answers":[{"choice":null,"text":"x".repeat(16385)}]}),
        ),
    );
    assert!(too_long.contains("/context/answers/0/text"), "{too_long}");
}

#[cfg(feature = "cli")]
#[test]
fn custom_answers_can_be_switched_off_and_several_choices_need_multiple() {
    let mut data = request();
    data["questions"][0]["allow_custom"] = json!(false);
    let refused = refusal(
        &data,
        &pressed(
            "submit",
            json!({"answers":[{"choice":"yes","text":"own words"}]}),
        ),
    );
    assert!(refused.contains("/context/answers/0/text"), "{refused}");
    assert!(accepts(
        &data,
        &pressed("submit", json!({"answers":[{"choice":"yes","text":""}]}))
    ));
    let mut data = request();
    data["questions"][0]["options"] = json!([{"id":"a","label":"A"},{"id":"b","label":"B"}]);
    let refused = refusal(
        &data,
        &pressed(
            "submit",
            json!({"answers":[{"choice":["a","b"],"text":""}]}),
        ),
    );
    assert!(refused.contains("/context/answers/0/choice"), "{refused}");
    data["questions"][0]["multiple"] = json!(true);
    assert!(accepts(
        &data,
        &pressed(
            "submit",
            json!({"answers":[{"choice":["a","b"],"text":""}]})
        )
    ));
    assert!(
        accepts(
            &data,
            &pressed(
                "submit",
                json!({"answers":[{"choice":["a"],"text":"and more"}]})
            )
        ),
        "several-choice questions may add words"
    );
}

#[cfg(feature = "cli")]
#[test]
fn each_question_is_judged_on_its_own_and_the_error_says_which() {
    let data = json!({"questions":[
        {"id":"scope","question":"Which?","multiple":true,"options":[{"id":"readme","label":"README"},{"id":"subject","label":"Subject"}]},
        {"id":"when","question":"When?","allow_custom":false,"options":[{"id":"now","label":"Now"},{"id":"later","label":"Later"}]}
    ]});
    assert!(accepts(
        &data,
        &pressed(
            "submit",
            json!({"answers":[
        {"choice":["subject","readme"],"text":"还有 skill"},{"choice":"now","text":""}]})
        )
    ));
    let second = refusal(
        &data,
        &pressed(
            "submit",
            json!({"answers":[
        {"choice":["readme"],"text":""},{"choice":null,"text":""}]}),
        ),
    );
    assert!(second.contains("/context/answers/1"), "{second}");
    let one_of_two = refusal(
        &data,
        &pressed(
            "submit",
            json!({"answers":[{"choice":["readme"],"text":""}]}),
        ),
    );
    assert!(one_of_two.contains("/context/answers"), "{one_of_two}");
}

#[cfg(feature = "cli")]
#[test]
fn cancelling_needs_no_answers_and_other_names_are_refused() {
    let data = request();
    assert!(accepts(&data, &pressed("cancel", json!({}))));
    assert!(accepts(&data, &json!({"name": "cancel"})));
    let stranger = refusal(&data, &pressed("delete", json!({})));
    assert!(stranger.contains("/name"), "{stranger}");
}

#[cfg(feature = "cli")]
#[test]
fn the_result_names_each_choice_with_its_label_and_keeps_written_words_exactly() {
    let data = json!({"questions":[
        {"id":"scope","question":"Which?","multiple":true,"options":[{"id":"readme","label":"README"},{"id":"subject","label":"Subject"}]},
        {"id":"free","question":"Why?"}
    ]});
    let words = "  我想试试另一种办法\n ";
    let action = json!({"name":"submit","context":{"answers":[
        {"choice":["subject","readme"],"text":""},{"choice":null,"text":words}]}});
    let result = ask().render_result(&data, &action).unwrap();
    assert_eq!(
        result,
        json!({"cancelled":false,"answers":[
            {"question_id":"scope","selected":[
                {"option_id":"subject","label":"Subject"},{"option_id":"readme","label":"README"}],"text":null},
            {"question_id":"free","selected":[],"text":words}
        ]})
    );
    let cancelled = ask()
        .render_result(&data, &json!({"name":"cancel","context":{}}))
        .unwrap();
    assert_eq!(cancelled, json!({"cancelled":true,"answers":[]}));
}

#[cfg(feature = "cli")]
#[test]
fn the_snapshot_shows_each_question_and_what_was_chosen() {
    let data = json!({"questions":[{"id":"q","question":"<b>Next?</b>","options":[{"id":"a","label":"A"},{"id":"b","label":"B"}]}]});
    let before = ask().render_snapshot(&data, None).unwrap().unwrap();
    assert!(before.contains("&lt;b&gt;Next?&lt;&#x2f;b&gt;"), "{before}");
    assert!(before.contains("Not answered"));
    let action = json!({"name":"submit","context":{"answers":[{"choice":"b","text":""}]}});
    let after = ask()
        .render_snapshot(&data, Some(&action))
        .unwrap()
        .unwrap();
    assert!(after.contains("[x] B"), "{after}");
    assert!(after.contains("[ ] A"));
    let with_words =
        json!({"name":"submit","context":{"answers":[{"choice":null,"text":"my <own> words"}]}});
    let after = ask()
        .render_snapshot(&data, Some(&with_words))
        .unwrap()
        .unwrap();
    assert!(after.contains("Answer: my &lt;own&gt; words"), "{after}");
}

#[test]
fn the_view_preset_hands_a_request_through_unchanged() {
    let messages = json!([
        {"update_data_model":{"value":{}}},
        {"update_components":{"components":[{"id":"root","component":"Text","text":"Hello \"world\""}]}}
    ]);
    let rendered = Template::preset("view")
        .unwrap()
        .render(json!({"messages": messages, "title": "Mine"}))
        .unwrap();
    assert_eq!(Value::Array(rendered.messages), messages);
    assert_eq!(rendered.title.as_deref(), Some("Mine"));
    let bare = Template::preset("view")
        .unwrap()
        .render(json!({"messages": messages}))
        .unwrap();
    assert_eq!(bare.title, None);
    let wrong = Template::preset("view")
        .unwrap()
        .render(json!({"messages": []}))
        .unwrap_err();
    assert_eq!(wrong.code, "data_invalid");
    let unknown = Template::preset("view")
        .unwrap()
        .render(json!({"messages": messages, "other": 1}))
        .unwrap_err();
    assert_eq!(unknown.path.as_deref(), Some("/other"));
}

#[cfg(feature = "web")]
#[tokio::test]
async fn hosted_show_refuses_an_unrecorded_result_then_completes_once() {
    use agent_first_ui::{
        Outcome, UiFailure, UiHost, UiSessionControl, runtime_client::UiRuntimeClient,
        session_control_url, template::ShowSnapshot, view::ViewHostContext,
    };
    use std::time::Duration;

    let host = UiHost::bind_local().await.unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let registry = workspace.path().join("registry");
    let result_path = workspace.path().join("result");
    // A directory at the result path forces the first persistence attempt to fail.
    std::fs::create_dir(&result_path).unwrap();
    let template = workspace.path().join("record");
    std::fs::create_dir(&template).unwrap();
    for (name, body) in [
        (
            "template.json",
            r#"{"contract":{"name":"record","version":"1.0"},"view":"1.0"}"#,
        ),
        (
            "request.json.j2",
            r#"{"messages":[{"update_components":{"components":[{"id":"submit","component":"Button","label":"Submit","action":{"event":{"name":"submit","context":{}}}}]}},{"update_view":{"content":["submit"]}}]}"#,
        ),
        ("snapshot.html.j2", "<p>Record a result</p>"),
    ] {
        std::fs::write(template.join(name), body).unwrap();
    }
    let active = ShowSnapshot {
        rendered: Template::from_dir(&template)
            .unwrap()
            .prepare(json!({}), None)
            .unwrap(),
        edits: Default::default(),
    }
    .start_hosted(
        ViewHostContext {
            host: &host,
            context: "inspection",
            registry_directory: &registry,
            restored_from: None,
            workspace_root: workspace.path(),
            config_directory: None,
        },
        None,
        true,
        None,
    )
    .await
    .unwrap();
    let entry = agent_first_ui::find_session_in(&registry, &active.facts().session_id)
        .unwrap()
        .unwrap();
    assert_eq!(entry.context.as_deref(), Some("inspection"));
    let viewer = UiRuntimeClient::connect(
        &entry.endpoint.logical_url_secret().unwrap(),
        "viewer",
        agent_first_ui::UiParticipantRole::Viewer {
            panel: None,
            locale: None,
            implements: Some(agent_first_ui::UiContract::new(
                agent_first_ui::view::catalog_version(),
            )),
        },
    )
    .unwrap();
    let recorded_path = result_path.clone();
    let outcome = tokio::spawn(async move {
        active
            .wait_with(|result| {
                std::future::ready(
                    std::fs::write(&recorded_path, result.result.to_string()).map_err(|_| {
                        UiFailure::new("result_not_recorded", "Could not save the result")
                            .with_retryable(true)
                    }),
                )
            })
            .await
    });
    let action = json!({
        "name":"submit","source_component_id":"submit",
        "timestamp":"2026-01-01T00:00:00Z","context":{}
    });
    let submit = async || {
        let call = viewer.request_value(&action).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), call.json::<Value>())
            .await
            .unwrap()
    };
    let refused = submit().await.unwrap_err();
    assert_eq!(refused.code(), "result_not_recorded");
    assert!(refused.is_retryable());
    assert!(!outcome.is_finished());
    let snapshot = session_control_url(
        &entry.endpoint.logical_url_secret().unwrap(),
        UiSessionControl::Snapshot,
    )
    .unwrap();
    let http = reqwest::Client::new();
    let snapshot: agent_first_ui::snapshot::UiSnapshot = http
        .post(snapshot)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        snapshot.declaration.unwrap().requires.version,
        agent_first_ui::view::catalog_version()
    );
    let document = snapshot.view.unwrap();
    assert_eq!(document.media_type, "text/html");
    assert!(document.content.starts_with("<!DOCTYPE html>"));
    assert!(!document.content.contains("<script"));

    std::fs::remove_dir(&result_path).unwrap();
    submit().await.unwrap();
    assert!(
        result_path.is_file(),
        "the confirmation follows persistence"
    );
    let outcome = tokio::time::timeout(Duration::from_secs(5), outcome)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Outcome::Completed(done) = outcome else {
        panic!("expected a completed show");
    };
    assert_eq!(
        done.result,
        serde_json::from_slice::<Value>(&std::fs::read(result_path).unwrap()).unwrap()
    );
    let end = session_control_url(
        &entry.endpoint.logical_url_secret().unwrap(),
        UiSessionControl::End,
    )
    .unwrap();
    assert_eq!(
        http.post(end).send().await.unwrap().status(),
        reqwest::StatusCode::NOT_FOUND
    );
}
