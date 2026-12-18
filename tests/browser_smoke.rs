//! One optional release check against a real Chrome or Chromium browser.
//!
//! Run through scripts/test.sh browser. Ordinary unit suites compile this
//! fixture but never launch a browser. Every server, profile and registry here
//! belongs to this invocation; no external page or installed frontend is used.

#![cfg(all(feature = "web", feature = "template"))]
#![allow(clippy::expect_used)]

#[path = "support/browser_config.rs"]
mod browser_config;

use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use agent_first_ui::{SessionServer, UiAttentionPolicy, UiExpiry, UiSession, UiUrlDelivery};
use axum::Router;
use axum::http::header;
use axum::response::Html;
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::time::{Instant, sleep, timeout};
use ws::{Message, WebSocketStream, client_async};

#[path = "support/ws.rs"]
mod ws;

#[cfg(feature = "cli")]
use agent_first_ui::{Outcome, UiDeliveryMode, UiDeliveryPlan, list_sessions};

const STEP_TIMEOUT: Duration = Duration::from_secs(10);
/// Starting Chrome is setup, not behaviour under test. A cold start on a fresh
/// CI runner, right after a release build, has taken longer than a page step
/// is allowed; this budget only has to catch a browser that never comes up.
const BROWSER_START_TIMEOUT: Duration = Duration::from_secs(60);

struct FixtureTask(tokio::task::JoinHandle<()>);

impl Drop for FixtureTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Only the CDP methods this one browser check uses, over existing test deps.
struct Cdp {
    socket: WebSocketStream<TcpStream>,
    next_id: u64,
}

impl Cdp {
    async fn command(&mut self, method: &str, params: Value, session: Option<&str>) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let mut request = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            request["sessionId"] = json!(session);
        }
        self.socket
            .send(Message::Text(request.to_string()))
            .await
            .expect("send CDP request");
        timeout(STEP_TIMEOUT, async {
            loop {
                let message = self
                    .socket
                    .next()
                    .await
                    .expect("CDP remains open")
                    .expect("CDP frame");
                let Message::Text(text) = message else {
                    continue;
                };
                let response: Value = serde_json::from_str(&text).expect("CDP JSON");
                if response["id"] == id {
                    assert!(response.get("error").is_none(), "{method}: {response}");
                    return response["result"].clone();
                }
            }
        })
        .await
        .expect("CDP responds within the fixture budget")
    }

    async fn evaluate(&mut self, session: &str, expression: &str) -> Value {
        let params = json!({
            "expression": expression,
            "returnByValue": true,
            "awaitPromise": true,
        });
        let result = self
            .command("Runtime.evaluate", params, Some(session))
            .await;
        assert!(result.get("exceptionDetails").is_none(), "{result}");
        result["result"]["value"].clone()
    }

    async fn wait_for(&mut self, session: &str, expression: &str, description: &str) {
        let deadline = Instant::now() + STEP_TIMEOUT;
        loop {
            if self.evaluate(session, expression).await == true {
                return;
            }
            assert!(Instant::now() < deadline, "browser did not {description}");
            sleep(Duration::from_millis(100)).await;
        }
    }
}

/// The standard page must work as an interaction, including native controls,
/// text-only rendering and the small viewport used by this browser fixture.
#[cfg(feature = "cli")]
async fn check_standard_questions(cdp: &mut Cdp, browser_session: &str) {
    let option = |id: &str, label: &str, recommended: bool| {
        let mut option = json!({"id": id, "label": label, "recommended": recommended});
        if id == "retry" {
            option["description"] = json!("重新运行操作");
        }
        option
    };
    let ask = agent_first_ui::template::COMMAND_TEMPLATES
        .preset("ask")
        .expect("the ask preset");
    for mode in ["note", "custom", "cancel", "several", "text-only", "large"] {
        let question = "接下来怎么处理？ <script>globalThis.askInjection = true</script>";
        let mut first = json!({
            "id": "next",
            "question": question,
            "options": [
                option("retry", "重试 <b>一次</b>", true),
                option("details", "查看详情", false),
                option("stop", "结束测试", false),
            ],
            "multiple": false,
            "allow_custom": mode != "cancel",
        });
        if mode == "text-only" {
            first["options"] = json!([]);
        }
        let image_root = tempfile::tempdir().expect("image fixture directory");
        let image_path = image_root.path().join("a.png");
        std::fs::write(&image_path, hex::decode("89504e470d0a1a0a0000000d4948445200000001000000010804000000b51c0c020000000b4944415478da6364f80f00010501012718e3660000000049454e44ae426082").expect("PNG bytes")).expect("write image fixture");
        let mut request = if mode == "several" {
            json!({
                "context": [
                    {"type": "paragraph", "text": "背景 <i>说明</i>"},
                    {"type": "list", "items": ["第一点", "第二点"]},
                    {"type": "code", "text": "afui show ask --detach"},
                    {"type": "image", "path": image_path, "title": "图 A"},
                    {"type": "table", "columns": ["Name", "Value"], "rows": [["A", "<b>plain</b>"]]},
                    {"type": "diff", "text": "@@ -1 +1 @@\n-before\n+after"},
                ],
                "questions": [
                    first,
                    {
                        "id": "scope",
                        "question": "修哪些？",
                        "options": [option("readme", "README", false), option("subject", "Subject", false)],
                        "multiple": true,
                        "allow_custom": true,
                    },
                ],
            })
        } else {
            json!({"questions": [first]})
        };
        if mode == "large" {
            let base = request["questions"][0].clone();
            request["questions"] = json!(
                (0..8)
                    .map(|index| {
                        let mut question = base.clone();
                        if index > 0 {
                            question["id"] = json!(format!("question{index}"));
                        }
                        question["options"] = json!(
                            (0..32)
                                .map(|number| json!({
                                    "id": if number == 0 { "retry".to_owned() } else { format!("option{number}") },
                                    "label": "Option",
                                    "description": "x".repeat(1024),
                                    "recommended": index == 0 && number == 0,
                                }))
                                .collect::<Vec<_>>()
                        );
                        question
                    })
                    .collect::<Vec<_>>()
            );
        }
        let active = ask
            .start(
                request,
                UiDeliveryPlan::resolve(Some(UiDeliveryMode::Hosted)).expect("session plan"),
                Some(&agent_first_ui::TemplateContract {
                    name: "ask".into(),
                    version: agent_first_ui::UiVersion::new(1, 0),
                }),
            )
            .await
            .expect("start question");
        let id = active.facts().session_id;
        let url = list_sessions()
            .expect("registry")
            .into_iter()
            .find(|entry| entry.session_id == id)
            .expect("question registered")
            .endpoint
            .logical_url_secret()
            .unwrap();
        let ending = tokio::spawn(active.wait());
        cdp.command("Page.navigate", json!({"url": url}), Some(browser_session))
            .await;
        cdp.wait_for(
            browser_session,
            "document.documentElement.dataset.rendererReady === 'true'",
            "connect the question runtime",
        )
        .await;
        assert_eq!(cdp.evaluate(browser_session, "!globalThis.askInjection && !document.querySelector('view-surface b, view-surface script')").await, true);
        assert_eq!(
            cdp.evaluate(
                browser_session,
                "document.querySelector('[data-view-id=question_0]').textContent"
            )
            .await,
            question
        );
        if mode != "text-only" && mode != "large" {
            assert_eq!(
                cdp.evaluate(
                    browser_session,
                    "(() => { const input = document.querySelector('[data-view-id=choices_0] input'); return [document.getElementById(input.getAttribute('aria-labelledby')).textContent, document.getElementById(input.getAttribute('aria-describedby')).textContent]; })()"
                )
                .await,
                json!(["重试 <b>一次</b>", "重新运行操作 (Recommended)"])
            );
        }
        match mode {
            "large" => {
                assert_eq!(cdp.evaluate(browser_session, "document.querySelectorAll('view-choicepicker').length === 8 && document.querySelectorAll('view-choicepicker input:not([data-custom])').length === 256 && document.querySelectorAll('view-choicepicker [data-custom]').length === 8").await, true);
                cdp.evaluate(browser_session, "for (const picker of document.querySelectorAll('view-choicepicker')) picker.querySelector('input').click(); document.querySelector('[data-view-id=submit] button').click()").await;
            }
            "text-only" | "custom" => {
                if mode == "custom" {
                    // The written answer of a question with options is its choice's custom entry, shown once chosen.
                    assert_eq!(cdp.evaluate(browser_session, "document.querySelector('[data-view-id=written_0] textarea').closest('[data-part=custom]').hidden").await, true);
                    cdp.evaluate(
                        browser_session,
                        "document.querySelector('[data-view-id=choices_0] [data-custom]').click()",
                    )
                    .await;
                }
                assert_eq!(cdp.evaluate(browser_session, "!!document.querySelector('[data-view-id=written_0] textarea') && !document.querySelector('[data-view-id=written_0] textarea').hidden").await, true);
                let text = if mode == "text-only" {
                    "Text only"
                } else {
                    "  我想试试另一种办法\n"
                };
                let encoded = serde_json::to_string(text).unwrap();
                cdp.evaluate(browser_session, &format!("const field=document.querySelector('[data-view-id=written_0] textarea'); field.value={encoded}; field.dispatchEvent(new Event('input',{{bubbles:true}})); document.querySelector('[data-view-id=submit] button').click()" )).await;
            }
            "note" => {
                cdp.evaluate(
                    browser_session,
                    "document.querySelector('[data-view-id=choices_0] input[value=retry]').click()",
                )
                .await;
                assert!(!ending.is_finished(), "selection alone must not submit");
                cdp.evaluate(
                    browser_session,
                    "document.querySelector('[data-view-id=submit] button').click()",
                )
                .await;
            }
            "several" => {
                cdp.wait_for(
                    browser_session,
                    "document.querySelector('[data-view-id=context_3] img')?.naturalWidth > 0",
                    "image blob rendered",
                )
                .await;
                assert_eq!(cdp.evaluate(browser_session, "document.querySelector('[data-view-id=context_3] img').alt === '图 A' && document.querySelector('[data-view-id=context_4]').textContent.includes('<b>plain</b>') && document.querySelector('[data-view-id=context_5]').textContent.includes('+after')").await, true);
                cdp.evaluate(browser_session, "document.querySelector('[data-view-id=choices_0] input[value=retry]').click(); document.querySelector('[data-view-id=submit] button').click()").await;
                cdp.wait_for(browser_session, "document.querySelector('#validation-error').textContent.includes('/context/answers/1')", "invalid submission remains open").await;
                assert!(!ending.is_finished());
                cdp.evaluate(browser_session, "for (const input of document.querySelectorAll('[data-view-id=choices_1] :is(input[type=checkbox],button[data-value])')) input.click(); document.querySelector('[data-view-id=submit] button').click()").await;
            }
            _ => {
                assert_eq!(
                    cdp.evaluate(
                        browser_session,
                        "document.querySelector('textarea') === null"
                    )
                    .await,
                    true
                );
                cdp.evaluate(
                    browser_session,
                    "document.querySelector('[data-view-id=cancel] button').click()",
                )
                .await;
            }
        }
        let outcome = timeout(STEP_TIMEOUT, ending)
            .await
            .unwrap_or_else(|_| panic!("question completed in mode {mode}"))
            .expect("question task")
            .expect("question outcome");
        let Outcome::Completed(done) = outcome else {
            panic!("the question did not complete: {outcome:?}");
        };
        assert_eq!(done.contract.name, "ask");
        let answer = |id: &str, selected: Value, text: Value| json!({"question_id": id, "selected": selected, "text": text});
        let chosen = |id: &str, label: &str| json!({"option_id": id, "label": label});
        let expected = match mode {
            "large" => json!({"cancelled": false, "answers": (0..8).map(|index| answer(
                &if index == 0 { "next".to_owned() } else { format!("question{index}") },
                json!([chosen("retry", "Option")]),
                Value::Null,
            )).collect::<Vec<_>>()}),
            "text-only" => {
                json!({"cancelled": false, "answers": [answer("next", json!([]), json!("Text only"))]})
            }
            "note" => {
                json!({"cancelled": false, "answers": [answer("next", json!([chosen("retry", "重试 <b>一次</b>")]), Value::Null)]})
            }
            "custom" => {
                json!({"cancelled": false, "answers": [answer("next", json!([]), json!("  我想试试另一种办法\n"))]})
            }
            "several" => json!({"cancelled": false, "answers": [
                answer("next", json!([chosen("retry", "重试 <b>一次</b>")]), Value::Null),
                answer("scope", json!([chosen("readme", "README"), chosen("subject", "Subject")]), Value::Null),
            ]}),
            _ => json!({"cancelled": true, "answers": []}),
        };
        assert_eq!(done.result, expected, "{mode}");
        assert!(
            !list_sessions()
                .expect("registry after answer")
                .iter()
                .any(|entry| entry.session_id == id)
        );
    }
}

// A host fixture consumes the public control connection. No production AFUI
// route is reintroduced to retain browser coverage of attention and isolation.
/// The virtual list draws only what is visible, reuses its row elements and
/// keeps the viewport still when rows are inserted above it. Layout is what is
/// under test, so it can only be checked in a real browser.
async fn check_virtual_list(cdp: &mut Cdp, browser_session: &str) {
    let page = format!(
        r#"<!doctype html><meta charset=utf-8><title>List</title>
<div id=vp style="height:300px;overflow:auto"><div id=ct></div></div>
<script>(function(){{
{kernel}
const vp = document.getElementById('vp');
const ct = document.getElementById('ct');
const ranges = [];
let created = 0;
const list = afui.list({{
  viewport: vp, content: ct, rowHeight: 20,
  create() {{ created += 1; const row = document.createElement('div'); row.style.left = '0'; row.style.right = '0'; return row; }},
  render(row, index) {{ row.textContent = 'row ' + index; }},
  onRange(first, count) {{ ranges.push([first, count]); }},
}});
list.setCount(100000);
window.__list = {{list, vp, ct, ranges, created: () => created}};
}})();</script>"#,
        kernel = agent_first_ui::page_kernel_source()
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("list fixture listener");
    let url = format!("http://{}/", listener.local_addr().expect("list address"));
    let router = Router::new().route(
        "/",
        get(move || {
            let page = page.clone();
            async move { Html(page) }
        }),
    );
    let _task = FixtureTask(tokio::spawn(async move {
        axum::serve(listener, router)
            .await
            .expect("serve list fixture");
    }));
    cdp.command(
        "Page.navigate",
        json!({ "url": url }),
        Some(browser_session),
    )
    .await;
    cdp.wait_for(
        browser_session,
        "!!window.__list && window.__list.ct.children.length > 0",
        "draw the first rows of the list",
    )
    .await;
    let drawn = cdp
        .evaluate(browser_session, "window.__list.ct.children.length")
        .await;
    assert!(drawn.as_u64().expect("row count") < 300, "{drawn}");

    // Every drawn row sits at the position its text names.
    let consistent = r#"(() => {
        const {ct} = window.__list;
        return [...ct.children].every(row => {
            const match = /translateY\(([0-9.e+]+)px\)/.exec(row.style.transform);
            return !!match && row.textContent === 'row ' + Number(match[1]) / 20;
        });
    })()"#;
    cdp.evaluate(browser_session, "window.__list.vp.scrollTop = 1000000")
        .await;
    cdp.wait_for(
        browser_session,
        "window.__list.list.first() === 50000 && [...window.__list.ct.children].some(row => row.textContent === 'row 50000')",
        "draw the rows around the middle",
    )
    .await;
    assert_eq!(cdp.evaluate(browser_session, consistent).await, true);

    // Scrolling reuses elements instead of creating new ones.
    let created = cdp
        .evaluate(
            browser_session,
            r#"(async () => {
        const {vp} = window.__list;
        for (let step = 0; step < 40; step += 1) {
            vp.scrollTop = 20 * (1000 + step * 2371);
            await new Promise(resolve => requestAnimationFrame(resolve));
        }
        return {created: window.__list.created(), drawn: window.__list.ct.children.length};
    })()"#,
        )
        .await;
    assert!(
        created["created"].as_u64().expect("created") < 300,
        "{created}"
    );
    assert!(created["drawn"].as_u64().expect("drawn") < 300, "{created}");
    cdp.wait_for(browser_session, consistent, "settle on a consistent window")
        .await;

    // Rows inserted above the view do not move what the person is reading.
    cdp.evaluate(browser_session, "window.__list.vp.scrollTop = 20 * 5000")
        .await;
    cdp.wait_for(
        browser_session,
        "window.__list.list.first() === 5000 && [...window.__list.ct.children].some(row => row.textContent === 'row 5000')",
        "settle at row 5000",
    )
    .await;
    let after = cdp
        .evaluate(
            browser_session,
            r#"(() => {
        const {list, ct} = window.__list;
        list.setCount(100010, {from: 0, to: 10});
        const first = list.first();
        const top = [...ct.children].find(row => row.style.transform === 'translateY(' + first * 20 + 'px)');
        return {first, text: top && top.textContent};
    })()"#,
        )
        .await;
    assert_eq!(after["first"], 5010, "{after}");
    assert_eq!(after["text"], "row 5010", "{after}");

    // The range the list asks data for covers what is visible.
    cdp.wait_for(
        browser_session,
        r#"(() => {
        const {list, ranges} = window.__list;
        const last = ranges[ranges.length - 1];
        const first = list.first();
        return !!last && last[0] <= first && last[0] + last[1] >= first + 15;
    })()"#,
        "report a range that covers the visible rows",
    )
    .await;
}

async fn fixture_host(control_url: String) -> (String, FixtureTask) {
    use agent_first_ui::runtime_client::{UiControlClient, UiControlServerState, UiControlState};
    use agent_first_ui::{UiSessionIsolation, session_mount_url};
    use axum::{
        body::{Body, to_bytes},
        response::IntoResponse,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("host fixture listener");
    let url = format!(
        "http://{}/",
        listener.local_addr().expect("host fixture address")
    );
    let host_url = url.clone();
    // The fixture is a host: it holds the control connection and shows the
    // page its own small HTTP surface, which only this fixture's script reads.
    let control = UiControlClient::connect(&control_url, "fixture-host").expect("control client");
    let app = Router::new().fallback(move |request: axum::extract::Request| {
        let control_url = control_url.clone();
        let host_url = host_url.clone();
        let control = control.clone();
        async move {
            let path = request.uri().path().trim_start_matches('/').to_owned();
            if path.is_empty() {
                return ([(header::CONTENT_SECURITY_POLICY, "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; frame-src http:; frame-ancestors 'none'")], Html(include_str!("fixtures/host/page.html"))).into_response();
            }
            if path == "host.js" { return ([(header::CONTENT_TYPE, "text/javascript")], include_str!("fixtures/host/host.js")).into_response(); }
            let backend = url::Url::parse(&control_url).expect("control URL");
            let host = url::Url::parse(&host_url).expect("host URL");
            if path == "sessions" {
                let page = match control.server().map(|view| view.state) {
                    Some(UiControlServerState::Expiring { .. }) => "expiring",
                    Some(UiControlServerState::Unattended) => "unattended",
                    _ => "live",
                };
                let sessions: Vec<Value> = control.sessions().iter().map(|session| {
                    let mut surface = json!({
                        "session_id": session.session_id,
                        "provider_slug": session.provider_slug,
                        "state": match session.state {
                            UiControlState::Live => "live",
                            UiControlState::Expiring { .. } => "expiring",
                            UiControlState::Dead => "dead",
                        },
                    });
                    if let Some(mount) = &session.mount {
                        let mounted = session_mount_url(&backend, UiSessionIsolation::Opaque, &mount.mount_secret, mount.mount_port).expect("mount URL");
                        surface["proxy_url_secret"] = json!(host.join(mounted.path()).expect("fixture mount URL").as_str());
                    }
                    surface
                }).collect();
                return axum::Json(json!({ "sessions": sessions, "page": { "state": page } })).into_response();
            }
            if path == "attention" {
                let body = to_bytes(request.into_body(), 65536).await.expect("bounded fixture host request");
                let named: Value = serde_json::from_slice(&body).expect("attention body");
                let ids: Vec<String> = named["sessions"].as_array().expect("session list").iter().filter_map(|id| id.as_str().map(str::to_owned)).collect();
                control.attend(&ids).await.expect("attend");
                return axum::http::StatusCode::NO_CONTENT.into_response();
            }
            if let Some(id) = path.strip_prefix("sessions/").and_then(|rest| rest.strip_suffix("/reopen")) {
                return match control.reopen(id).await {
                    Ok(_) => axum::http::StatusCode::NO_CONTENT.into_response(),
                    Err(_) => axum::http::StatusCode::NOT_FOUND.into_response(),
                };
            }
            if !path.starts_with("s/") {
                return axum::http::StatusCode::NOT_FOUND.into_response();
            }
            let method = request.method().clone();
            let body = to_bytes(request.into_body(), 65536).await.expect("bounded fixture host request");
            let target = backend.join(&format!("/{path}")).expect("mount target").to_string();
            let response = reqwest::Client::builder().no_proxy().build().expect("fixture HTTP client")
                .request(method, target).header("content-type", "application/json").body(body)
                .send().await.expect("host control request");
            let status = response.status();
            let headers = response.headers().clone();
            let mut reply = (status, Body::from(response.bytes().await.expect("control response"))).into_response();
            let backend_origin = backend.origin().ascii_serialization();
            let host_origin = host.origin().ascii_serialization();
            for (name, value) in &headers {
                if name == header::CONTENT_LENGTH || name == header::TRANSFER_ENCODING { continue; }
                let value = if name == header::CONTENT_SECURITY_POLICY {
                    axum::http::HeaderValue::from_str(&value.to_str().expect("fixture CSP").replace(&backend_origin, &host_origin)).expect("mapped fixture CSP")
                } else { value.clone() };
                reply.headers_mut().append(name.clone(), value);
            }
            reply
        }
    });
    let task = FixtureTask(tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("fixture host server");
    }));
    (url, task)
}

#[tokio::test]
#[ignore = "a real browser is selected and isolated by scripts/test.sh browser"]
async fn headless_browser_smoke() {
    let browser_binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().expect("browser profile");
    // Chrome says why it will not start on stderr and nowhere else. Keep it in
    // a file beside the profile so a start failure carries its own cause.
    let stderr_path = profile.path().join("chrome-stderr.log");
    let stderr_file = std::fs::File::create(&stderr_path).expect("Chrome stderr file");
    let chrome_stderr = || {
        let text = std::fs::read_to_string(&stderr_path).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(40)..].join("\n")
    };
    let mut browser = Command::new(browser_binary)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--remote-debugging-address=127.0.0.1",
            "--remote-debugging-port=0",
            "--window-size=360,640",
        ])
        .arg(format!("--user-data-dir={}", profile.path().display()))
        .arg("about:blank")
        .stdout(Stdio::null())
        .stderr(stderr_file)
        .kill_on_drop(true)
        .spawn()
        .expect("start fixture Chrome");
    let deadline = Instant::now() + BROWSER_START_TIMEOUT;
    let control = loop {
        if let Ok(control) = std::fs::read_to_string(profile.path().join("DevToolsActivePort")) {
            break control;
        }
        if let Some(status) = browser.try_wait().expect("Chrome status") {
            panic!(
                "Chrome exited before CDP was ready ({status}); its stderr:\n{}",
                chrome_stderr()
            );
        }
        assert!(
            Instant::now() < deadline,
            "Chrome did not start CDP within {BROWSER_START_TIMEOUT:?}; its stderr:\n{}",
            chrome_stderr()
        );
        sleep(Duration::from_millis(50)).await;
    };
    let mut lines = control.lines();
    let port: u16 = lines
        .next()
        .expect("CDP port")
        .parse()
        .expect("numeric CDP port");
    let browser_path = lines.next().expect("CDP browser path");
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("CDP TCP");
    let (socket, _) = client_async(format!("ws://127.0.0.1:{port}{browser_path}"), stream)
        .await
        .expect("CDP WebSocket");
    let mut cdp = Cdp { socket, next_id: 0 };
    let target = cdp
        .command("Target.createTarget", json!({ "url": "about:blank" }), None)
        .await;
    let target_id = target["targetId"]
        .as_str()
        .expect("shell target")
        .to_owned();
    let attached = cdp
        .command(
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
            None,
        )
        .await;
    let session = attached["sessionId"]
        .as_str()
        .expect("CDP session")
        .to_owned();
    cdp.command("Page.enable", json!({}), Some(&session)).await;
    cdp.command("Runtime.enable", json!({}), Some(&session))
        .await;
    // Observe the fixture resource without reaching into a sandboxed frame or
    // depending on whether Chrome puts that frame in a separate process.
    cdp.command(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": r#"
        addEventListener('message', event => {
            const frame = document.querySelector('.card iframe');
            if (frame && event.source === frame.contentWindow &&
                event.data === 'fixture-resource-loaded') {
                document.body.dataset.browserSmokeReady = 'true';
            }
        });
    "# }),
        Some(&session),
    )
    .await;
    cdp.command(
        "Emulation.setDeviceMetricsOverride",
        json!({
            "width": 360, "height": 640, "deviceScaleFactor": 1, "mobile": true,
        }),
        Some(&session),
    )
    .await;
    cdp.command(
        "Target.activateTarget",
        json!({ "targetId": target_id }),
        None,
    )
    .await;

    #[cfg(feature = "cli")]
    check_standard_questions(&mut cdp, &session).await;
    check_virtual_list(&mut cdp, &session).await;

    let provider = UiSession::<()>::new("inspector", "browser_check")
        .expect("neutral provider")
        .with_subject("sample")
        .serve(
            Router::new()
                .route("/", get(|| async {
                    Html("<!doctype html><meta charset=utf-8><title>Inspector</title><body><h1>Inspector</h1><script src=fixture.js></script>")
                }))
                .route("/fixture.js", get(|| async {
                    ([(header::CONTENT_TYPE, "application/javascript")], "parent.postMessage('fixture-resource-loaded', '*');")
                })),
            UiUrlDelivery::new(UiExpiry::Never),
        )
        .await
        .expect("serve neutral provider");
    let blocked_requests = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&blocked_requests);
    let forbidden = Router::new().route(
        "/blocked.js",
        get(move || {
            let count = Arc::clone(&count);
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                (
                    [(header::CONTENT_TYPE, "application/javascript")],
                    "globalThis.forbiddenResourceRan = true;",
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("forbidden resource listener");
    let forbidden_url = format!(
        "http://{}/blocked.js",
        listener.local_addr().expect("forbidden resource address")
    );
    let _forbidden_task = FixtureTask(tokio::spawn(async move {
        axum::serve(listener, forbidden)
            .await
            .expect("serve forbidden resource fixture");
    }));
    // The fixture host polls controls without renewing hidden-view attention.
    // Only server wall time decides when the view expires.
    let served = SessionServer::new("127.0.0.1:0".parse().expect("loopback"))
        .with_resolver(
            agent_first_ui::SessionResolver::default()
                .with_external(std::sync::Arc::new(agent_first_ui::transport::TcpDialer)),
        )
        .with_attention_policy(
            UiAttentionPolicy::default()
                .with_idle_timeout(Duration::from_secs(1))
                .with_grace_period(Duration::from_secs(3)),
        )
        .bind()
        .await
        .expect("serve shell");
    let access_url = served.access_url().to_owned();
    let _shell_task = FixtureTask(tokio::spawn(async move {
        served
            .run(std::future::pending::<()>())
            .await
            .expect("shell server");
    }));
    let (host_url, _host_task) = fixture_host(access_url).await;
    cdp.command("Page.navigate", json!({ "url": host_url }), Some(&session))
        .await;
    cdp.wait_for(&session,
        "document.querySelector('.card .provider')?.textContent === 'inspector' && !!document.querySelector('.card iframe') && document.body.dataset.browserSmokeReady === 'true'",
        "mount the provider iframe and execute its own resource").await;
    let viewport = cdp
        .evaluate(
            &session,
            r#"(() => {
        const frame = document.querySelector('.card iframe');
        const box = frame.getBoundingClientRect();
        return {width: innerWidth, scrollWidth: document.documentElement.scrollWidth,
            frameWidth: box.width, sandbox: frame.getAttribute('sandbox')};
    })()"#,
        )
        .await;
    assert_eq!(viewport["width"], 360, "{viewport}");
    assert!(
        viewport["scrollWidth"].as_f64().expect("scroll width") <= 361.0,
        "{viewport}"
    );
    assert!(
        viewport["frameWidth"].as_f64().expect("frame width") > 0.0,
        "{viewport}"
    );
    assert_eq!(
        viewport["sandbox"],
        "allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox"
    );
    let frame_url = cdp
        .evaluate(&session, "document.querySelector('.card iframe').src")
        .await;
    let old_frame_url = frame_url.as_str().expect("mounted frame URL").to_owned();

    let blocked = cdp
        .evaluate(
            &session,
            &format!(
                r#"new Promise(resolve => {{
        const source = {};
        document.addEventListener('securitypolicyviolation', event => {{
            if (event.blockedURI === source || event.blockedURI === new URL(source).origin) {{
                resolve(event.effectiveDirective);
            }}
        }});
        const script = document.createElement('script');
        script.src = source;
        document.head.append(script);
    }})"#,
                serde_json::to_string(&forbidden_url).expect("fixture URL JSON")
            ),
        )
        .await;
    assert!(
        blocked
            .as_str()
            .expect("CSP violation")
            .starts_with("script-src"),
        "{blocked}"
    );
    assert_eq!(
        blocked_requests.load(Ordering::SeqCst),
        0,
        "CSP refuses the request before it reaches another origin"
    );
    assert_eq!(
        cdp.evaluate(&session, "typeof globalThis.forbiddenResourceRan")
            .await,
        "undefined"
    );

    // Switching to another actual target makes this page hidden. Its polling
    // remains stock, while its visibility check stops attention heartbeats.
    let away = cdp
        .command("Target.createTarget", json!({ "url": "about:blank" }), None)
        .await;
    cdp.command(
        "Target.activateTarget",
        json!({ "targetId": away["targetId"] }),
        None,
    )
    .await;
    cdp.wait_for(
        &session,
        "document.visibilityState === 'hidden'",
        "leave the shell tab",
    )
    .await;
    cdp.wait_for(
        &session,
        r#"(() => {
        const notice = document.querySelector('#page-notice');
        return notice?.dataset.state === 'expiring' && !notice.hidden &&
            !!notice.textContent.trim() && !!document.querySelector('.card iframe');
    })()"#,
        "show its idle warning while the frame is still mounted",
    )
    .await;
    cdp.wait_for(&session,
        "document.querySelector('#page-notice')?.dataset.state === 'unattended' && !document.querySelector('#page-notice').hidden && document.querySelectorAll('iframe').length === 0",
        "remove every iframe after expiry").await;
    cdp.command(
        "Target.activateTarget",
        json!({ "targetId": target_id }),
        None,
    )
    .await;
    cdp.wait_for(&session, "document.visibilityState === 'visible' && document.querySelectorAll('iframe').length === 0", "keep lapsed views empty on return").await;
    assert_eq!(
        reqwest::get(&old_frame_url)
            .await
            .expect("expired mount response")
            .status(),
        404
    );
    cdp.command("Page.reload", json!({}), Some(&session)).await;
    cdp.wait_for(&session,
        "document.querySelector('.card [data-act=reopen]') && !document.querySelector('.card [data-act=reopen]').hidden && document.querySelectorAll('iframe').length === 0",
        "reload the original entry without reviving lapsed mounts").await;
    cdp.evaluate(
        &session,
        "document.querySelector('.card [data-act=reopen]').click()",
    )
    .await;
    cdp.wait_for(
        &session,
        "document.querySelectorAll('iframe').length === 1",
        "reopen the card explicitly",
    )
    .await;
    assert_ne!(
        cdp.evaluate(&session, "document.querySelector('.card iframe').src")
            .await,
        old_frame_url,
        "Reopen must mint a new mount"
    );
    assert!(
        agent_first_ui::list_sessions()
            .expect("registry remains live")
            .iter()
            .any(|entry| entry.session_id == provider.metadata().session_id.as_str())
    );

    cdp.command("Browser.close", json!({}), None).await;
    let status = timeout(STEP_TIMEOUT, browser.wait())
        .await
        .expect("Chrome closes")
        .expect("Chrome exit status");
    assert!(status.success(), "fixture Chrome exits cleanly: {status}");
}
