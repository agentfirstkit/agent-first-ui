use super::*;
use agent_first_ui::{
    UiDeliveryPlan, UiHost, UiPanelDeclaration,
    view::{ViewEvent, ViewOptions, ViewRenderer, ViewSession},
};
use std::collections::BTreeMap;

#[derive(serde::Deserialize)]
struct CatalogExample {
    title: String,
    default_panel: String,
    panels: BTreeMap<String, Vec<Value>>,
}

fn example(source: &str, count: usize) -> CatalogExample {
    let example: CatalogExample = serde_json::from_str(source).unwrap();
    let components = example
        .panels
        .values()
        .flatten()
        .filter_map(|message| message["update_components"]["components"].as_array())
        .map(Vec::len)
        .sum::<usize>();
    assert_eq!(components, count, "{}", example.title);
    example
}

fn mount_example(
    host: &UiHost,
    workspace: &std::path::Path,
    example: CatalogExample,
) -> (ViewSession<Value>, String) {
    let declaration = ViewRenderer::declaration(
        &example.default_panel,
        example
            .panels
            .keys()
            .map(|id| UiPanelDeclaration {
                id: id.clone(),
                title: id.clone(),
                reads_focus: Vec::new(),
                requests_focus: Vec::new(),
            })
            .collect(),
    );
    let (session, runtime) = UiSession::<Value>::new("inspector", "console")
        .unwrap()
        .with_subject(example.title)
        .with_registry_directory(workspace)
        .with_declaration(declaration)
        .unwrap()
        .with_runtime_options(ViewRenderer::runtime_options())
        .unwrap();
    let renderer = ViewRenderer::new(
        &session,
        std::sync::Arc::new(runtime),
        ViewOptions {
            assets: BTreeMap::from([(
                "gallery-image".into(),
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/view/gallery-image.png"),
            )]),
            messages: example.panels,
            safe_mode: true,
            ..ViewOptions::default()
        },
    )
    .unwrap();
    let delivery = UiDeliveryPlan::start_hosted(host, session, renderer.clone()).unwrap();
    let session = ViewSession::new(renderer, delivery);
    let url = agent_first_ui::find_session_in(workspace, &session.facts().session_id)
        .unwrap()
        .unwrap()
        .endpoint
        .logical_url_secret()
        .unwrap();
    (session, url)
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn the_catalog_study_examples_render_with_the_settled_controls() {
    let examples = [
        (
            example(
                include_str!("../fixtures/view/catalog-examples/question-form.json"),
                15,
            ),
            "document.querySelector('[data-view-id=strategy]')?.textContent.includes('rollback path') && document.querySelector('[data-view-id=shot] img')?.naturalWidth > 0",
            "catalog-example-question-form.png",
        ),
        (
            example(
                include_str!("../fixtures/view/catalog-examples/resident-panel.json"),
                14,
            ),
            "document.querySelector('[data-view-id=workers] tbody tr') && document.querySelector('[data-view-id=events_list]')?.textContent.trim().length > 0",
            "catalog-example-resident-panel.png",
        ),
        (
            example(
                include_str!("../fixtures/view/catalog-examples/operations-panel.json"),
                27,
            ),
            "document.querySelector('[data-view-id=drain] button')?.textContent === 'Drain'",
            "catalog-example-operations-panel.png",
        ),
        (
            example(
                include_str!("../fixtures/view/catalog-examples/media-library-panels.json"),
                49,
            ),
            "document.querySelectorAll('[data-view-id=entry]').length === 4 && document.querySelector('[data-part=toolbar]') && document.querySelector('[data-view-id=form] [data-part=footer]')",
            "catalog-example-media-library-panels.png",
        ),
        (
            example(
                include_str!("../fixtures/view/catalog-examples/dialog-panel.json"),
                17,
            ),
            "document.querySelectorAll('[data-view-id=dialog] > [data-part=header] view-basic-button').length === 2 && document.querySelector('[data-view-id=notes] h3')",
            "catalog-example-dialog-panel.png",
        ),
    ];
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let host = UiHost::bind_local().await.unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, page) = connect_browser(&mut browser, profile.path()).await;
    for (example, ready, screenshot) in examples {
        let (_session, url) = mount_example(&host, workspace.path(), example);
        cdp.command("Page.navigate", json!({"url": url}), Some(&page))
            .await;
        eventually(&mut cdp, &page, &format!("Boolean({ready})")).await;
        save_screenshot(&mut cdp, &page, screenshot).await;
    }
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn linked_panels_keep_an_edit_on_reconnect_and_show_provider_writes() {
    let example = example(
        include_str!("../fixtures/view/catalog-examples/linked-panels.json"),
        16,
    );
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let host = UiHost::bind_local().await.unwrap();
    let (session, url) = mount_example(&host, workspace.path(), example);
    let mut detail_url = url::Url::parse(&url).unwrap();
    detail_url.query_pairs_mut().append_pair("panel", "detail");

    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, queue) = connect_browser(&mut browser, profile.path()).await;
    let target = cdp
        .command("Target.createTarget", json!({"url": "about:blank"}), None)
        .await;
    let detail_tab = cdp
        .command(
            "Target.attachToTarget",
            json!({"targetId": target["targetId"], "flatten": true}),
            None,
        )
        .await;
    let detail = detail_tab["sessionId"].as_str().unwrap();
    cdp.command("Page.navigate", json!({"url": url}), Some(&queue))
        .await;
    cdp.command(
        "Page.navigate",
        json!({"url": detail_url.as_str()}),
        Some(detail),
    )
    .await;
    eventually(
        &mut cdp, &queue,
        "document.querySelector('tr[aria-selected=true]')?.textContent.includes('Export stalls') === true",
    ).await;
    eventually(
        &mut cdp, detail,
        "document.querySelector('[data-view-id=title] h2')?.textContent === 'Export stalls at 90 percent'",
    ).await;

    cdp.evaluate(&queue, "document.querySelector('tbody tr').click()")
        .await;
    let event = timeout(Duration::from_secs(15), session.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ViewEvent::Edit { path, value, .. } = event else {
        panic!("the selection is a model edit");
    };
    assert_eq!(path, "/selected_id");
    assert_eq!(value, "c-101");
    cdp.command("Page.reload", json!({}), Some(&queue)).await;
    eventually(
        &mut cdp, &queue,
        "document.querySelector('tr[aria-selected=true]')?.textContent.includes('Duplicate receipts') === true",
    ).await;

    session
        .send(
            "detail",
            &[json!({"update_data_model": {
                "path": "/item", "value": {
                    "id": "c-101", "title": "Duplicate receipts", "owner": "reviewer-a",
                    "status": "ready", "opened_at_rfc3339": "2026-11-27T14:10:00Z",
                    "blocked_reason": "", "summary": "Two receipts refer to the same operation.",
                    "raw": "{}", "ticket_url": "https://example.com/tracker/c-101"
                }
            }})],
        )
        .unwrap();
    eventually(
        &mut cdp,
        detail,
        "document.querySelector('[data-view-id=title] h2')?.textContent === 'Duplicate receipts'",
    )
    .await;
    save_screenshot(&mut cdp, &queue, "catalog-example-linked-queue.png").await;
    save_screenshot(&mut cdp, detail, "catalog-example-linked-detail.png").await;

    cdp.evaluate(
        detail,
        "document.querySelector('[data-view-id=close] button').click()",
    )
    .await;
    let event = timeout(Duration::from_secs(15), session.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ViewEvent::Action(action) = event else {
        panic!("the detail panel sends an action");
    };
    assert_eq!(action.panel(), "detail");
    assert_eq!(action.payload()["name"], "close_case");
    assert_eq!(action.payload()["context"]["case_id"], "c-101");
    action.accept().await.unwrap();
    session
        .send(
            "detail",
            &[json!({"update_data_model":{"path":"/item/status", "value":"closed"}})],
        )
        .unwrap();
    eventually(
        &mut cdp,
        detail,
        "document.querySelector('[data-view-id=facts]')?.textContent.includes('closed') === true",
    )
    .await;
    assert_eq!(
        cdp.evaluate(&queue, "document.querySelector('tr[aria-selected=true]')?.textContent.includes('Duplicate receipts')").await,
        json!(true),
    );
    shutdown_browser(&mut cdp, &mut browser).await;
}
