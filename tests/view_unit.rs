#![allow(clippy::unwrap_used)]

#[cfg(all(feature = "web", feature = "template", feature = "cli"))]
#[test]
fn renderer_bundle_is_small_and_excludes_official_runtime() {
    let bundle = include_str!("../src/view/renderer-bundle.js");
    // Count the script delivered to the browser, including the built-in icons.
    assert!(
        bundle.len() <= 176 * 1024,
        "renderer is {} bytes",
        bundle.len()
    );
    assert!(!bundle.contains("zod"));
    assert!(!bundle.contains("lit-html"));
}

#[test]
fn bundled_schema_accepts_component_gallery() {
    let value: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/view/component-gallery.json")).unwrap();
    assert_eq!(
        agent_first_ui::view::validate_messages_v1(value["messages"].as_array().unwrap()),
        Ok(())
    );
}

#[test]
fn schema_reports_precise_paths_without_values() {
    use serde_json::json;
    let cases = [
        (
            json!({"update_components":{"components":[{"id":"root","component":"PrivateComponent","secret":"SENSITIVE_VALUE"}]}}),
            "/0/update_components/components/0/component",
            "view_component_unknown",
        ),
        (
            json!({"update_components":{"components":[{"id":"root","component":"Text"}]}}),
            "/0/update_components/components/0/text",
            "view_property_missing",
        ),
        (
            json!({"update_components":{"components":[{"id":"root","component":"Text","text":"SENSITIVE_VALUE","extra":"SENSITIVE_VALUE"}]}}),
            "/0/update_components/components/0/extra",
            "view_property_unknown",
        ),
        (
            json!({"version":"SENSITIVE_VALUE"}),
            "/0",
            "view_message_invalid",
        ),
    ];
    for (message, expected, code) in cases {
        let (messages, expected) = if message.get("update_components").is_some() {
            (
                vec![json!({"update_data_model":{"value":{}}}), message],
                expected.replacen("/0/", "/1/", 1),
            )
        } else {
            (vec![message], expected.to_owned())
        };
        let fault = agent_first_ui::view::validate_messages_v1(&messages).unwrap_err();
        assert_eq!(fault.path, expected);
        assert_eq!(fault.code, code);
        assert!(!fault.message.contains("SENSITIVE_VALUE"));
        assert!(!fault.path.contains("SENSITIVE_VALUE"));
    }
}

#[test]
fn schema_constraint_reason_identifies_rule_without_echoing_value() {
    let message = serde_json::json!({"update_components":{"components":[{"id":"root","component":"Text","text":"PRIVATE_VALUE","variant":"PRIVATE_CANARY"}]}});
    let create = serde_json::json!({"update_data_model":{"value":{}}});
    let fault = agent_first_ui::view::validate_messages_v1(&[create, message]).unwrap_err();
    assert_eq!(fault.path, "/1/update_components/components/0/variant");
    assert_eq!(fault.code, "view_value_invalid");
    assert!(fault.message.contains("enum"), "{}", fault.message);
    assert!(!fault.message.contains("PRIVATE_VALUE"));
    assert!(!fault.message.contains("PRIVATE_CANARY"));
}

#[test]
fn a_view_is_emptied_and_built_again_by_replacements() {
    let text = |text: &str| {
        serde_json::json!({"update_components":{"components":[
        {"id":"root","component":"Text","text":text}]}})
    };
    let request: agent_first_ui::view::ShowRequest =
        serde_json::from_value(serde_json::json!({"messages":[
            {"replace":{"messages":[text("one")]}},
            {"replace":{"messages":[]}},
            {"replace":{"messages":[text("two")]}}
        ]}))
        .unwrap();
    assert_eq!(request.validate(100), Ok(()));
    assert_eq!(
        agent_first_ui::view::validate_messages_v1(&request.messages),
        Ok(())
    );
}

#[test]
fn structured_components_validate_against_afui_catalog() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::json;
    let message = json!({"update_components":{"components":[
        {"id":"root","component":"Disclosure","title":"Details","children":["layout"]},
        {"id":"layout","component":"Section","title":"Content","children":["table","code"]},
        {"id":"table","component":"Table","rows":{"@path":"/rows"},"columns":[{"key":"id","label":"Identifier"}]},
        {"id":"code","component":"CodeBlock","code":"foo\n\tbar"}
    ]}});
    let create = json!({"update_data_model":{"value":{}}});
    validate_messages_v1(&[create.clone(), message.clone()]).unwrap();
    for (index, field) in [(0, "children"), (2, "columns"), (3, "code")] {
        let mut invalid = message.clone();
        invalid["update_components"]["components"][index]
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(validate_messages_v1(&[create.clone(), invalid]).is_err());
        let mut invalid = message.clone();
        invalid["update_components"]["components"][index]["unexpected"] = json!(true);
        assert!(validate_messages_v1(&[create.clone(), invalid]).is_err());
    }
}

#[test]
fn progress_takes_bound_or_literal_numbers_and_stays_read_only() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::json;
    let create = json!({"update_data_model":{"value":{}}});
    let progress = |component: serde_json::Value| {
        let mut component = component;
        component["id"] = json!("root");
        component["component"] = json!("Progress");
        json!({"update_components":{"components":[component]}})
    };
    for valid in [
        json!({}),
        json!({"value":0.25}),
        json!({"value":{"@path":"/done_percent"},"max":100,"label":"Sampling"}),
        json!({"value":{"@path":"/step"},"max":{"@path":"/steps"},"label":{"@path":"/stage"}}),
    ] {
        validate_messages_v1(&[create.clone(), progress(valid)]).unwrap();
    }
    for invalid in [
        json!({"value":"63%"}),
        json!({"max":"100"}),
        json!({"action":{"event":{"name":"drag"}}}),
    ] {
        assert!(validate_messages_v1(&[create.clone(), progress(invalid)]).is_err());
    }
}

#[test]
fn table_selection_must_be_a_data_binding() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::json;
    let create = json!({"update_data_model":{"value":{}}});
    let table = |selection: Option<serde_json::Value>| {
        let mut component = json!({"id":"root","component":"Table","rows":{"@path":"/rows"},
            "row_key":"pid","columns":[{"key":"pid","label":"PID"}]});
        if let Some(selection) = selection {
            component["selection"] = selection;
        }
        json!({"update_components":{"components":[component]}})
    };
    validate_messages_v1(&[create.clone(), table(None)]).unwrap();
    validate_messages_v1(&[create.clone(), table(Some(json!({"@path":"/selected"})))]).unwrap();
    for invalid in [json!("/selected"), json!(7), json!({"path":"/selected"})] {
        assert!(validate_messages_v1(&[create.clone(), table(Some(invalid))]).is_err());
    }
}

#[test]
fn a_message_names_no_catalog_and_a_component_cannot_pick_one() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::json;

    let message =
        |component: serde_json::Value| json!({"update_components":{"components":[component]}});
    validate_messages_v1(&[message(
        json!({"id":"root","component":"Text","text":"Example"}),
    )])
    .unwrap();
    // The session has the one catalog, so a component that names another is a property the catalog does not have.
    let fault = validate_messages_v1(&[message(
        json!({"id":"root","component":"Text","text":"Example","@catalogId":"private-catalog-canary"}),
    )])
    .unwrap_err();
    assert_eq!(fault.path, "/0/update_components/components/0/@catalogId");
    assert_eq!(fault.code, "view_property_unknown");
    assert!(!fault.message.contains("private-catalog-canary"));
    // The same goes for a function call.
    let fault = validate_messages_v1(&[message(json!({
        "id":"root","component":"Text",
        "text":{"@call":"required","catalogId":"private-catalog-canary","args":{"value":1}}
    }))])
    .unwrap_err();
    assert_eq!(
        fault.path,
        "/0/update_components/components/0/text/catalogId"
    );
    assert_eq!(fault.code, "view_property_unknown");
    assert!(!fault.message.contains("private-catalog-canary"));
}

#[test]
fn afui_catalog_declares_conditional_visibility_and_field_descriptions() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::json;

    let validate = |component| {
        validate_messages_v1(&[json!({"update_components":{
            "components":[component]
        }})])
    };
    let mut text = json!({"id":"root","component":"Text","text":"Example","visible":true});
    validate(text.clone()).unwrap();
    text.as_object_mut().unwrap().remove("visible");
    text["text"] = json!({"@call":"if","args":{
        "condition":{"@call":"eq","args":{"left":3,"right":3}},
        "then":"equal","else":"different"
    }});
    text["visible"] = json!({"@call":"contains","args":{"items":["other"],"item":"other"}});
    validate(text.clone()).unwrap();
    text.as_object_mut().unwrap().remove("visible");
    text["text"] = json!({"@call":"eq","args":{"left":3,"right":3}});

    for mut field in [
        json!({"component":"TextInput","label":"Text","value":""}),
        json!({"component":"BooleanInput","label":"Check","value":false}),
        json!({"component":"ChoiceInput","value":{"@path":"/choice"},"options":[{"value":"other","label":"Other"}]}),
        json!({"component":"NumberInput","max":10,"value":0}),
        json!({"component":"DateTimeInput","kind":"date","value":"2026-11-24"}),
    ] {
        field["id"] = json!("root");
        field["description"] = json!({"@path":"/help"});
        validate(field.clone()).unwrap();
    }
}

#[test]
fn choice_options_accept_named_and_bound_icons_only() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::json;

    let with_icon = |icon| {
        validate_messages_v1(&[json!({"update_components":{
            "components":[{
                "id":"choice", "component":"ChoiceInput", "value":"one",
                "options":[
                    {"value":"one","label":"One","description":"The first option","icon":icon},
                    {"value":"two","label":"Two"}
                ]
            }]
        }})])
    };
    for icon in [
        json!("ordered_list"),
        json!("branch"),
        json!({"@path":"/icon"}),
    ] {
        with_icon(icon).unwrap();
    }
    assert!(with_icon(json!({"svgPath":"M0 0H24V24Z"})).is_err());
}

#[test]
fn afui_catalog_is_one_self_contained_versioned_file() {
    let catalog = agent_first_ui::view::afui_catalog_v1().unwrap();
    // The file names no catalog to select: a session has the one.
    assert!(catalog.get("catalogId").is_none());
    assert_eq!(catalog["version"], "1.0");
    // Every reference inside the file resolves inside the file, so nothing is merged in at load.
    fn check(catalog: &serde_json::Value, value: &serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                if let Some(reference) = map.get("$ref").and_then(|r| r.as_str())
                    && let Some(pointer) = reference.strip_prefix('#')
                {
                    assert!(catalog.pointer(pointer).is_some(), "{reference}");
                }
                map.values().for_each(|child| check(catalog, child));
            }
            serde_json::Value::Array(items) => items.iter().for_each(|child| check(catalog, child)),
            _ => {}
        }
    }
    check(&catalog, &catalog);
    for (entries, union) in [("components", "anyComponent"), ("functions", "anyFunction")] {
        let declared = catalog[entries].as_object().unwrap();
        let branches = catalog["$defs"][union]["oneOf"].as_array().unwrap();
        assert_eq!(declared.len(), branches.len(), "{union}");
        for name in declared.keys() {
            let reference = format!("#/{entries}/{name}");
            assert!(
                branches.iter().any(|branch| branch["$ref"] == reference),
                "{union}: {reference}"
            );
        }
    }
    assert!(catalog["$defs"].get("Weight").is_none());
}

#[test]
fn level_bearing_components_validate_levels_and_require_text() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::json;

    for kind in ["Badge", "Callout"] {
        let validate = |properties: serde_json::Value| {
            let mut component = properties;
            component["id"] = json!("root");
            component["component"] = json!(kind);
            validate_messages_v1(&[json!({"update_components": {"components": [component]}})])
        };
        for level in ["neutral", "info", "success", "warning", "danger"] {
            validate(json!({"text": "Ready", "level": level})).unwrap();
        }
        validate(json!({"text": {"@path":"/label"}, "level": {"@path":"/level"}})).unwrap();
        for (properties, code, path) in [
            (
                json!({"text":"Ready", "level":"other"}),
                "view_value_invalid",
                "/0/update_components/components/0/level",
            ),
            (
                json!({}),
                "view_property_missing",
                "/0/update_components/components/0/text",
            ),
        ] {
            let fault = validate(properties).unwrap_err();
            assert_eq!((fault.code, fault.path.as_str()), (code, path));
        }
    }
}

#[test]
fn icon_only_button_requires_an_icon_and_a_literal_boolean() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::{Value, json};

    let validate = |icon_only: Option<Value>, icon: Option<Value>| {
        let mut component = json!({
            "id": "root", "component": "Button", "label": "Refresh",
            "action": {"event": {"name": "refresh"}}
        });
        if let Some(value) = icon_only {
            component["icon_only"] = value;
        }
        if let Some(value) = icon {
            component["icon"] = value;
        }
        validate_messages_v1(&[json!({"update_components": {"components": [component]}})])
    };
    validate(None, None).unwrap();
    validate(Some(json!(false)), None).unwrap();
    validate(Some(json!(true)), Some(json!("refresh"))).unwrap();
    let fault = validate(Some(json!(true)), None).unwrap_err();
    assert_eq!(fault.code, "view_property_missing");
    assert_eq!(fault.path, "/0/update_components/components/0/icon");
    let fault = validate(Some(json!({"@path":"/mode"})), None).unwrap_err();
    assert_eq!(fault.code, "view_value_invalid");
    assert_eq!(fault.path, "/0/update_components/components/0/icon_only");
}

#[test]
fn catalog_rejects_geometry_and_the_old_button_and_text_writing() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::json;

    let validate = |components: serde_json::Value| {
        validate_messages_v1(&[json!({"update_components":{
            "components":components
        }})])
    };
    let root = |component: serde_json::Value| {
        let mut component = component;
        component["id"] = json!("root");
        json!([component, {"id":"leaf","component":"Text","text":"x"}])
    };
    // What is accepted now.
    for ok in [
        json!({"component":"Button","label":"Save","action":{"event":{"name":"save"}}}),
        json!({"component":"Button","label":"Refresh","icon":"refresh","action":{"event":{"name":"refresh"}}}),
        json!({"component":"Text","text":"Title","heading":2}),
        json!({"component":"Image","url":"https://example.invalid/a.png","variant":"banner"}),
        json!({"component":"List","children":{"each":{"@path":"/items"},"component":"leaf"},"empty_text":"None"}),
        json!({"component":"Disclosure","title":"Details","children":["leaf"]}),
    ] {
        validate(root(ok.clone())).unwrap_or_else(|error| panic!("{ok}: {error:?}"));
    }
    // What is gone, with the exact place the rejection names.
    for (component, path, code) in [
        (
            json!({"component":"Button","child":"leaf","label":"Save","action":{"event":{"name":"save"}}}),
            "/0/update_components/components/0/child",
            "view_property_unknown",
        ),
        (
            json!({"component":"Button","child":"leaf","action":{"event":{"name":"save"}}}),
            "/0/update_components/components/0/label",
            "view_property_missing",
        ),
        (
            json!({"component":"Button","label":"Save","action":{"functionCall":{"@call":"required","args":{"value":1}}}}),
            "/0/update_components/components/0/action/functionCall",
            "view_property_unknown",
        ),
        (
            json!({"component":"Text","text":"x","weight":1}),
            "/0/update_components/components/0/weight",
            "view_property_unknown",
        ),
        (
            json!({"component":"Row","children":["leaf"]}),
            "/0/update_components/components/0/component",
            "view_component_unknown",
        ),
        (
            json!({"component":"Section","title":"Content","children":["leaf"],"align":"center"}),
            "/0/update_components/components/0/align",
            "view_property_unknown",
        ),
        (
            json!({"component":"Disclosure","title":"Details","children":["leaf"],"open":true}),
            "/0/update_components/components/0/open",
            "view_property_unknown",
        ),
        (
            json!({"component":"Image","url":"https://example.invalid/a.png","fit":"cover"}),
            "/0/update_components/components/0/fit",
            "view_property_unknown",
        ),
        (
            json!({"component":"Image","url":"https://example.invalid/a.png","variant":"icon"}),
            "/0/update_components/components/0/variant",
            "view_value_invalid",
        ),
        (
            json!({"component":"Image","url":"https://example.invalid/a.png","variant":"smallFeature"}),
            "/0/update_components/components/0/variant",
            "view_value_invalid",
        ),
        (
            json!({"component":"List","children":["leaf"],"direction":"horizontal"}),
            "/0/update_components/components/0/direction",
            "view_property_unknown",
        ),
        (
            json!({"component":"List","children":["leaf"],"align":"center"}),
            "/0/update_components/components/0/align",
            "view_property_unknown",
        ),
        (
            json!({"component":"Text","text":"x","heading":4}),
            "/0/update_components/components/0/heading",
            "view_value_invalid",
        ),
    ] {
        let fault = validate(root(component.clone())).unwrap_err();
        assert_eq!(fault.path, path, "{component}");
        assert_eq!(fault.code, code, "{component}");
    }
}

#[test]
fn values_and_sort_bindings_validate_against_afui_catalog() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::json;

    let valid = json!({"replace":{"messages":[
        {"update_data_model":{"value":{"sort":{"key":"total_bytes","direction":"ascending"}}}},
        {"update_components":{"components":[{"id":"root","component":"Table","rows":[{"total_bytes":1000}],
            "sort":{"@path":"/sort"},"columns":[{
                "key":"total_bytes","label":"Size",
                "text":{"@call":"format_quantity","args":{"value":{"@item":"/total_bytes"},"unit":"byte"}}
            }]}]}}
    ]}});
    assert_eq!(validate_messages_v1(std::slice::from_ref(&valid)), Ok(()));
    for (path, value) in [
        (
            "/replace/messages/0/update_data_model/value/sort/key",
            json!("missing"),
        ),
        (
            "/replace/messages/0/update_data_model/value/sort/direction",
            json!("asc"),
        ),
        (
            "/replace/messages/1/update_components/components/0/columns/0/sortable",
            json!(false),
        ),
        (
            "/replace/messages/1/update_components/components/0/columns/0/text/args/unit",
            json!("invented"),
        ),
        (
            "/replace/messages/1/update_components/components/0/columns/0/text",
            json!({"@call":"format_date","args":{"format":"yyyy","date_style":"short"}}),
        ),
    ] {
        let mut invalid = valid.clone();
        let (parent, key) = path.rsplit_once('/').unwrap();
        invalid.pointer_mut(parent).unwrap()[key] = value;
        assert!(validate_messages_v1(&[invalid]).is_err(), "{path}");
    }
    for text in [
        json!({"@call":"format_date","args":{"date_style":"short","time_style":"long","value":null}}),
        json!({"@call":"format_date","args":{"style":"relative"}}),
        json!({"@call":"format_number","args":{"notation":"compact","value":null}}),
        json!({"@call":"format_currency","args":{"currency":"USD","value":null}}),
        json!({"@call":"format_quantity","args":{"unit":"percent","value":null}}),
    ] {
        let mut message = valid.clone();
        message["replace"]["messages"][1]["update_components"]["components"][0]["columns"][0]["text"] =
            text;
        assert_eq!(validate_messages_v1(&[message]), Ok(()));
    }
}

/// One component in a view of its own, judged against the AFUI catalog.
fn judged(component: serde_json::Value) -> Result<(), agent_first_ui::view::ViewViolation> {
    use serde_json::json;
    agent_first_ui::view::validate_messages_v1(&[json!({"update_components":{
        "components":[component, {"id":"leaf","component":"Text","text":"x"}]
    }})])
}

#[test]
fn a_control_or_function_name_with_a_namespace_prefix_is_refused_by_its_own_code() {
    use serde_json::json;
    // The prefix is what is refused, whatever follows it: the name need not be one anything defines.
    for name in [
        "acme.Gauge",
        "acme:Gauge",
        "acme/Gauge",
        "a.b.c",
        "Text.Extra",
    ] {
        let fault = judged(json!({"id":"root","component":name})).unwrap_err();
        assert_eq!(fault.code, "view_name_namespaced", "{name}");
        assert_eq!(fault.path, "/0/update_components/components/0/component");
        assert!(!fault.message.contains(name), "{name}");
    }
    // The same rule for a function, wherever a call sits.
    for name in [
        "acme.format",
        "acme:format",
        "acme/format",
        "format_date.extra",
    ] {
        let call = json!({"@call":name,"args":{"value":1}});
        for (component, path) in [
            (
                json!({"id":"root","component":"Text","text":call}),
                "/0/update_components/components/0/text/@call",
            ),
            (
                json!({"id":"root","component":"Text","text":"x","visible":{"@call":"not","args":{"value":call}}}),
                "/0/update_components/components/0/visible/args/value/@call",
            ),
            (
                json!({"id":"root","component":"Button","label":"Go","action":{"event":{"name":"go","context":{"k":call}}}}),
                "/0/update_components/components/0/action/event/context/k/@call",
            ),
        ] {
            let fault = judged(component).unwrap_err();
            assert_eq!(fault.code, "view_name_namespaced", "{name}");
            assert_eq!(fault.path, path, "{name}");
        }
    }
    // Bare names, unknown or not, are judged by the catalog and not by the guard.
    let fault = judged(json!({"id":"root","component":"Gauge"})).unwrap_err();
    assert_eq!(fault.code, "view_component_unknown");
    let fault =
        judged(json!({"id":"root","component":"Text","text":{"@call":"unheardOf","args":{}}}))
            .unwrap_err();
    assert_eq!(fault.code, "view_function_unknown");
    assert_eq!(fault.path, "/0/update_components/components/0/text/@call");
    // A call that names no function at all has a missing property, not an unknown name.
    let fault = judged(json!({"id":"root","component":"Text","text":{"@call":"if"}})).unwrap_err();
    assert_eq!(fault.code, "view_property_missing");
    assert_eq!(fault.path, "/0/update_components/components/0/text/args");
}

#[test]
fn a_component_id_is_an_opaque_key() {
    use serde_json::json;
    for id in [
        "user_card",
        "card-2",
        "a",
        "root",
        "x9",
        "9Card",
        "A.b/c:d",
        "café",
        "01890cf1-7c38-7e32-af6f-93bfb3990001",
    ] {
        judged(json!({"id":id,"component":"Text","text":"x"})).unwrap();
    }
    for id in ["", "card one", "cardone", &"é".repeat(129)] {
        let fault = judged(json!({"id":id,"component":"Text","text":"x"})).unwrap_err();
        assert_eq!(fault.code, "view_component_id_invalid", "{id:?}");
        assert_eq!(fault.path, "/0/update_components/components/0/id", "{id:?}");
        // The refusal names the rule, never the id it was given.
        if !id.is_ascii() || id.contains(['.', ' ']) {
            assert!(!fault.message.contains(id), "{id:?}");
        }
    }
    // A reference to a component is held to the same rule as the component.
    let fault =
        judged(json!({"id":"root","component":"Section","title":"Details","children":["Bad ID"]}))
            .unwrap_err();
    assert_eq!(fault.code, "view_component_id_invalid");
    assert_eq!(fault.path, "/0/update_components/components/0/children/0");
    let fault = judged(
        json!({"id":"root","component":"Section","title":"Details","children":["leaf","Bad ID"]}),
    )
    .unwrap_err();
    assert_eq!(fault.code, "view_component_id_invalid");
    assert_eq!(fault.path, "/0/update_components/components/0/children/1");
    // A missing id is a missing property, not a bad one.
    let fault = judged(json!({"component":"Text","text":"x"})).unwrap_err();
    assert_eq!(fault.code, "view_property_missing");
    assert_eq!(fault.path, "/0/update_components/components/0/id");
}

#[test]
fn a_function_call_that_is_plainly_one_says_what_is_wrong_with_it() {
    use serde_json::json;
    // The argument is wrong, so the fault is at the argument and not at the whole property.
    let fault = judged(json!({"id":"root","component":"Text","text":{
        "@call":"format_quantity","args":{"value":1,"unit":"invented"}
    }}))
    .unwrap_err();
    assert_eq!(fault.code, "view_value_invalid");
    assert_eq!(
        fault.path,
        "/0/update_components/components/0/text/args/unit"
    );
    let fault = judged(json!({"id":"root","component":"Text","text":{
        "@call":"format_quantity","args":{"value":1,"unit":"byte","extra":true}
    }}))
    .unwrap_err();
    assert_eq!(fault.code, "view_property_unknown");
    assert_eq!(
        fault.path,
        "/0/update_components/components/0/text/args/extra"
    );
    let fault = judged(json!({"id":"root","component":"Text","text":{
        "@call":"format_quantity","args":{"value":1}
    }}))
    .unwrap_err();
    assert_eq!(fault.code, "view_property_missing");
    assert_eq!(
        fault.path,
        "/0/update_components/components/0/text/args/unit"
    );
    // A binding written with the wrong type is named at its own path.
    let fault = judged(json!({"id":"root","component":"Text","text":{"@path":7}})).unwrap_err();
    assert_eq!(fault.code, "view_value_invalid");
    assert_eq!(fault.path, "/0/update_components/components/0/text/@path");
    // A literal object may not carry a key the protocol reserves, but `@@` writes one.
    let table = |row: serde_json::Value| {
        judged(
            json!({"id":"root","component":"Table","rows":[row],"columns":[{"key":"id","label":"ID"}]}),
        )
    };
    table(json!({"id":1,"@@at":2})).unwrap();
    let fault = judged(json!({"id":"root","component":"Text","text":"x","visible":{"@else":1}}))
        .unwrap_err();
    assert_eq!(fault.code, "view_value_invalid");
}

#[test]
fn the_message_itself_is_judged_field_by_field() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::json;
    let create = json!({"update_data_model":{"value":{}}});
    let cases = [
        (json!({"version":"1.0"}), "view_message_invalid", "/1"),
        (
            json!({"update_components":{"components":[]},"update_data_model":{"value":1}}),
            "view_message_invalid",
            "/1",
        ),
        (
            json!({"update_components":{}}),
            "view_property_missing",
            "/1/update_components/components",
        ),
        (
            json!({"update_components":{"components":[]}}),
            "view_value_invalid",
            "/1/update_components/components",
        ),
        (
            json!({"update_components":{"components":{}}}),
            "view_value_invalid",
            "/1/update_components/components",
        ),
        (
            json!({"update_components":{"components":["root"]}}),
            "view_value_invalid",
            "/1/update_components/components/0",
        ),
        (
            json!({"update_data_model":{"path":"/x"}}),
            "view_property_missing",
            "/1/update_data_model/value",
        ),
        (
            json!({"update_data_model":"s"}),
            "view_value_invalid",
            "/1/update_data_model",
        ),
        (
            json!({"replace":{"messages":"none"}}),
            "view_value_invalid",
            "/1/replace/messages",
        ),
        (
            json!({"replace":{}}),
            "view_property_missing",
            "/1/replace/messages",
        ),
        (
            json!({"update_view":{"content":["Bad ID"]}}),
            "view_component_id_invalid",
            "/1/update_view/content/0",
        ),
        (
            json!({"update_view":{"primary_action":7}}),
            "view_value_invalid",
            "/1/update_view/primary_action",
        ),
        (
            json!({"update_view":{"actions":"save"}}),
            "view_value_invalid",
            "/1/update_view/actions",
        ),
        (
            json!({"update_view":{"actions":[{"actions":"save"}]}}),
            "view_value_invalid",
            "/1/update_view/actions/0/actions",
        ),
        (
            json!({"update_view":{"actions":[{"items":["save"]}]}}),
            "view_value_invalid",
            "/1/update_view/actions/0",
        ),
    ];
    for (message, code, path) in cases {
        let fault = validate_messages_v1(&[create.clone(), message.clone()]).unwrap_err();
        assert_eq!((fault.code, fault.path.as_str()), (code, path), "{message}");
    }
    // The transport is tolerant: a field nothing reads is ignored, at the message and at its body.
    validate_messages_v1(&[
        json!({"update_data_model":{"value":{},"future_field":1},"also_new":true,"version":"1.0"}),
        json!({"update_data_model":{"path":"/x","value":1,"future_field":1}}),
        json!({"update_components":{"future_field":1,"components":[
            {"id":"root","component":"Text","text":"x"}
        ]}}),
        json!({"replace":{"messages":[],"future_field":1}}),
        json!({"update_view":{"content":["root"],"actions":["root",{"actions":["root"]}],"future_field":1}}),
    ])
    .unwrap();
}

#[test]
fn a_data_model_or_a_sort_that_breaks_its_rule_is_refused_by_its_own_code() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::json;
    let fault = validate_messages_v1(&[json!({"update_data_model":{
        "value":{"properties":{"total_bytes":"8 MB"}}
    }})])
    .unwrap_err();
    assert_eq!(fault.code, "view_data_model_invalid");
    assert_eq!(
        fault.path,
        "/0/update_data_model/value/properties/total_bytes"
    );

    let sorted = |sort: serde_json::Value| {
        validate_messages_v1(&[
            json!({"update_data_model":{"value":{"sort":sort}}}),
            json!({"update_components":{"components":[
                {"id":"root","component":"Table","rows":[],"sort":{"@path":"/sort"},
                    "columns":[{"key":"name","label":"Name"}]}]}}),
        ])
    };
    sorted(json!({"key":"name","direction":"ascending"})).unwrap();
    let fault = sorted(json!({"key":"missing","direction":"ascending"})).unwrap_err();
    assert_eq!(fault.code, "view_table_sort_invalid");
    assert_eq!(fault.path, "/dataModel/sort/key");
    let fault = sorted(json!({"key":"name","direction":"asc"})).unwrap_err();
    assert_eq!(fault.code, "view_table_sort_invalid");
    assert_eq!(fault.path, "/dataModel/sort/direction");
}

#[test]
fn the_channels_for_calling_functions_across_the_wire_are_not_message_kinds() {
    use agent_first_ui::view::validate_messages_v1;
    use serde_json::json;
    for message in [
        json!({"callRendererFunction":{"functionCallId":"c1","callFunction":{"@call":"required","args":{"value":1}}}}),
        json!({"agentFunctionResponse":{"functionCallId":"c1","value":true}}),
        json!({"rendererFunctionResponse":{"functionCallId":"c1","value":true}}),
        json!({"callAgentFunction":{"functionCallId":"c1","callFunction":{"@call":"required"}}}),
    ] {
        let fault = validate_messages_v1(std::slice::from_ref(&message)).unwrap_err();
        assert_eq!(
            (fault.code, fault.path.as_str()),
            ("view_message_invalid", "/0"),
            "{message}"
        );
    }
}

#[test]
fn a_link_is_in_the_catalog_and_the_function_that_opened_a_url_is_not() {
    use agent_first_ui::view::{afui_catalog_v1, validate_messages_v1};
    use serde_json::json;
    let catalog = afui_catalog_v1().unwrap();
    assert!(catalog["components"]["Link"].is_object());
    assert!(catalog["functions"]["openUrl"].is_null());
    assert!(catalog["functions"]["format_elapsed"].is_object());
    let root = |component: serde_json::Value| {
        let mut component = component;
        component["id"] = json!("root");
        [json!({"update_components":{"components":[component]}})]
    };
    validate_messages_v1(&root(
        json!({"component":"Link","text":"Docs","url":"https://example.com"}),
    ))
    .unwrap();
    validate_messages_v1(&root(
        json!({"component":"Link","text":{"@path":"/t"},"url":{"@path":"/u"}}),
    ))
    .unwrap();
    let fault = validate_messages_v1(&root(json!({"component":"Link","text":"Docs"}))).unwrap_err();
    assert_eq!(
        (fault.code, fault.path.as_str()),
        (
            "view_property_missing",
            "/0/update_components/components/0/url"
        )
    );
    let fault = validate_messages_v1(&root(
        json!({"component":"Text","text":{"@call":"openUrl","args":{"url":"https://example.com"}}}),
    ))
    .unwrap_err();
    assert_eq!(fault.code, "view_function_unknown");
    validate_messages_v1(&root(json!({"component":"Text","text":{"@call":"format_elapsed","args":{"since":{"@path":"/t"}}}}))).unwrap();
}

#[test]
fn a_validated_stream_applies_to_the_state_it_describes() {
    use agent_first_ui::view::{ViewState, apply_messages_v1, validate_messages_v1};
    use serde_json::json;
    let messages = [
        json!({"update_data_model":{"value":{"name":"Ada","tags":["x"]}}}),
        json!({"update_components":{"components":[{"id":"root","component":"Section","title":"Content","children":["title"]}]}}),
        json!({"update_components":{"components":[
            {"id":"title","component":"Text","text":{"@path":"/name"}},
            {"id":"root","component":"Section","title":"Content","children":["title","note"]},
            {"id":"note","component":"Text","text":"hello"}
        ]}}),
        json!({"update_data_model":{"path":"/name","value":"Grace"}}),
    ];
    validate_messages_v1(&messages).unwrap();
    let before = ViewState::default();
    assert_eq!(before.data_model, json!({}));
    let state = apply_messages_v1(&before, &messages).unwrap();
    assert!(
        before.components.is_empty(),
        "applying does not change the state it was given"
    );
    let ids: Vec<_> = state
        .components
        .iter()
        .map(|component| component["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["root", "title", "note"]);
    assert_eq!(state.components[0]["children"], json!(["title", "note"]));
    assert_eq!(state.data_model, json!({"name":"Grace","tags":["x"]}));

    // A later batch builds on the state the earlier one left.
    let next = apply_messages_v1(
        &state,
        &[json!({"update_data_model":{"path":"/tags/1","value":"y"}})],
    )
    .unwrap();
    assert_eq!(next.data_model["tags"], json!(["x", "y"]));

    // A message that cannot be applied names where, and leaves the state alone.
    let fault =
        apply_messages_v1(&state, &[json!({"update_data_model":{"remove":[""]}})]).unwrap_err();
    assert_eq!(
        (fault.code, fault.path.as_str()),
        ("data_model_path_invalid", "/0")
    );
    assert_eq!(state.data_model["name"], "Grace");
}

/// One part of a replacement, with the operations it carries.
fn replace(messages: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"replace":{"messages":messages}})
}

fn text_view(text: &str) -> serde_json::Value {
    serde_json::json!({"update_components":{"components":[
        {"id":"root","component":"Text","text":text}
    ]}})
}

#[test]
fn a_replacement_builds_the_view_from_nothing() {
    use agent_first_ui::view::{ViewState, apply_messages_v1, validate_messages_v1};
    use serde_json::json;
    let before = apply_messages_v1(
        &ViewState::default(),
        &[
            text_view("before"),
            json!({"update_components":{"components":[{"id":"extra","component":"Text","text":"x"}]}}),
            json!({"update_data_model":{"value":{"old":1}}}),
            json!({"update_view":{"content":["root"]}}),
        ],
    )
    .unwrap();

    // What was there is gone, whatever it was, slots included.
    let single = [replace(json!([
        text_view("after"),
        text_view("updated"),
        {"update_data_model":{"value":{"n":1}}}
    ]))];
    validate_messages_v1(&single).unwrap();
    let after = apply_messages_v1(&before, &single).unwrap();
    assert_eq!(after.components.len(), 1);
    assert_eq!(after.components[0]["text"], "updated");
    assert_eq!(after.data_model, json!({"n":1}));
    assert_eq!(after.content, None);

    // An empty view is a replacement too: how a view is cleared.
    assert_eq!(
        apply_messages_v1(&before, &[replace(json!([]))]).unwrap(),
        ViewState::default()
    );
}

#[test]
fn a_replacement_carries_only_operations_judged_at_their_place() {
    use agent_first_ui::view::{ViewState, apply_messages_v1, validate_messages_v1};
    use serde_json::json;
    let cases = [
        // A replacement carries operations on the view, nothing else.
        (
            vec![replace(json!([replace(json!([]))]))],
            "view_message_invalid",
            "/0/replace/messages/0",
        ),
        (
            vec![replace(
                json!([{"callRendererFunction":{"functionCallId":"c","callFunction":{"@call":"required","args":{"value":1}}}}]),
            )],
            "view_message_invalid",
            "/0/replace/messages/0",
        ),
        // What it carries is judged as it would be alone, at its place in the stream.
        (
            vec![replace(json!([{"update_components":{"components":[
                {"id":"root","component":"Gauge"}
            ]}}]))],
            "view_component_unknown",
            "/0/replace/messages/0/update_components/components/0/component",
        ),
        (
            vec![replace(
                json!([{"update_data_model":{"value":{"properties":{"total_bytes":"8 MB"}}}}]),
            )],
            "view_data_model_invalid",
            "/0/replace/messages/0/update_data_model/value/properties/total_bytes",
        ),
    ];
    for (messages, code, path) in cases {
        let fault = validate_messages_v1(&messages).unwrap_err();
        assert_eq!(
            (fault.code, fault.path.as_str()),
            (code, path),
            "{messages:?}"
        );
    }

    // Applying says the same, and a replacement that cannot be applied changes nothing.
    let before = apply_messages_v1(&ViewState::default(), &[text_view("before")]).unwrap();
    let messages = [replace(json!([
        text_view("after"),
        {"update_data_model":{"remove":[""]}}
    ]))];
    let fault = apply_messages_v1(&before, &messages).unwrap_err();
    assert_eq!(fault.code, "data_model_path_invalid");
    assert_eq!(before.components[0]["text"], "before");
}

#[test]
fn a_standalone_stream_commits_replacements_only_after_validating_the_whole_tree() {
    use agent_first_ui::view::{ViewCommit, ViewStream};
    use serde_json::json;

    let mut stream = ViewStream::new().unwrap();
    let invalid = json!({"replace":{"messages":[
        {"update_data_model":{"value":{"label":"ready"}}},
        {"update_components":{"components":[{"id":"page","component":"Section","title":"Content","children":["label"]}]}},
        {"update_view":{"content":["page"]}}
    ]}});
    let fault = stream.apply(&invalid).unwrap_err();
    assert_eq!(fault.code, "dangling_component_reference");
    assert_eq!(fault.path, "/components/page/children/0");
    assert!(stream.state().components.is_empty());
    assert_eq!(stream.state().data_model, json!({}));

    let whole = json!({"replace":{"messages":[
        {"update_data_model":{"value":{"label":"ready"}}},
        {"update_components":{"components":[
            {"id":"page","component":"Section","title":"Content","children":["label"]},
            {"id":"label","component":"Text","text":{"@path":"/label"}}
        ]}},
        {"update_view":{"content":["page"]}}
    ]}});
    assert_eq!(stream.apply(&whole).unwrap(), ViewCommit::Replacement);
    assert_eq!(stream.state().data_model["label"], "ready");

    let invalid = json!({"update_data_model":{"path":"/rows/10001/name","value":"larger"}});
    assert_eq!(
        stream.apply(&invalid).unwrap_err().code,
        "data_model_path_invalid"
    );
    assert_eq!(stream.state().data_model, json!({"label":"ready"}));
    let update = json!({"update_data_model":{"path":"/label","value":"updated"}});
    assert!(matches!(
        stream.apply(&update).unwrap(),
        ViewCommit::Incremental(_)
    ));
    assert_eq!(stream.state().data_model["label"], "updated");
}

#[test]
fn the_viewer_can_resolve_a_bound_sort_across_a_partial_provider_write() {
    use agent_first_ui::view::{ViewCommit, ViewEdit, ViewEditOverlay, ViewStream};
    use serde_json::json;

    let mut stream = ViewStream::new().unwrap();
    let first = json!({"replace":{"messages":[
        {"update_data_model":{"value":{"sort":null}}},
        {"update_components":{"components":[{
            "id":"root","component":"Table","columns":[{"key":"rank","label":"Rank"}],
            "rows":[],"sort":{"@path":"/sort"}
        }]}}
    ]}});
    assert_eq!(stream.apply(&first).unwrap(), ViewCommit::Replacement);
    let mut edits = ViewEditOverlay::default();
    edits
        .push(ViewEdit::new(
            "/sort",
            json!({"key":"rank","direction":"ascending"}),
        ))
        .unwrap();
    let provider = json!({"update_data_model":{"path":"/sort/direction","value":"descending"}});
    let commit = stream.apply(&provider).unwrap();
    assert!(matches!(commit, ViewCommit::Incremental(_)));
    if let ViewCommit::Incremental(changes) = commit {
        for change in &changes {
            edits.reconcile(change);
        }
    }
    let shown = edits.laid_over(&stream.state().data_model).unwrap();
    assert_eq!(
        shown["sort"],
        json!({"key":"rank","direction":"descending"})
    );
}

#[test]
fn a_renderer_s_edit_stays_with_its_row_when_an_earlier_row_is_removed() {
    use agent_first_ui::view::{
        ViewCommit, ViewEdit, ViewEditOverlay, ViewModelChange, ViewStream,
    };
    use serde_json::json;

    let mut stream = ViewStream::new().unwrap();
    let first = json!({"replace":{"messages":[
        {"update_data_model":{"value":{"rows":[{"id":"A"},{"id":"B"},{"id":"C"}]}}},
        {"update_components":{"components":[
            {"id":"root","component":"TextInput","label":"Note","value":{"@path":"/rows/1/note"}}
        ]}}
    ]}});
    stream.apply(&first).unwrap();
    let mut edits = ViewEditOverlay::default();
    edits
        .push(ViewEdit::new("/rows/1/note", json!("draft")))
        .unwrap();
    let removal = json!({"update_data_model":{"remove":["/rows/0"]}});
    let commit = stream.apply(&removal).unwrap();
    assert_eq!(
        commit,
        ViewCommit::Incremental(vec![ViewModelChange::ElementRemoved {
            array: vec!["rows".to_owned()],
            index: 0,
        }])
    );
    if let ViewCommit::Incremental(changes) = commit {
        for change in &changes {
            edits.reconcile(change);
        }
    }
    assert_eq!(
        edits.laid_over(&stream.state().data_model).unwrap(),
        json!({"rows":[{"id":"B","note":"draft"},{"id":"C"}]})
    );
    // Removing the row being edited takes the edit with it.
    let removal = json!({"update_data_model":{"remove":["/rows/0"]}});
    if let ViewCommit::Incremental(changes) = stream.apply(&removal).unwrap() {
        for change in &changes {
            edits.reconcile(change);
        }
    }
    assert!(edits.is_empty());
}

#[test]
fn fact_list_rejects_a_non_array_or_a_fact_without_its_label() {
    use serde_json::json;

    for value in [json!("one"), json!([{"value":5}])] {
        let messages = [json!({"update_components":{"components":[
            {"id":"root","component":"FactList","facts":value}
        ]}})];
        let error = agent_first_ui::view::validate_messages_v1(&messages).unwrap_err();
        assert_eq!(error.code, "view_value_invalid");
        assert_eq!(error.path, "/0/update_components/components/0/facts");
    }
}

#[test]
fn button_confirmation_requires_the_message() {
    use serde_json::json;

    let messages = [json!({"update_components":{"components":[{
        "id":"root","component":"Button","label":"Continue",
        "action":{"event":{"name":"continue"}},"confirm":{"title":"Continue?"}
    }]}})];
    let error = agent_first_ui::view::validate_messages_v1(&messages).unwrap_err();
    assert_eq!(error.code, "view_property_missing");
    assert_eq!(
        error.path,
        "/0/update_components/components/0/confirm/message"
    );
}

#[test]
fn a_table_status_column_rejects_an_unknown_literal_level() {
    use serde_json::json;

    let messages = [json!({"update_components":{"components":[{
        "id":"root","component":"Table","rows":[],
        "columns":[{"key":"status","label":"Status","level":"other"}]
    }]}})];
    let error = agent_first_ui::view::validate_messages_v1(&messages).unwrap_err();
    assert_eq!(error.code, "view_value_invalid");
    assert_eq!(
        error.path,
        "/0/update_components/components/0/columns/0/level"
    );
}

#[derive(serde::Deserialize)]
struct RefusalCase {
    name: String,
    messages: Vec<serde_json::Value>,
    code: String,
    path: String,
}

/// Every case is one replacement, written as a Provider would write it, and the one rule it
/// breaks names the code and the place it is refused at. The same rules refuse the same writes
/// in a session; this is the data both are held to.
#[test]
fn a_write_that_breaks_a_structural_rule_is_refused_at_the_property_that_breaks_it() {
    use agent_first_ui::view::ViewStream;
    use serde_json::json;

    #[derive(serde::Deserialize)]
    struct Cases {
        cases: Vec<RefusalCase>,
    }
    let fixture: Cases = serde_json::from_str(include_str!(
        "../spec/afui-view-v1/conformance/protocol/write-refusals.json"
    ))
    .unwrap();
    assert!(!fixture.cases.is_empty());
    let mut wrong = Vec::new();
    for case in fixture.cases {
        let mut stream = ViewStream::new().unwrap();
        let frame = json!({"replace":{"messages":case.messages}});
        let Err(fault) = stream.apply(&frame) else {
            wrong.push(format!("{}: accepted", case.name));
            continue;
        };
        if (fault.code, fault.path.as_str()) != (case.code.as_str(), case.path.as_str()) {
            wrong.push(format!(
                "{}: refused as {} at {} ({})",
                case.name, fault.code, fault.path, fault.message
            ));
        }
        assert!(stream.state().components.is_empty(), "{}", case.name);
        assert_eq!(stream.state().data_model, json!({}), "{}", case.name);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A panel built from every shape the actions-and-items catalog adds, written as a Provider
/// would: a toolbar beside the content, entries with named slots and their own actions, a form
/// of sections, a table with row actions, a dialog opened from the data model.
fn a_panel_of_actions_and_items() -> Vec<serde_json::Value> {
    use serde_json::json;
    vec![
        json!({"update_data_model":{"value":{
            "dialog":false,"tab":"items",
            "rows":[{"id":"a","name":"Alpha"}]
        }}}),
        json!({"update_components":{"components":[
            {"id":"root","component":"Tabs","children":["items_tab","settings_tab","rows_tab"]},
            {"id":"items_tab","component":"Tab","title":"Items","children":["items"]},
            {"id":"settings_tab","component":"Tab","title":"Settings","children":["settings"]},
            {"id":"rows_tab","component":"Tab","title":"Rows","visible":{"@path":"/dialog"},"children":["rows"]},
            {"id":"items","component":"List","children":["recent","pinned"]},
            {"id":"recent","component":"Section","title":"Recent","primary_action":"add","actions":["sort"],"children":["clip"]},
            {"id":"clip","component":"Item","title":"Clip","description":"A clip","media":"clip_thumb","trailing":"clip_state",
             "children":["clip_note"],"primary_action":"clip_open","actions":["clip_more"]},
            {"id":"clip_thumb","component":"Icon","name":"open_elsewhere"},
            {"id":"clip_state","component":"Badge","text":"done"},
            {"id":"clip_note","component":"Markdown","text":"Some *notes*"},
            {"id":"clip_open","component":"Button","label":"Open","icon":"open_elsewhere",
             "action":{"focus":{"values":{"inspector:item":{"@item":"/id"}}}}},
            {"id":"clip_more","component":"Menu","label":"More","icon":"more_horiz","icon_only":true,
             "children":["clip_copy",{"actions":["clip_archive","clip_sub"]}]},
            {"id":"clip_copy","component":"Button","label":"Copy","icon":"copy","action":{"event":{"name":"copy"}}},
            {"id":"clip_archive","component":"Button","label":"Archive","icon":"archive","variant":"danger",
             "confirm":{"message":"Archive it?"},"action":{"event":{"name":"archive"}}},
            {"id":"clip_sub","component":"Menu","label":"Share","children":["clip_link"]},
            {"id":"clip_link","component":"Button","label":"Copy link","icon":"link","action":{"event":{"name":"link"}}},
            {"id":"pinned","component":"Item","children":["pinned_text"]},
            {"id":"pinned_text","component":"Text","text":"Pinned"},
            {"id":"add","component":"Button","label":"Add","action":{"event":{"name":"add"}}},
            {"id":"sort","component":"Button","label":"Sort","icon":"sort","action":{"event":{"name":"sort"}}},
            {"id":"settings","component":"Form","primary_action":"save","actions":["reset"],"children":["output","help"]},
            {"id":"output","component":"Section","title":"Output","description":"Where clips go","children":["query","refs","kind"]},
            {"id":"query","component":"TextInput","label":"Search","content_type":"search","value":""},
            {"id":"refs","component":"FileInput","label":"References","accept":["image/*"],"multiple":true,"value":{"@path":"/refs"}},
            {"id":"kind","component":"ChoiceInput","label":"Kind","options":[],"value":{"@path":"/kind"}},
            {"id":"save","component":"Button","label":"Save","icon":"save","variant":"primary","action":{"event":{"name":"save"}}},
            {"id":"reset","component":"Button","label":"Reset","action":{"event":{"name":"reset"}}},
            {"id":"rows","component":"Table","columns":[{"key":"name","label":"Name"}],"rows":{"@path":"/rows"},"row_key":"id",
             "row_primary_action":"row_open","row_actions":["row_more"]},
            {"id":"row_open","component":"Button","label":"Open","action":{"focus":{"values":{"inspector:item":{"@item":"/id"}}}}},
            {"id":"row_more","component":"Button","label":"Filter","icon":"filter","action":{"event":{"name":"filter"}}},
            {"id":"help","component":"Section","title":"Help","primary_action":"help_ok","actions":["help_cancel"],"children":["help_text"]},
            {"id":"help_ok","component":"Button","label":"OK","action":{"event":{"name":"ok"}}},
            {"id":"help_cancel","component":"Button","label":"Cancel","action":{"event":{"name":"cancel"}}},
            {"id":"help_text","component":"Text","text":"Help"},
            {"id":"top_add","component":"Button","label":"New","variant":"primary","action":{"event":{"name":"new"}}},
            {"id":"top_more","component":"Button","label":"Duplicate","icon":"duplicate","action":{"event":{"name":"duplicate"}}}
        ]}}),
        json!({"update_view":{"content":["root"],"primary_action":"top_add","actions":["top_more"]}}),
    ]
}

#[test]
fn the_shapes_of_actions_and_items_are_accepted_and_the_view_keeps_its_own_slots() {
    use agent_first_ui::view::{ViewStream, apply_messages_v1, validate_messages_v1};
    use serde_json::json;

    let mut messages = a_panel_of_actions_and_items();
    validate_messages_v1(&messages).unwrap();
    let state = apply_messages_v1(&Default::default(), &messages).unwrap();
    assert_eq!(state.primary_action.as_deref(), Some("top_add"));
    assert_eq!(state.actions, ["top_more"]);

    // The same stream as a replacement, committed whole.
    let mut stream = ViewStream::new().unwrap();
    let whole = json!({"replace":{"messages":messages.clone()}});
    stream.apply(&whole).unwrap();
    assert_eq!(stream.state().primary_action.as_deref(), Some("top_add"));

    // An `update_view` sets the slots it gives and leaves the others; `remove` empties a slot.
    messages.push(json!({"update_view":{"actions":[]}}));
    let state = apply_messages_v1(&Default::default(), &messages).unwrap();
    assert_eq!(state.primary_action.as_deref(), Some("top_add"));
    assert!(state.actions.is_empty());
    messages.push(json!({"update_view":{"remove":["primary_action"],"actions":["top_more"]}}));
    let state = apply_messages_v1(&Default::default(), &messages).unwrap();
    assert_eq!(state.primary_action, None);
    assert_eq!(state.actions, ["top_more"]);
    messages.push(json!({"update_view":{"remove":["actions"]}}));
    let state = apply_messages_v1(&Default::default(), &messages).unwrap();
    assert!(state.primary_action.is_none() && state.actions.is_empty());
    // An update that names no slot says nothing, and is refused.
    assert!(validate_messages_v1(&[json!({"update_view":{}})]).is_err());

    // A replacement starts from an empty view, slots included.
    let emptied = json!({"replace":{"messages":[]}});
    stream.apply(&emptied).unwrap();
    assert!(stream.state().primary_action.is_none() && stream.state().actions.is_empty());
}

#[test]
fn a_slot_of_the_view_must_land_and_cannot_circle_back_into_the_tree() {
    use agent_first_ui::view::ViewStream;
    use serde_json::json;
    let mut stream = ViewStream::new().unwrap();
    // The slot is set before the component it names exists: no renderer could draw it, so it is
    // refused until the component is there.
    let early = json!({"update_view":{"primary_action":"later"}});
    assert_eq!(
        stream.apply(&early).unwrap_err().code,
        "dangling_component_reference"
    );
    let components = json!({"update_components":{"components":[
        {"id":"root","component":"Text","text":"t"},
        {"id":"later","component":"Button","label":"Go","action":{"event":{"name":"go"}}}
    ]}});
    stream.apply(&components).unwrap();
    stream.apply(&early).unwrap();
    assert_eq!(stream.state().primary_action.as_deref(), Some("later"));
}

#[test]
fn every_example_in_the_authoring_notes_is_a_valid_view() {
    use agent_first_ui::view::validate_messages_v1;
    let notes = include_str!("../spec/afui-view-v1/authoring.md");
    let examples: Vec<&str> = notes
        .split("```json\n")
        .skip(1)
        .filter_map(|block| block.split_once("\n```").map(|(json, _)| json))
        .collect();
    assert!(examples.len() >= 2, "{}", examples.len());
    for example in examples {
        let messages: Vec<serde_json::Value> = serde_json::from_str(example).unwrap();
        validate_messages_v1(&messages).unwrap_or_else(|fault| panic!("{fault}\n{example}"));
    }
}

#[test]
fn synchronous_actions_observe_only_their_own_draft_and_resume_after_replacement() {
    use agent_first_ui::view::{
        EditOutcome, ViewActionReply, ViewBinding, ViewEdit, replace, update_data,
    };
    use serde_json::json;
    let mut view = ViewBinding::new(Vec::new());
    let original = update_data("", json!({"title":"original"}));
    let revision = view.apply(&[original]).unwrap();
    assert!(matches!(
        view.take_edit("one", ViewEdit::new("/title", json!("draft")), revision, 1),
        EditOutcome::Kept(_)
    ));
    let action = json!({"name":"save","source_component_id":"save_button","timestamp":"2026-11-28T10:00:00Z","context":{}});
    let reply = view
        .act("one", &action, |payload, model| {
            assert_eq!(payload["name"], "save");
            assert_eq!(model["title"], "draft");
            ViewActionReply {
                detail: Some(model),
                ..Default::default()
            }
        })
        .unwrap();
    let replay = view.replay("one");
    assert_eq!(replay.revision, revision);
    assert_eq!(replay.edits, 1);
    assert_eq!(Some(replay.view.data_model), reply.detail);
    assert_eq!(view.replay("two").view.data_model["title"], "original");
    assert!(view.act("one", &json!({}), |_, _| unreachable!()).is_err());
    assert!(matches!(
        view.take_edit(
            "one",
            ViewEdit::new("/title", json!("wrong")),
            revision + 1,
            2
        ),
        EditOutcome::Refused
    ));
    assert_eq!(
        view.act("one", &action, |_, _| ()).unwrap_err().code,
        "view_edits_unsynced"
    );
    assert!(
        view.apply(&[
            update_data("/title", json!("uncommitted")),
            json!({"unknown":{}})
        ])
        .is_err()
    );
    assert_eq!(view.seen_by("one").data_model["title"], "draft");
    let revision = view
        .apply(&[replace([update_data("", json!({"title":"published"}))])])
        .unwrap();
    assert_eq!(
        view.act("one", &action, |_, model| model).unwrap()["title"],
        "published"
    );
    view.take_edit(
        "one",
        ViewEdit::new("/title", json!("temporary")),
        revision,
        3,
    );
    view.forget("one");
    assert_eq!(view.replay("one").view.data_model["title"], "published");
}

#[test]
fn a_host_reads_faults_without_a_web_session() {
    use agent_first_ui::view::ViewFault;
    let mut report = serde_json::json!({"fault":{
        "code":"view_validation_failed","path":"/messages/0/update_components",
        "fatal":true,"message":"it failed"
    }});
    let read =
        |report: &serde_json::Value| ViewFault::from_report("viewer", "panel".into(), report);
    let fault = read(&report);
    assert!(fault.fatal);
    assert_eq!(fault.code, "view_validation_failed");
    assert_eq!(fault.participant_id, "viewer");
    assert_eq!(fault.panel, "panel");
    assert_eq!(fault.message, "it failed");
    report["fault"]["message"] = serde_json::json!(["private"]);
    let invalid = read(&report);
    assert!(invalid.fatal);
    assert_eq!(invalid.code, "view_fault_invalid");
    assert!(!invalid.message.contains("private"));
}
