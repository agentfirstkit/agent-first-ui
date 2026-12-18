#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/launch.rs"]
mod launch;

#[path = "support/browser_config.rs"]
mod browser_config;

#[path = "support/conformance.rs"]
mod conformance;

#[path = "support/catalog_examples_browser.rs"]
mod catalog_examples;

#[path = "support/owned_child.rs"]
mod owned_child;

#[path = "support/script_host.rs"]
mod script_host;

use std::io::{BufRead, Read};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use agent_first_ui::{
    UiFrontend, UiPage, UiPagePolicy, UiPageScript, UiSession, UiUrlDelivery, page_kernel_source,
};
use axum::{Router, http::header, response::Html, routing::get};
use futures_util::{SinkExt, StreamExt};
use owned_child::{OwnedChild, SpawnOwned};
use serde_json::{Value, json};
use tokio::{
    net::TcpStream,
    time::{Instant, sleep, timeout},
};
use ws::{Message, WebSocketStream, client_async};

#[path = "support/ws.rs"]
mod ws;

fn afui_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_afui"));
    // Each child selects its own configuration or isolated home.
    command.env_remove(agent_first_ui::LAUNCH_FILE_ENV);
    command
}

struct Cdp {
    socket: WebSocketStream<TcpStream>,
    next_id: u64,
    events: Vec<Value>,
}

impl Cdp {
    async fn command(&mut self, method: &str, params: Value, session: Option<&str>) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let mut request = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            request["sessionId"] = json!(session);
        }
        self.socket
            .send(Message::Text(request.to_string()))
            .await
            .unwrap();
        timeout(Duration::from_secs(30), async {
            loop {
                let message = self.socket.next().await.unwrap().unwrap();
                if let Message::Text(text) = message {
                    let response: Value = serde_json::from_str(&text).unwrap();
                    if response["id"] == id {
                        assert!(response.get("error").is_none(), "{method}: {response}");
                        return response["result"].clone();
                    }
                    if response.get("method").is_some() {
                        self.events.push(response);
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("CDP command {method} timed out"))
    }

    async fn evaluate(&mut self, session: &str, expression: &str) -> Value {
        let result = self
            .command(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true, "awaitPromise": true}),
                Some(session),
            )
            .await;
        assert!(
            result.get("exceptionDetails").is_none(),
            "{}: {result}",
            expression.chars().take(240).collect::<String>()
        );
        result["result"]["value"].clone()
    }
}

async fn check_theme_preview(cdp: &mut Cdp) {
    use agent_first_ui::{
        page_base_style_source,
        theme::{ColorInputs, ColorPins, Rgb, Rgba, Scheme, resolve_colors},
    };
    use base64::{Engine, engine::general_purpose::STANDARD};

    let target = cdp
        .command("Target.createTarget", json!({"url":"about:blank"}), None)
        .await;
    let attached = cdp
        .command(
            "Target.attachToTarget",
            json!({"targetId":target["targetId"],"flatten":true}),
            None,
        )
        .await;
    let session = attached["sessionId"].as_str().unwrap();
    let frame_tree = cdp
        .command("Page.getFrameTree", json!({}), Some(session))
        .await;
    let html = include_str!("support/theme_preview.html")
        .replace("/* AFUI baseline */", page_base_style_source());
    cdp.command(
        "Page.setDocumentContent",
        json!({"frameId":frame_tree["frameTree"]["frame"]["id"],"html":html}),
        Some(session),
    )
    .await;
    cdp.command(
        "Emulation.setDeviceMetricsOverride",
        json!({"width":1180,"height":850,"deviceScaleFactor":1,"mobile":false}),
        Some(session),
    )
    .await;

    let output = std::env::var_os("AFUI_TEST_THEME_SCREENSHOT_DIR").map(std::path::PathBuf::from);
    for (scheme, name) in [(Scheme::Light, "light"), (Scheme::Dark, "dark")] {
        cdp.command(
            "Emulation.setEmulatedMedia",
            json!({"features":[{"name":"prefers-color-scheme","value":name}]}),
            Some(session),
        )
        .await;
        cdp.evaluate(
            session,
            "document.querySelector('#palettes').replaceChildren()",
        )
        .await;

        for (label, inputs) in [
            ("Default", ColorInputs::default()),
            (
                "Low chroma",
                ColorInputs {
                    neutral: Rgb(128, 128, 128),
                    accent: Rgb(120, 132, 124),
                    info: Rgb(119, 126, 135),
                    warn: Rgb(143, 132, 117),
                    danger: Rgb(143, 121, 127),
                    ok: Rgb(116, 133, 120),
                },
            ),
            (
                "High chroma",
                ColorInputs {
                    neutral: Rgb(108, 112, 116),
                    accent: Rgb(0, 95, 255),
                    info: Rgb(0, 204, 255),
                    warn: Rgb(255, 233, 0),
                    danger: Rgb(255, 0, 89),
                    ok: Rgb(15, 229, 78),
                },
            ),
        ] {
            let colors = resolve_colors(&inputs, &ColorPins::default(), scheme);
            assert!(
                colors.diagnostics.is_empty(),
                "{scheme:?} {label}: {:?}",
                colors.diagnostics
            );
            // The default column inherits the shipped CSS. Other columns get
            // the same resolved tokens an authored page can apply.
            let tokens = if label == "Default" {
                json!({})
            } else {
                json!(colors.css_tokens())
            };
            let actual = cdp.evaluate(
                session,
                &format!(
                    r#"(() => {{
                        const article = document.querySelector('template').content.firstElementChild.cloneNode(true);
                        article.querySelector('h2').textContent = {label};
                        for (const [name, value] of Object.entries({tokens})) article.style.setProperty(name, value);
                        document.querySelector('#palettes').append(article);
                        const rgba = color => {{
                            const [r, g, b, alpha = 1] = color.match(/[\d.]+/g).map(Number);
                            return [r, g, b, Math.round(alpha * 255)];
                        }};
                        const read = (selector, property) => rgba(getComputedStyle(article.querySelector(selector))[property]);
                        return {{
                            warn: read('button', 'backgroundColor'),
                            onWarn: read('button', 'color'),
                            warnInk: read('.notice strong', 'color'),
                            warnBg: read('.notice', 'backgroundColor'),
                            panel: read('.panel', 'backgroundColor'),
                            panelStrong: read('input', 'backgroundColor'),
                            line: read('th', 'borderBottomColor'),
                            lineStrong: read('input', 'borderTopColor'),
                            states: [...article.querySelectorAll('td[data-state]:first-child')].map(td => rgba(getComputedStyle(td).backgroundColor))
                        }};
                    }})()"#,
                    label = json!(label),
                ),
            ).await;
            let rgb = |role: &str| {
                let Rgb(r, g, b) = colors.opaque[role];
                [r, g, b, 255]
            };
            let overlay = |role: &str| {
                let Rgba(r, g, b, a) = colors.overlays[role];
                [r, g, b, a]
            };
            assert_eq!(
                actual,
                json!({
                    "warn": rgb("warn"),
                    "onWarn": rgb("on-warn"),
                    "warnInk": rgb("warn-ink"),
                    "warnBg": rgb("warn-bg"),
                    "panel": rgb("panel"),
                    "panelStrong": rgb("panel-strong"),
                    "line": rgb("line"),
                    "lineStrong": rgb("line-strong"),
                    "states": (["fill", "fill-strong", "accent-fill", "accent-fill-strong"].map(overlay)),
                }),
                "{scheme:?} {label}"
            );
        }

        // Keyboard focus is visible alongside the simulated pointer and selection states.
        cdp.command(
            "Input.dispatchKeyEvent",
            json!({"type":"keyDown","key":"Tab","code":"Tab","windowsVirtualKeyCode":9}),
            Some(session),
        )
        .await;
        cdp.command(
            "Input.dispatchKeyEvent",
            json!({"type":"keyUp","key":"Tab","code":"Tab","windowsVirtualKeyCode":9}),
            Some(session),
        )
        .await;
        if let Some(output) = &output {
            std::fs::create_dir_all(output).unwrap();
            let capture = cdp
                .command(
                    "Page.captureScreenshot",
                    json!({"format":"png"}),
                    Some(session),
                )
                .await;
            let png = STANDARD.decode(capture["data"].as_str().unwrap()).unwrap();
            std::fs::write(output.join(format!("theme-{name}.png")), png).unwrap();
        }
    }
    cdp.command(
        "Target.closeTarget",
        json!({"targetId":target["targetId"]}),
        None,
    )
    .await;
}

fn renderer_script() -> String {
    test_renderer_source(json!({}))
}

#[cfg(feature = "cli")]
#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn renderer_in_afui_session() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let deadline = Instant::now() + Duration::from_secs(60);
    let control = loop {
        if let Some(text) = read_devtools_control(profile.path()) {
            break text;
        }
        assert!(
            browser.try_wait().unwrap().is_none(),
            "Chrome exited before CDP startup"
        );
        assert!(Instant::now() < deadline, "Chrome did not start CDP");
        sleep(Duration::from_millis(50)).await;
    };
    let mut lines = control.lines();
    let port: u16 = lines.next().unwrap().parse().unwrap();
    let path = lines.next().unwrap();
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (socket, _) = client_async(format!("ws://127.0.0.1:{port}{path}"), stream)
        .await
        .unwrap();
    let mut cdp = Cdp {
        socket,
        next_id: 0,
        events: Vec::new(),
    };
    check_theme_preview(&mut cdp).await;
    let target = cdp
        .command("Target.createTarget", json!({"url":"about:blank"}), None)
        .await;
    let attached = cdp
        .command(
            "Target.attachToTarget",
            json!({"targetId":target["targetId"],"flatten":true}),
            None,
        )
        .await;
    let session = attached["sessionId"].as_str().unwrap().to_owned();
    cdp.command("Page.enable", json!({}), Some(&session)).await;
    cdp.command("Runtime.enable", json!({}), Some(&session))
        .await;
    cdp.command("Page.addScriptToEvaluateOnNewDocument", json!({"source": "window.__consoleErrors=[];window.__cspViolations=[];const originalConsoleError=console.error.bind(console);console.error=(...args)=>{window.__consoleErrors.push(args.map(String).join(' '));originalConsoleError(...args)};addEventListener('error',e=>window.__consoleErrors.push(e.message));addEventListener('unhandledrejection',e=>window.__consoleErrors.push(String(e.reason)));addEventListener('securitypolicyviolation',e=>window.__cspViolations.push(e.effectiveDirective+': '+e.blockedURI));"}), Some(&session)).await;

    let frontend = UiFrontend::builtin(
        "inspector",
        "view_validation",
        agent_first_ui::UiVersion::new(1, 0),
    );
    let html = UiPage::builder(&frontend)
        .entry("templates/page.html.j2")
        .fallback(include_str!("../src/view/page.html"))
        .requires_elements(&["app"])
        .runtime_marker("<!-- afui:trusted-runtime -->")
        .runtime(Some(
            "<script src=\"runtime.js\"></script><script src=\"renderer.js\"></script>".to_owned(),
        ))
        .render(&json!({
            "title": "Inspector",
            "has_app_icon": false,
            "has_style_override": false,
        }))
        .unwrap();
    let bundle = renderer_script();
    let theme = include_str!("../src/view/page.css").to_owned();
    let kernel = page_kernel_source().to_owned();
    let router = Router::new()
        .route(
            "/",
            get(move || {
                let html = html.clone();
                async move { Html(html) }
            }),
        )
        .route(
            "/renderer.js",
            get(move || {
                let bundle = bundle.clone();
                async move { ([(header::CONTENT_TYPE, "text/javascript")], bundle) }
            }),
        )
        .route(
            "/runtime.js",
            get(move || {
                let kernel = kernel.clone();
                async move { ([(header::CONTENT_TYPE, "text/javascript")], kernel) }
            }),
        );
    let router = router.route(
        "/style.css",
        get(move || {
            let theme = theme.clone();
            async move { ([(header::CONTENT_TYPE, "text/css")], theme) }
        }),
    );
    let policy = UiPagePolicy::new(UiPageScript::SameOrigin).allow_runtime();
    let (session_builder, runtime) = UiSession::<()>::new("inspector", "view_validation")
        .unwrap()
        .with_security_policy(policy.into_security_policy())
        .with_runtime_options(agent_first_ui::UiRuntimeOptions {
            gated: true,
            ..agent_first_ui::UiRuntimeOptions::default()
        })
        .unwrap();
    let ask = agent_first_ui::template::COMMAND_TEMPLATES
        .preset("ask")
        .unwrap();
    let data = json!({"questions":[{
        "id": "choice",
        "question": "Renderer validation text",
        "options": [{"id": "one", "label": "<img src=x onerror=alert(1)>", "recommended": true}],
    }]});
    let messages = ask.render(data.clone()).unwrap().messages;
    let active = session_builder
        .serve(router, UiUrlDelivery::new(agent_first_ui::UiExpiry::Never))
        .await
        .unwrap();
    let url = active.access_url().to_owned();
    let (action_sender, action_receiver) = tokio::sync::oneshot::channel();
    let (server_ask, server_data) = (ask.clone(), data.clone());
    let server = tokio::spawn(async move {
        loop {
            let call = match runtime.recv().await.unwrap().unwrap() {
                agent_first_ui::UiIncoming::Request(call) => call,
                // A viewer that starts from nothing is handed the rendered
                // messages whole, ahead of anything else it hears.
                agent_first_ui::UiIncoming::ParticipantRestarted { participant_id }
                | agent_first_ui::UiIncoming::ParticipantFellBehind { participant_id } => {
                    runtime
                        .start_participant(
                            &participant_id,
                            &json!({"replace": {"revision": 0, "edits": 0, "messages": messages}}),
                        )
                        .unwrap();
                    continue;
                }
                agent_first_ui::UiIncoming::Message(_)
                | agent_first_ui::UiIncoming::ParticipantRefused(_) => continue,
            };
            let action = call.payload::<Value>().unwrap().clone();
            if let Err(refusal) = server_ask.check_submission(&server_data, &action) {
                call.fail(agent_first_ui::UiFailure::new(
                    "submit_invalid",
                    refusal.message,
                ))
                .unwrap();
                continue;
            }
            call.finish(&json!({})).unwrap();
            let _ = action_sender.send(action);
            break;
        }
    });
    cdp.command("Page.navigate", json!({"url":url}), Some(&session))
        .await;
    let rendered = timeout(Duration::from_secs(20), async {
        loop {
            let result = cdp.evaluate(&session, "document.querySelector('view-surface')?.textContent.includes('Renderer validation text') && !!document.querySelector('view-surface view-basic-button button')").await;
            if result == true { break; }
            sleep(Duration::from_millis(100)).await;
        }
    }).await;
    assert!(rendered.is_ok(), "view renderer did not place text and button in DOM; observed {}", cdp.evaluate(&session, "JSON.stringify({html:document.body.innerHTML.slice(0,5000),afui:typeof afui,errors:window.__consoleErrors,csp:window.__cspViolations})").await);
    let initial = cdp.evaluate(&session, "JSON.stringify({literal:document.querySelector('view-surface')?.textContent.includes('<img src=x onerror=alert(1)>'),images:document.querySelectorAll('view-surface img').length,checked:document.querySelectorAll('view-surface input:checked').length})").await;
    assert_eq!(
        initial,
        json!("{\"literal\":true,\"images\":0,\"checked\":0}")
    );
    cdp.command(
        "Emulation.setEmulatedMedia",
        json!({"features":[{"name":"prefers-color-scheme","value":"dark"}]}),
        Some(&session),
    )
    .await;
    let dark = cdp.evaluate(&session, "(() => { const root=getComputedStyle(document.documentElement); const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const option=visit(document).find(node=>node.classList?.contains('view-option-text')&&node.textContent.includes('<img src=x onerror=alert(1)>')); const label=option?.closest('label'); return JSON.stringify({dark:matchMedia('(prefers-color-scheme: dark)').matches,page:root.getPropertyValue('--afui-page').trim(),ink:root.getPropertyValue('--afui-ink').trim(),background:getComputedStyle(document.body).backgroundColor,option:getComputedStyle(option).color,label:getComputedStyle(label).color}); })()").await;
    use agent_first_ui::theme::{ColorInputs, ColorPins, Rgb, Scheme, resolve_colors};
    let defaults = resolve_colors(&ColorInputs::default(), &ColorPins::default(), Scheme::Dark);
    let page = defaults.surfaces.page;
    let ink = defaults.opaque["ink"];
    let css_rgb = |Rgb(r, g, b)| format!("rgb({r}, {g}, {b})");
    let actual: serde_json::Value = serde_json::from_str(dark.as_str().unwrap()).unwrap();
    assert_eq!(
        actual,
        json!({
            "dark": true,
            "page": page.to_string(),
            "ink": ink.to_string(),
            "background": css_rgb(page),
            "option": css_rgb(ink),
            "label": css_rgb(ink),
        }),
        "AFUI dark page and ChoicePicker: {dark}"
    );
    let contrast = cdp.evaluate(&session, "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const option=visit(document).find(node=>node.classList?.contains('view-option-text')&&node.textContent.includes('<img src=x onerror=alert(1)>')); const luminance=color=>{const channels=color.match(/[\\d.]+/g).slice(0,3).map(Number).map(value=>{const s=value/255;return s<=0.04045?s/12.92:((s+0.055)/1.055)**2.4});return channels[0]*0.2126+channels[1]*0.7152+channels[2]*0.0722}; const a=luminance(getComputedStyle(option).color), b=luminance(getComputedStyle(document.body).backgroundColor); return (Math.max(a,b)+0.05)/(Math.min(a,b)+0.05); })()").await;
    assert!(
        contrast.as_f64().unwrap() >= 7.0,
        "dark ChoicePicker contrast: {contrast}"
    );
    cdp.command(
        "Emulation.setEmulatedMedia",
        json!({"features":[]}),
        Some(&session),
    )
    .await;
    for (name, page, ink, accent, panel, line) in [
        (
            "light", "#ffffff", "#202124", "#1457c5", "#f7f8fc", "#dfe3ea",
        ),
        (
            "dark", "#181a1b", "#f1f3f4", "#91b7ff", "#252932", "#394150",
        ),
    ] {
        cdp.evaluate(
            &session,
            &format!("document.documentElement.style.setProperty('--afui-page','{page}');document.documentElement.style.setProperty('--afui-ink','{ink}');document.documentElement.style.setProperty('--afui-accent','{accent}');document.documentElement.style.setProperty('--afui-panel','{panel}');document.documentElement.style.setProperty('--afui-line-strong','{line}');getComputedStyle(document.body).backgroundColor"),
        )
        .await;
        let background = cdp
            .evaluate(&session, "getComputedStyle(document.body).backgroundColor")
            .await;
        assert_eq!(
            background,
            json!(if name == "light" {
                "rgb(255, 255, 255)"
            } else {
                "rgb(24, 26, 27)"
            })
        );
        assert_eq!(
            cdp.evaluate(
                &session,
                "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const nodes=visit(document); const title=nodes.find(node=>node.textContent.trim()==='Renderer validation text'); const option=nodes.find(node=>node.classList?.contains('view-option-text')&&node.textContent.includes('<img src=x onerror=alert(1)>')); return JSON.stringify({ink:getComputedStyle(document.body).color,titleInk:title&&getComputedStyle(title).color,optionInk:option&&getComputedStyle(option).color,accent:getComputedStyle(document.documentElement).getPropertyValue('--afui-accent').trim()}); })()",
            )
            .await,
            json!(format!(
                "{{\"ink\":\"{}\",\"titleInk\":\"{}\",\"optionInk\":\"{}\",\"accent\":\"{accent}\"}}",
                if name == "light" {
                    "rgb(32, 33, 36)"
                } else {
                    "rgb(241, 243, 244)"
                },
                if name == "light" { "rgb(32, 33, 36)" } else { "rgb(241, 243, 244)" },
                if name == "light" { "rgb(32, 33, 36)" } else { "rgb(241, 243, 244)" }
            ))
        );
        assert_eq!(
            cdp.evaluate(
                &session,
                "JSON.stringify({surface:getComputedStyle(document.documentElement).getPropertyValue('--afui-panel').trim(),onSurface:getComputedStyle(document.documentElement).getPropertyValue('--afui-ink').trim(),primary:getComputedStyle(document.documentElement).getPropertyValue('--afui-accent').trim(),border:getComputedStyle(document.documentElement).getPropertyValue('--afui-line-strong').trim()})",
            )
            .await,
            json!(format!(
                "{{\"surface\":\"{panel}\",\"onSurface\":\"{ink}\",\"primary\":\"{accent}\",\"border\":\"{line}\"}}"
            )),
            "View palette should follow the active AFUI theme ({name})"
        );
    }
    cdp.command(
        "Emulation.setDeviceMetricsOverride",
        json!({"width":390,"height":844,"deviceScaleFactor":1,"mobile":true}),
        Some(&session),
    )
    .await;
    let overflow = cdp
        .evaluate(
            &session,
            "document.documentElement.scrollWidth > document.documentElement.clientWidth",
        )
        .await;
    assert_eq!(
        overflow, false,
        "390px layout must not overflow horizontally"
    );
    cdp.command(
        "Emulation.clearDeviceMetricsOverride",
        json!({}),
        Some(&session),
    )
    .await;
    cdp.evaluate(
        &session,
        "afui.setTheme({'--afui-page':'#ffffff','--afui-ink':'#202124','--afui-accent':'#1457c5','--afui-on-accent':'#fffefe','--afui-accent-ink':'#14377c','--afui-accent-fill':'#14377c20'})",
    )
    .await;
    let theme = cdp
        .evaluate(
            &session,
            "(() => { const role = name => getComputedStyle(document.documentElement).getPropertyValue(name).trim(); return JSON.stringify({page:getComputedStyle(document.body).backgroundColor,ink:getComputedStyle(document.body).color,accent:role('--afui-accent'),onAccent:role('--afui-on-accent'),accentInk:role('--afui-accent-ink'),accentFill:role('--afui-accent-fill')}); })()",
        )
        .await;
    assert_eq!(
        theme,
        json!(
            "{\"page\":\"rgb(255, 255, 255)\",\"ink\":\"rgb(32, 33, 36)\",\"accent\":\"#1457c5\",\"onAccent\":\"#fffefe\",\"accentInk\":\"#14377c\",\"accentFill\":\"#14377c20\"}"
        )
    );
    let input = cdp.evaluate(&session, "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const field=visit(document).find(node=>node.tagName==='TEXTAREA'||(node.tagName==='INPUT'&&node.type==='text')); if(!field)return false; field.value='reconnect-preserved'; field.dispatchEvent(new Event('input',{bubbles:true,composed:true})); return true; })()").await;
    assert_eq!(input, true, "the ask surface should expose a text field");
    cdp.command("Network.enable", json!({}), Some(&session))
        .await;
    cdp.command(
        "Network.emulateNetworkConditions",
        json!({"offline":true,"latency":0,"downloadThroughput":-1,"uploadThroughput":-1}),
        Some(&session),
    )
    .await;
    sleep(Duration::from_millis(500)).await;
    cdp.command(
        "Network.emulateNetworkConditions",
        json!({"offline":false,"latency":0,"downloadThroughput":-1,"uploadThroughput":-1}),
        Some(&session),
    )
    .await;
    let restored = timeout(Duration::from_secs(10), async {
        loop {
            let value = cdp
                .evaluate(
                    &session,
                    "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); return visit(document).find(node=>node.tagName==='TEXTAREA'||(node.tagName==='INPUT'&&node.type==='text'))?.value; })()",
                )
                .await;
            if value == "reconnect-preserved" {
                break value;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert_eq!(restored.unwrap(), json!("reconnect-preserved"));
    cdp.evaluate(&session, "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const field=visit(document).find(node=>node.tagName==='TEXTAREA'||(node.tagName==='INPUT'&&node.type==='text')); field.value=''; field.dispatchEvent(new Event('input',{bubbles:true,composed:true})); document.querySelectorAll('view-surface view-basic-button button')[1].click(); })()").await;
    let validation_visible = timeout(Duration::from_secs(10), async {
        loop {
            if cdp.evaluate(&session, "document.querySelector('#validation-error')?.textContent.includes('/context/answers/0')").await == true { break true; }
            sleep(Duration::from_millis(100)).await;
        }
    }).await;
    assert!(
        validation_visible.unwrap(),
        "invalid submit should leave the ask page open with a reason"
    );
    cdp.evaluate(&session, "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const field=visit(document).find(node=>node.tagName==='TEXTAREA'||(node.tagName==='INPUT'&&node.type==='text')); field.value='reconnect-preserved'; field.dispatchEvent(new Event('input',{bubbles:true,composed:true})); document.querySelectorAll('view-surface view-basic-button button')[1].click(); })()").await;
    let action = timeout(Duration::from_secs(10), action_receiver)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        action["name"], "submit",
        "provider received action: {action}"
    );
    assert_eq!(
        action["source_component_id"], "submit",
        "provider received action: {action}"
    );
    let observations = cdp.evaluate(&session, "JSON.stringify({console: window.__consoleErrors || [], csp: window.__cspViolations || []})").await;
    if let Some(path) = std::env::var_os("VIEW_BROWSER_OBSERVATIONS") {
        std::fs::write(path, observations.as_str().unwrap_or("{}")).unwrap();
    }
    server.abort();
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn cli_uses_trusted_provider_frontend_override() {
    let binary = browser_config::browser_binary();
    let workspace = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    InstalledFrontend::new(workspace.path(), "afui", "show", agent_first_ui::UiVersion::new(1, 0))
        .with_frontend_id("gallery-override")
        .with_file(
            "templates/page.html.j2",
            "<!doctype html><html><head><meta charset=\"utf-8\"><title>AFUI local override</title><link rel=\"stylesheet\" href=\"__afui/base.css\"><link rel=\"stylesheet\" href=\"style.css\"></head><body><main id=\"app\"></main><!-- afui:trusted-runtime --></body></html>",
        )
        .with_file(
            "style.css",
            "body { background: rgb(12, 34, 56); color: rgb(23, 45, 67); }",
        )
        .install()
        .unwrap()
        .trust_in(config.path())
        .unwrap();

    let mut browser = start_browser(&binary, profile.path());
    let request = json!({
        "messages": [
            {"update_components":{"components":[
                {"id":"root","component":"Section","title":"Content","children":["copy","done"]},
                {"id":"copy","component":"Text","text":"Trusted frontend override","variant":"body"},
                {"id":"done","component":"Button","label":"Done","action":{"event":{"name":"done","context":{}}}}
            ]}},{"update_view":{"content":["root"]}}
        ]
    });
    let mut cli = afui_command()
        .args([
            "show",
            "view",
            "--data",
            &request.to_string(),
            "--mode",
            "link",
        ])
        .current_dir(workspace.path())
        .env(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(config.path()),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_owned()
        .unwrap();
    let mut cli_stderr = cli.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufRead::lines(std::io::BufReader::new(&mut cli_stderr)) {
            let Ok(line) = line else { break };
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(url) = find_http_url(&value) {
                let frontend_id = value.pointer("/progress/frontend_id").cloned();
                let _ = ready_sender.send((url, frontend_id));
                return;
            }
        }
    });

    let (mut cdp, session) = connect_browser(&mut browser, profile.path()).await;
    let (url, frontend_id) = ready_receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("afui should emit ready after resolving its frontend");
    cdp.command("Page.navigate", json!({"url":url}), Some(&session))
        .await;
    let visible = timeout(Duration::from_secs(20), async {
        loop {
            if cdp
                .evaluate(
                    &session,
                    "document.title==='AFUI local override' && document.querySelector('view-surface')?.textContent.includes('Trusted frontend override')",
                )
                .await
                == true
            {
                break true;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or(false);
    let colors = if visible {
        cdp.evaluate(
            &session,
            "JSON.stringify({background:getComputedStyle(document.body).backgroundColor,color:getComputedStyle(document.body).color})",
        )
        .await
    } else {
        Value::Null
    };
    let _ = cli.kill();
    let _ = cli.wait();
    shutdown_browser(&mut cdp, &mut browser).await;

    assert_eq!(
        frontend_id.as_ref().and_then(Value::as_str),
        Some("gallery-override")
    );
    assert!(visible, "AFUI frontend page override did not render");
    assert_eq!(
        colors,
        json!("{\"background\":\"rgb(12, 34, 56)\",\"color\":\"rgb(23, 45, 67)\"}")
    );
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn cli_show_returns_the_exact_completed_action() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let mut cli = cli_show_child();
    let mut cli_stderr = cli.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufRead::lines(std::io::BufReader::new(&mut cli_stderr)) {
            let Ok(line) = line else { break };
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(url) = find_http_url(&value) {
                let _ = ready_sender.send(url);
                return;
            }
        }
    });

    let deadline = Instant::now() + Duration::from_secs(60);
    let control = loop {
        if let Some(text) = read_devtools_control(profile.path()) {
            break text;
        }
        assert!(
            browser.try_wait().unwrap().is_none(),
            "Chrome exited before CDP startup"
        );
        assert!(Instant::now() < deadline, "Chrome did not start CDP");
        sleep(Duration::from_millis(50)).await;
    };
    let mut lines = control.lines();
    let port: u16 = lines.next().unwrap().parse().unwrap();
    let path = lines.next().unwrap();
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (socket, _) = client_async(format!("ws://127.0.0.1:{port}{path}"), stream)
        .await
        .unwrap();
    let mut cdp = Cdp {
        socket,
        next_id: 0,
        events: Vec::new(),
    };
    let target = cdp
        .command("Target.createTarget", json!({"url":"about:blank"}), None)
        .await;
    let attached = cdp
        .command(
            "Target.attachToTarget",
            json!({"targetId":target["targetId"],"flatten":true}),
            None,
        )
        .await;
    let session = attached["sessionId"].as_str().unwrap().to_owned();
    cdp.command("Page.enable", json!({}), Some(&session)).await;
    cdp.command("Runtime.enable", json!({}), Some(&session))
        .await;

    let url = ready_receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("afui show should emit a ready event with its link");
    cdp.command("Page.navigate", json!({"url":url}), Some(&session))
        .await;
    let rendered = timeout(Duration::from_secs(20), async {
        loop {
            if cdp.evaluate(&session, "document.querySelector('view-surface')?.textContent.includes('CLI integration')").await == true { break; }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert!(
        rendered.is_ok(),
        "CLI show page should render: {}",
        cdp.evaluate(&session, "JSON.stringify({url:location.href,state:document.readyState,body:document.body?.innerHTML,errors:window.__consoleErrors||[],csp:window.__cspViolations||[]})").await
    );
    let filled = cdp.evaluate(&session, "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const field=visit(document).find(node=>node.tagName==='TEXTAREA'||(node.tagName==='INPUT'&&node.type==='text')); if(!field)return false; field.value='from chromium'; field.dispatchEvent(new Event('input',{bubbles:true,composed:true})); return true; })()").await;
    assert_eq!(
        filled, true,
        "show page should expose the configured text field"
    );
    cdp.command("Network.enable", json!({}), Some(&session))
        .await;
    for offline in [true, false] {
        cdp.command(
            "Network.emulateNetworkConditions",
            json!({"offline":offline,"latency":0,"downloadThroughput":-1,"uploadThroughput":-1}),
            Some(&session),
        )
        .await;
        sleep(Duration::from_millis(500)).await;
    }
    let preserved = cdp.evaluate(&session, "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); return visit(document).find(node=>node.tagName==='TEXTAREA'||(node.tagName==='INPUT'&&node.type==='text'))?.value; })()").await;
    assert_eq!(
        preserved,
        json!("from chromium"),
        "input must survive a reconnect"
    );
    cdp.evaluate(&session, "(() => { const button=document.querySelector('[data-view-id=submit] button'); button.click(); button.click(); })()")
        .await;
    let mut stdout_pipe = cli.stdout.take().unwrap();
    let status = tokio::task::spawn_blocking(move || cli.wait().unwrap())
        .await
        .unwrap();
    let mut stdout = String::new();
    stdout_pipe.read_to_string(&mut stdout).unwrap();
    assert_eq!(
        status.code(),
        Some(0),
        "CLI exited with {status}; output={stdout}"
    );
    let result: Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(
        result,
        json!({"kind":"result","result":{"code":"show_completed","contract":{"name":"view","version":"1.0"},"action":{"name":"submit","source_component_id":"submit","context":{"note":"from chromium"}},"result":{"note":"from chromium"}},"trace":{}})
    );
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn cli_show_cancel_returns_the_exact_cancelled_action() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let mut cli = start_afui(json!({
        "messages": [
            {"update_components":{"components":[
                {"id":"root","component":"Section","title":"Content","children":["label","cancel"]},
                {"id":"label","component":"Text","text":"Cancel this form"},
                {"id":"cancel","component":"Button","label":"Cancel","action":{"event":{"name":"cancel","context":{"reason":"user"}}}}
            ]}},{"update_view":{"content":["root"]}}
        ]
    }));
    let mut stderr = cli.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufRead::lines(std::io::BufReader::new(&mut stderr)) {
            let Ok(line) = line else { break };
            if let Ok(value) = serde_json::from_str::<Value>(&line)
                && let Some(url) = find_http_url(&value)
            {
                let _ = ready_sender.send(url);
                return;
            }
        }
    });
    let (mut cdp, session) = connect_browser(&mut browser, profile.path()).await;
    let url = ready_receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("show emits a link");
    cdp.command("Page.navigate", json!({"url":url}), Some(&session))
        .await;
    timeout(Duration::from_secs(15), async {
        loop {
            if cdp.evaluate(&session, "document.querySelector('view-surface')?.textContent.includes('Cancel this form')").await == true { break; }
            sleep(Duration::from_millis(100)).await;
        }
    }).await.expect("cancel form renders");
    assert_eq!(
        cdp.evaluate(
            &session,
            "document.querySelector('view-surface view-basic-button button')?.click(); true"
        )
        .await,
        true
    );
    let mut stdout_pipe = cli.stdout.take().unwrap();
    let status = tokio::task::spawn_blocking(move || cli.wait().unwrap())
        .await
        .unwrap();
    let mut stdout = String::new();
    stdout_pipe.read_to_string(&mut stdout).unwrap();
    assert_eq!(status.code(), Some(0));
    assert_eq!(
        serde_json::from_str::<Value>(stdout.trim()).unwrap(),
        json!({"kind":"result","result":{"code":"show_completed","contract":{"name":"view","version":"1.0"},"action":{"name":"cancel","source_component_id":"cancel","context":{"reason":"user"}},"result":{"reason":"user"}},"trace":{}})
    );
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn cli_show_session_is_listed_and_external_close_returns_no_action() {
    let profile = tempfile::tempdir().unwrap();
    let request = json!({
        "messages": [
            {"update_components":{"components":[{"id":"root","component":"Text","text":"Session close fixture"}]}},{"update_view":{"content":["root"]}}
        ]
    });
    let encoded = request.to_string();
    let mut cli = afui_command()
        .args(["show", "view", "--data", &encoded, "--mode", "hosted"])
        .env("HOME", profile.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_owned()
        .unwrap();
    let mut stderr = cli.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufRead::lines(std::io::BufReader::new(&mut stderr)) {
            let Ok(line) = line else { break };
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(session_id) = find_string_field(&value, "session_id") {
                let _ = ready_sender.send(session_id);
                return;
            }
        }
    });
    let session_id = ready_receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("hosted delivery emits its id");
    let listed = afui_command()
        .args(["host", "list", "--output", "json"])
        .env("HOME", profile.path())
        .output()
        .unwrap();
    assert!(
        listed.status.success(),
        "session list failed: {}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let listed_text = String::from_utf8(listed.stdout).unwrap();
    assert!(
        listed_text
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .any(|event| find_string_field(&event, "session_id").as_deref() == Some(&session_id)),
        "session {session_id} missing from registry: {listed_text}"
    );
    let closed = afui_command()
        .args(["session", "close", &session_id, "--output", "json"])
        .env("HOME", profile.path())
        .output()
        .unwrap();
    assert!(
        closed.status.success(),
        "external session close failed: {}",
        String::from_utf8_lossy(&closed.stderr)
    );
    let status = timeout(Duration::from_secs(15), async {
        loop {
            if let Some(status) = cli.try_wait().unwrap() {
                break status;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("external close ends the Provider");
    assert_eq!(status.code(), Some(0));
    let mut stdout = String::new();
    cli.stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(stdout.trim()).unwrap(),
        json!({"kind":"result","result":{"code":"show_closed"},"trace":{}})
    );
}

#[tokio::test]
async fn invalid_surface_batches_fail_cli_before_delivery_without_echoing_values() {
    for (case, code, update) in [
        (
            "unknown_component",
            "view_component_unknown",
            json!({"components":[{"id":"root","component":"SecretUnknownComponent","privateText":"NEVER_ECHO_COMPONENT"}]}),
        ),
        (
            "missing_required_property",
            "view_property_missing",
            json!({"components":[{"id":"root","component":"Text"}]}),
        ),
        (
            "missing_child",
            "dangling_component_reference",
            json!({"components":[{"id":"root","component":"Section","title":"Content","children":["absent"]}]}),
        ),
        (
            "cycle",
            "cyclic_component_reference",
            json!({"components":[{"id":"root","component":"Section","title":"Content","children":["root"]}]}),
        ),
    ] {
        let request = json!({
            "messages":[
                {"update_data_model":{"value":{}}},
                {"update_components":update}
            ]
        });
        let mut child = start_afui(request);
        let status = timeout(Duration::from_secs(10), async {
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{case}: CLI stayed open after renderer error"));
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .all(|line| find_http_url(&line).is_none())
        );
        assert_eq!(status.code(), Some(1), "{case}: {stdout}{stderr}");
        assert!(stderr.contains(code), "{case}: {stderr}");
        assert!(!stderr.contains("NEVER_ECHO_COMPONENT"), "{case}: {stderr}");
        assert!(!stderr.contains("ROOT_SECRET"), "{case}: {stderr}");
        assert!(stdout.is_empty(), "{case}: unexpected stdout {stdout}");
    }
}

fn cli_show_child() -> OwnedChild {
    start_afui(json!({
        "messages": [
            {"update_components":{"components":[
                {"id":"form","component":"Form","primary_action":"submit","children":["intro","note","ignored"]},
                {"id":"intro","component":"Text","text":"CLI integration"},
                {"id":"note","component":"TextInput","label":"Note","value":{"@path":"/note"}},
                {"id":"submit","component":"Button","label":"Submit","action":{"event":{"name":"submit","context":{"note":{"@path":"/note"}}}}},
                {"id":"ignored","component":"Button","label":"No-op","action":{"event":{"name":"noop","context":{}}}}
            ]}},
            {"update_data_model":{"value":{"note":""}}},
            {"update_view":{"content":["form"]}}
        ]
    }))
}

fn start_afui(request_json: Value) -> OwnedChild {
    start_afui_command("view", request_json)
}

fn start_afui_command(template: &str, request_json: Value) -> OwnedChild {
    let request = request_json.to_string();
    afui_command()
        .args(["show", template, "--data", &request, "--mode", "link"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_owned()
        .unwrap()
}

fn start_browser(binary: &str, profile: &std::path::Path) -> OwnedChild {
    let stderr = std::fs::File::create(profile.join("chrome.log")).unwrap();
    Command::new(binary)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--remote-debugging-address=127.0.0.1",
            "--remote-debugging-port=0",
            "--window-size=1280,900",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("about:blank")
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn_owned()
        .unwrap()
}

async fn connect_browser(browser: &mut OwnedChild, profile: &std::path::Path) -> (Cdp, String) {
    let deadline = Instant::now() + Duration::from_secs(60);
    let control = loop {
        if let Some(text) = read_devtools_control(profile) {
            break text;
        }
        assert!(
            browser.try_wait().unwrap().is_none(),
            "Chrome exited before CDP startup"
        );
        assert!(Instant::now() < deadline, "Chrome did not start CDP");
        sleep(Duration::from_millis(50)).await;
    };
    let mut lines = control.lines();
    let port: u16 = lines.next().unwrap().parse().unwrap();
    let path = lines.next().unwrap();
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (socket, _) = client_async(format!("ws://127.0.0.1:{port}{path}"), stream)
        .await
        .unwrap();
    let mut cdp = Cdp {
        socket,
        next_id: 0,
        events: Vec::new(),
    };
    let target = cdp
        .command("Target.createTarget", json!({"url":"about:blank"}), None)
        .await;
    let attached = cdp
        .command(
            "Target.attachToTarget",
            json!({"targetId":target["targetId"],"flatten":true}),
            None,
        )
        .await;
    let session = attached["sessionId"].as_str().unwrap().to_owned();
    cdp.command("Page.enable", json!({}), Some(&session)).await;
    cdp.command("Runtime.enable", json!({}), Some(&session))
        .await;
    (cdp, session)
}

fn read_devtools_control(profile: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(profile.join("DevToolsActivePort")).ok()?;
    let mut lines = text.lines();
    lines.next()?.parse::<u16>().ok()?;
    lines.next()?;
    Some(text)
}

/// A browser a test starts must not outlive that test, also when an assertion
/// panics before the test's own shutdown. An orphaned headless browser keeps
/// running with its profile and sockets, and any wake lock a page took keeps
/// the machine's display awake.
#[test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
fn a_failing_test_does_not_leave_its_browser_running() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let profile_path = profile.path().to_owned();
    let (port_sender, port_receiver) = mpsc::sync_channel(1);
    let failed = std::thread::spawn(move || {
        let _browser = start_browser(&binary, &profile_path);
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let control = loop {
            if let Some(text) = read_devtools_control(&profile_path) {
                break text;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Chrome did not start CDP"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        let port: u16 = control.lines().next().unwrap().parse().unwrap();
        port_sender.send(port).unwrap();
        panic!("an assertion fails while the browser is running");
    })
    .join();
    assert!(failed.is_err(), "the fixture test must fail");
    let port = port_receiver
        .recv()
        .expect("the browser started before the failure");
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    assert!(
        std::net::TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err(),
        "the browser behind DevTools port {port} outlived the test that started it"
    );
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn component_gallery_renders_every_catalog_component() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let mut request: Value =
        serde_json::from_str(include_str!("fixtures/view/component-gallery.json")).unwrap();
    request["assets"]["gallery-image"] = json!(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/view/gallery-image.png")
    );
    let mut cli = start_afui(request);
    let mut cli_stderr = cli.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    let (error_sender, error_receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut sent_ready = false;
        for line in BufRead::lines(std::io::BufReader::new(&mut cli_stderr)) {
            let Ok(line) = line else { break };
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if !sent_ready && let Some(url) = find_http_url(&value) {
                let _ = ready_sender.send(url);
                sent_ready = true;
            }
            if line.contains("view_message_invalid") || line.contains("view_page_failed") {
                let _ = error_sender.send(line);
            }
        }
    });
    let (mut cdp, session) = connect_browser(&mut browser, profile.path()).await;
    cdp.command(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({"source":"window.__galleryErrors=[];window.__cspViolations=[];addEventListener('securitypolicyviolation',event=>window.__cspViolations.push(event.effectiveDirective+': '+event.blockedURI));const originalConsoleError=console.error.bind(console);console.error=(...args)=>{window.__galleryErrors.push(args.map(String).join(' '));originalConsoleError(...args)};addEventListener('error',event=>window.__galleryErrors.push(event.message));addEventListener('unhandledrejection',event=>window.__galleryErrors.push(String(event.reason)));"}),
        Some(&session),
    )
    .await;
    let url = ready_receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("gallery show should emit a ready event");
    cdp.command("Page.navigate", json!({"url":url}), Some(&session))
        .await;
    // Every component of the catalog is drawn: the gallery holds each one at least once.
    let catalog: Value =
        serde_json::from_str(include_str!("../spec/afui-view-v1/catalog.json")).unwrap();
    let mut catalog_components: Vec<&str> = catalog["components"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    catalog_components.sort_unstable();
    let rendered = timeout(Duration::from_secs(20), async {
        loop {
            let result = cdp.evaluate(&session, "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const nodes=visit(document); return JSON.stringify({names:[...new Set(nodes.map(node=>node.dataset?.viewComponent).filter(Boolean))].sort(),image:nodes.find(node=>node.tagName==='IMG')?.naturalWidth||0,video:nodes.some(node=>node.tagName==='VIDEO'),audio:nodes.some(node=>node.tagName==='AUDIO')}); })()").await;
            if result.as_str().is_some_and(|value| {
                serde_json::from_str::<Value>(value)
                    .is_ok_and(|state| state["names"].as_array().is_some_and(|names| names.len() == catalog_components.len()))
            }) {
                break result;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    if rendered.is_err() {
        let observed = cdp
            .evaluate(
                &session,
                "JSON.stringify({body:document.body?.innerHTML,deep:[...document.querySelectorAll('*')].map(node=>node.localName),errors:window.__galleryErrors||[],validation:document.querySelector('#validation-error')?.textContent,csp:window.__cspViolations||[]})",
            )
            .await;
        panic!(
            "the component gallery should render: {observed}; provider={:?}",
            error_receiver.try_recv().ok()
        );
    }
    let rendered: Value = serde_json::from_str(rendered.unwrap().as_str().unwrap()).unwrap();
    assert_eq!(
        rendered,
        json!({"names":catalog_components,"image":240,"video":true,"audio":true}),
        "gallery component coverage and local image load"
    );
    assert_eq!(
        cdp.evaluate(
            &session,
            "[['title','h1'],['controls_heading','h2'],['form_title','h3']].map(([id, tag]) => document.querySelector('[data-view-id=' + id + '] ' + tag)?.textContent)"
        )
        .await,
        json!(["Component Studio", "Make it yours", "Quick preferences"])
    );
    assert_eq!(
        cdp.evaluate(
            &session,
            "Array.from(document.querySelectorAll('view-status-badge .view-badge'), badge => [badge.dataset.level, badge.querySelector('svg').getAttribute('data-view-icon')])"
        ).await,
        json!([["neutral", "more_horiz"], ["info", "info"], ["success", "check"], ["warning", "warning"], ["danger", "error"]])
    );
    assert_eq!(
        cdp.evaluate(
            &session,
            "Array.from(document.querySelectorAll('[data-view-id=release_statuses] tbody .view-badge'), badge => [badge.dataset.level, badge.textContent])"
        )
        .await,
        json!([["warning", "Queued"], ["success", "Accepted"]])
    );
    assert_eq!(
        cdp.evaluate(
            &session,
            "Array.from(document.querySelectorAll('view-callout'), node => [node.querySelector('svg').getAttribute('data-view-icon'), node.querySelector('strong').innerText, node.querySelector('p').innerText])"
        )
        .await,
        json!([["info", "Review window", "Changes received before Friday appear in this review."]])
    );
    assert_eq!(
        cdp.evaluate(
            &session,
            r#"(() => {
                const button = document.querySelector('[data-view-id=refresh_gallery] button');
                const icon = button.querySelector('view-icon');
                const box = button.getBoundingClientRect();
                const minimum = 2.75 * parseFloat(getComputedStyle(document.documentElement).fontSize);
                return [button.textContent, button.title, button.getAttribute('aria-label'),
                        icon.querySelector('svg').dataset.viewIcon, icon.getAttribute('aria-hidden'),
                        box.width >= minimum, box.height >= minimum];
            })()"#
        ).await,
        json!(["", "Refresh gallery", "Refresh gallery", "refresh", "true", true, true])
    );
    // A link opens outside the page, and a time that follows the clock is written from the real one.
    assert_eq!(
        cdp.evaluate(
            &session,
            "(() => { const a = document.querySelector('view-link a'); return [a.getAttribute('href'), a.rel, a.target, /^Checked [\\d,]+ days ago, running for [\\d,]+ days/.test(document.querySelector('[data-view-id=activity_updated]').textContent)].join('|'); })()"
        )
        .await,
        json!("https://example.com/activity-guide|noopener noreferrer|_blank|true")
    );
    assert_eq!(
        cdp.evaluate(
            &session,
            "(window.__cspViolations||[]).filter(item=>item.startsWith('media-src')).length"
        )
        .await,
        // Media from the session's own origin is admitted, so a local file
        // offered as an asset plays; nothing here names another origin.
        json!(0)
    );
    let screenshot = cdp
        .command(
            "Page.captureScreenshot",
            json!({"format":"png","captureBeyondViewport":true}),
            Some(&session),
        )
        .await;
    let screenshot_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/screenshots/component-gallery.png");
    std::fs::create_dir_all(screenshot_path.parent().unwrap()).unwrap();
    std::fs::write(
        screenshot_path,
        decode_base64(screenshot["data"].as_str().unwrap()),
    )
    .unwrap();
    assert_eq!(
        cdp.evaluate(
            &session,
            "(() => { const component = document.querySelector('[data-view-id=remove_archive]'); component.querySelector('button').click(); const dialog = component.querySelector('dialog'); return dialog.open && dialog.querySelector('h2').textContent === 'Clear archive?'; })()",
        )
        .await,
        json!(true)
    );
    save_screenshot(&mut cdp, &session, "component-gallery-confirmation.png").await;
    assert_eq!(
        cdp.evaluate(
            &session,
            "(() => { const dialog = document.querySelector('[data-view-id=remove_archive] dialog'); dialog.querySelector('.view-confirm-cancel').click(); return dialog.open; })()",
        )
        .await,
        json!(false)
    );
    cdp.command(
        "Emulation.setDeviceMetricsOverride",
        json!({"width":390,"height":844,"deviceScaleFactor":1,"mobile":true}),
        Some(&session),
    )
    .await;
    assert_eq!(
        cdp.evaluate(
            &session,
            "document.documentElement.scrollWidth > document.documentElement.clientWidth",
        )
        .await,
        false,
        "390px component gallery must not overflow horizontally"
    );
    cdp.command(
        "Emulation.clearDeviceMetricsOverride",
        json!({}),
        Some(&session),
    )
    .await;
    let _ = cli.kill();
    let _ = cli.wait();
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn cli_show_loads_local_asset_and_blocks_external_image() {
    let binary = browser_config::browser_binary();
    let fixture = tempfile::tempdir().unwrap();
    let image_path = fixture.path().join("one-pixel.png");
    std::fs::write(
        &image_path,
        decode_base64("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/XioAAAAASUVORK5CYII="),
    )
    .unwrap();
    let mut browser = start_browser(&binary, fixture.path());
    let request_json = json!({
        "messages": [
            {"update_data_model":{"value":{}}},
            {"update_components":{"components":[
                {"id":"root","component":"Section","title":"Content","children":["local","remote","done"]},
                {"id":"local","component":"Image","url":"asset:logo","description":"Local image"},
                {"id":"remote","component":"Image","url":"https://example.invalid/should-not-load.png","description":"Remote image"},
                {"id":"done","component":"Button","label":"Done","action":{"event":{"name":"done","context":{}}}}
            ]}},{"update_view":{"content":["root"]}}
        ],
        "assets":{"logo":image_path}
    });
    let mut cli = start_afui(request_json);
    let mut cli_stderr = cli.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufRead::lines(std::io::BufReader::new(&mut cli_stderr)) {
            let Ok(line) = line else { break };
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(url) = find_http_url(&value) {
                let _ = ready_sender.send(url);
                return;
            }
        }
    });
    let (mut cdp, session) = connect_browser(&mut browser, fixture.path()).await;
    cdp.command(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({"source":"window.__csp=[];addEventListener('securitypolicyviolation',e=>window.__csp.push(e.blockedURI))"}),
        Some(&session),
    )
    .await;
    cdp.command("Network.enable", json!({}), Some(&session))
        .await;
    let url = ready_receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("afui show should emit its link");
    cdp.command("Page.navigate", json!({"url":url}), Some(&session))
        .await;
    timeout(Duration::from_secs(20), async {
        loop {
            let state = cdp.evaluate(&session, "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const images=visit(document).filter(node=>node.tagName==='IMG'); return JSON.stringify({loaded:images.some(image=>image.naturalWidth===1),body:document.body.innerHTML,csp:window.__csp}); })()").await;
            if state.as_str().is_some_and(|text| text.contains("\"loaded\":true")) { break state; }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("local image should load");
    let state: Value = serde_json::from_str(
        cdp.evaluate(&session, "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const images=visit(document).filter(node=>node.tagName==='IMG'); return JSON.stringify({loaded:images.some(image=>image.naturalWidth===1),body:document.body.innerHTML,csp:window.__csp}); })()")
            .await
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(state["loaded"], true);
    let external_request_ids: Vec<_> = cdp
        .events
        .iter()
        .filter(|event| event["method"] == "Network.requestWillBeSent")
        .filter(|event| {
            event["params"]["request"]["url"]
                .as_str()
                .is_some_and(|url| url.starts_with("https://example.invalid/"))
        })
        .filter_map(|event| event["params"]["requestId"].as_str())
        .collect();
    assert!(
        !external_request_ids.is_empty(),
        "test fixture did not reach the image policy"
    );
    for request_id in external_request_ids {
        assert!(
            cdp.events.iter().any(|event| {
                event["method"] == "Network.loadingFailed"
                    && event["params"]["requestId"] == request_id
                    && event["params"]["blockedReason"] == "csp"
            }),
            "CSP must block external media before a response is received"
        );
        assert!(!cdp.events.iter().any(|event| {
            event["params"]["requestId"] == request_id
                && (event["method"] == "Network.responseReceived"
                    || event["method"] == "Network.loadingFinished")
        }));
    }
    assert!(
        !state["body"]
            .as_str()
            .unwrap()
            .contains(image_path.to_str().unwrap())
    );
    let result_button = cdp
        .evaluate(
            &session,
            "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); return [...document.querySelectorAll('view-surface view-basic-button button')].map(button=>button.textContent.trim()).includes('Done'); })()",
        )
        .await;
    assert_eq!(result_button, true);
    cdp.evaluate(
        &session,
        "document.querySelector('view-surface view-basic-button button').click()",
    )
    .await;
    let mut stdout_pipe = cli.stdout.take().unwrap();
    let status = tokio::task::spawn_blocking(move || cli.wait().unwrap())
        .await
        .unwrap();
    let mut stdout = String::new();
    stdout_pipe.read_to_string(&mut stdout).unwrap();
    assert_eq!(status.code(), Some(0), "CLI failed: {stdout}");
    assert_eq!(
        serde_json::from_str::<Value>(stdout.trim()).unwrap(),
        json!({"kind":"result","result":{"code":"show_completed","contract":{"name":"view","version":"1.0"},"action":{"name":"done","source_component_id":"done","context":{}},"result":{}},"trace":{}})
    );
    shutdown_browser(&mut cdp, &mut browser).await;
}

/// A video plays from a local file: its source is an `asset:` reference bound
/// from the data model, its poster a literal one, and both resolve to the same
/// byte offers in the renderer — one reference, one check.
#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn cli_show_plays_a_local_video_through_a_bound_asset() {
    let binary = browser_config::browser_binary();
    let fixture = tempfile::tempdir().unwrap();
    // One 16x16 VP8 frame of red.
    let video_path = fixture.path().join("clip.webm");
    std::fs::write(&video_path, decode_base64("GkXfo59ChoEBQveBAULygQRC84EIQoKEd2VibUKHgQJChYECGFOAZwEAAAAAAAISEU2bdLpNu4tTq4QVSalmU6yBoU27i1OrhBZUrmtTrIHYTbuMU6uEElTDZ1OsggE0TbuMU6uEHFO7a1OsggH87AEAAAAAAABZAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAVSalmsirXsYMPQkBNgI1MYXZmNjMuMTYuMTAwV0GNTGF2ZjYzLjE2LjEwMESJiEBpAAAAAAAAFlSua9euAQAAAAAAAE7XgQFzxYijVSiO64mQA5yBACK1nIN1bmSIgQCGhVZfVlA4g4EBI+ODhAvrwgDgkLCBELqBEJqBAlWwhFW5gQFV7oEA7AEAAAAAAAACAAASVMNn/HNzoGPAgGfImkWjh0VOQ09ERVJEh41MYXZmNjMuMTYuMTAwc3PWY8CLY8WIo1UojuuJkANnyKFFo4dFTkNPREVSRIeUTGF2YzYzLjI0LjEwMCBsaWJ2cHhnyKFFo4hEVVJBVElPTkSHkzAwOjAwOjAwLjIwMDAwMDAwMAAfQ7Z1wueBAKO9gQAAgPACAJ0BKhAAEAAARwiFhYiFhIgCAgJ1qgP4A/oCDU0YAP79bvP/45k3MMT/jm3/8WE8DijI//FRABxTu2uRu4+zgQC3iveBAfGCAbXwgQM=")).unwrap();
    let poster_path = fixture.path().join("poster.png");
    std::fs::write(
        &poster_path,
        decode_base64("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/XioAAAAASUVORK5CYII="),
    )
    .unwrap();
    let mut browser = start_browser(&binary, fixture.path());
    let request_json = json!({
        "messages": [
            {"update_data_model":{"value":{"clip":"asset:clip","missing":"asset:nothing"}}},
            {"update_components":{"components":[
                {"id":"root","component":"Section","title":"Clip","children":["video","missing","done"]},
                {"id":"missing","component":"Image","url":{"@path":"/missing"},"description":"Undeclared"},
                {"id":"video","component":"Video","url":{"@path":"/clip"},"poster":"asset:poster"},
                {"id":"done","component":"Button","label":"Done","action":{"event":{"name":"done","context":{}}}}
            ]}},{"update_view":{"content":["root"]}}
        ],
        "assets":{"clip":video_path,"poster":poster_path}
    });
    let mut cli = start_afui(request_json);
    let mut cli_stderr = cli.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufRead::lines(std::io::BufReader::new(&mut cli_stderr)) {
            let Ok(line) = line else { break };
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(url) = find_http_url(&value) {
                let _ = ready_sender.send(url);
                return;
            }
        }
    });
    let (mut cdp, session) = connect_browser(&mut browser, fixture.path()).await;
    let url = ready_receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("afui show should emit its link");
    cdp.command("Page.navigate", json!({"url":url}), Some(&session))
        .await;
    let probe = "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const video=visit(document).find(node=>node.tagName==='VIDEO'); const image=visit(document).find(node=>node.tagName==='IMG'); return JSON.stringify(video ? {src:video.getAttribute('src'),poster:video.getAttribute('poster'),width:video.videoWidth,ready:video.readyState,error:video.error&&video.error.code,undeclared:image&&image.getAttribute('src')} : null); })()";
    let mut last = Value::Null;
    let loaded = timeout(Duration::from_secs(20), async {
        loop {
            let state = cdp.evaluate(&session, probe).await;
            if let Some(text) = state.as_str()
                && let Ok(value) = serde_json::from_str::<Value>(text)
            {
                if value["width"] == 16 {
                    break value;
                }
                last = value;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    let state =
        loaded.unwrap_or_else(|_| panic!("the local video should load its first frame: {last}"));
    for address in ["src", "poster"] {
        assert!(
            state[address].as_str().unwrap().contains("/__afui/bytes/"),
            "{state}"
        );
    }
    assert_ne!(state["poster"], state["src"]);
    // A name the session's assets do not have loads nothing.
    assert_eq!(state["undeclared"], "", "{state}");
    assert!(state["ready"].as_u64().unwrap() >= 2, "{state}");
    let _ = cli.kill();
    let _ = cli.wait();
    shutdown_browser(&mut cdp, &mut browser).await;
}

async fn shutdown_browser(cdp: &mut Cdp, browser: &mut OwnedChild) {
    cdp.next_id += 1;
    let request = json!({"id":cdp.next_id,"method":"Browser.close"});
    let _ = cdp.socket.send(Message::Text(request.to_string())).await;
    sleep(Duration::from_millis(250)).await;
    if browser.try_wait().unwrap().is_none() {
        browser.kill().unwrap();
    }
    let _ = browser.wait();
}

fn find_http_url(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if text.starts_with("http://") || text.starts_with("https://") => {
            Some(text.clone())
        }
        Value::Array(values) => values.iter().find_map(find_http_url),
        Value::Object(values) => values.values().find_map(find_http_url),
        _ => None,
    }
}

fn find_string_field(value: &Value, field: &str) -> Option<String> {
    match value {
        Value::Object(values) => values
            .get(field)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                values
                    .values()
                    .find_map(|value| find_string_field(value, field))
            }),
        Value::Array(values) => values
            .iter()
            .find_map(|value| find_string_field(value, field)),
        _ => None,
    }
}

fn decode_base64(encoded: &str) -> Vec<u8> {
    let mut output = Vec::with_capacity(encoded.len() * 3 / 4);
    let mut accumulator = 0_u32;
    let mut bits = 0_u8;
    for byte in encoded.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => continue,
        };
        accumulator = (accumulator << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((accumulator >> bits) as u8);
        }
    }
    output
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn keyboard_completes_text_choice_and_action() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let mut cli = start_afui(json!({"messages":[
        {"update_data_model":{"value":{}}},
        {"update_components":{"components":[
            {"id":"root","component":"Section","title":"Content","children":["fields","choice","submit"]},
            {"id":"fields","component":"List","children":{"each":{"@path":"/items"},"component":"field"}},
            {"id":"field","component":"Item","children":["name_field"]},
            {"id":"name_field","component":"TextInput","label":"Name","value":{"@item":"/name"}},
            {"id":"choice","component":"ChoiceInput","label":"Pick","options":[{"label":"First","value":"first"},{"label":"Second","value":"second"}],"value":{"@path":"/choice"}},
            {"id":"submit","component":"Button","label":"Submit","@checks":[{"condition":{"@call":"required","args":{"value":{"@path":"/items/0/name"}}},"message":"Name required"}],"action":{"event":{"name":"submit","context":{"name":{"@path":"/items/0/name"},"choice":{"@path":"/choice"}}}}},
        ]}},{"update_view":{"content":["root"]}},
        {"update_data_model":{"value":{"items":[{"name":""}]}}}
    ]}));
    let stderr = cli.stderr.take().unwrap();
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufRead::lines(std::io::BufReader::new(stderr)).map_while(Result::ok) {
            if let Ok(value) = serde_json::from_str::<Value>(&line)
                && let Some(url) = find_http_url(&value)
            {
                let _ = sender.send(url);
                break;
            }
        }
    });
    let (mut cdp, session) = connect_browser(&mut browser, profile.path()).await;
    let url = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
    cdp.command("Page.navigate", json!({"url":url}), Some(&session))
        .await;
    timeout(Duration::from_secs(20), async {
        loop {
            if cdp
                .evaluate(
                    &session,
                    "document.documentElement.dataset.rendererReady === 'true'",
                )
                .await
                == true
            {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        cdp.evaluate(
            &session,
            "document.querySelector('view-basic-button button').disabled"
        )
        .await,
        true
    );
    assert_eq!(
        cdp.evaluate(
            &session,
            "document.querySelector('view-basic-button [role=alert]').textContent"
        )
        .await,
        json!("Name required")
    );
    let mut focus = Vec::new();
    for (key, code, virtual_key) in [
        ("Tab", "Tab", 9),
        ("Tab", "Tab", 9),
        (" ", "Space", 32),
        ("ArrowRight", "ArrowRight", 39),
        ("Tab", "Tab", 9),
        ("Enter", "Enter", 13),
    ] {
        cdp.command(
            "Input.dispatchKeyEvent",
            json!({"type":"keyDown","key":key,"code":code,"windowsVirtualKeyCode":virtual_key}),
            Some(&session),
        )
        .await;
        if key == "Enter" {
            cdp.command("Input.dispatchKeyEvent", json!({"type":"char","key":"Enter","code":"Enter","text":"\r","windowsVirtualKeyCode":13}), Some(&session)).await;
        }
        cdp.command(
            "Input.dispatchKeyEvent",
            json!({"type":"keyUp","key":key,"code":code,"windowsVirtualKeyCode":virtual_key}),
            Some(&session),
        )
        .await;
        focus.push(cdp.evaluate(&session, "JSON.stringify({tag:document.activeElement?.tagName,type:document.activeElement?.type,value:document.activeElement?.value,checked:document.activeElement?.checked})").await);
        if key == "Tab" && cdp.evaluate(&session,"document.activeElement?.tagName === 'INPUT' && document.activeElement.type === 'text'").await == true {
            cdp.evaluate(&session, "window.__focusedBeforeInput = document.activeElement; true").await;
            cdp.command("Input.insertText", json!({"text":"Keyboard name"}), Some(&session)).await;
            assert_eq!(cdp.evaluate(&session, "document.activeElement === window.__focusedBeforeInput && document.activeElement.isConnected").await, true, "template input must retain focus and identity while typing");
        }
    }
    let exited = timeout(Duration::from_secs(10), async {
        loop {
            if cli.try_wait().unwrap().is_some() {
                break true;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    if exited.is_err() {
        panic!("keyboard action did not complete; focus={focus:?}");
    }
    let output = cli.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({"kind":"result","result":{"code":"show_completed","contract":{"name":"view","version":"1.0"},"action":{"name":"submit","source_component_id":"submit","context":{"name":"Keyboard name","choice":"second"}},"result":{"name":"Keyboard name","choice":"second"}},"trace":{}})
    );
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn shared_input_bindings_update_dirty_control_without_losing_focus() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let request = json!({"messages":[
        {"update_data_model":{"value":{}}},
        {"update_components":{"components":[
            {"id":"root","component":"Section","title":"Content","children":["a","b","echo","status","submit","filter"]},
            {"id":"a","component":"TextInput","label":"First","value":{"@path":"/text"}},
            {"id":"b","component":"TextInput","label":"Second","value":{"@path":"/text"}},
            {"id":"echo","component":"Text","text":{"@call":"format_string","args":{"value":"Echo: {text}","with":{"text":{"@path":"/text"}}}}},
            {"id":"status","component":"Text","text":{"@path":"/status"}},
            {"id":"submit","component":"Button","label":"Done","action":{"event":{"name":"submit","context":{"text":{"@path":"/text"}}}}},
            {"id":"filter","component":"ChoiceInput","filterable":true,"options":[{"label":"Apple","value":"apple"},{"label":"Banana","value":"banana"}],"value":{"@path":"/selected"}}]}},{"update_view":{"content":["root"]}},
        {"update_data_model":{"value":{"text":"","status":"initial","selected":[]}}}
    ]});
    let mut cli = start_afui(request.clone());
    let stderr = cli.stderr.take().unwrap();
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufRead::lines(std::io::BufReader::new(stderr)).map_while(Result::ok) {
            if let Ok(value) = serde_json::from_str::<Value>(&line)
                && let Some(url) = find_http_url(&value)
            {
                let _ = sender.send(url);
                break;
            }
        }
    });
    let (mut cdp, session) = connect_browser(&mut browser, profile.path()).await;
    let url = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
    cdp.command("Page.navigate", json!({"url":url}), Some(&session))
        .await;
    timeout(Duration::from_secs(20), async {
        loop {
            if cdp
                .evaluate(
                    &session,
                    "document.documentElement.dataset.rendererReady === 'true'",
                )
                .await
                == true
            {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    for text in ["a", "b"] {
        cdp.command(
            "Input.dispatchKeyEvent",
            json!({"type":"keyDown","key":"Tab","code":"Tab","windowsVirtualKeyCode":9}),
            Some(&session),
        )
        .await;
        cdp.command(
            "Input.dispatchKeyEvent",
            json!({"type":"keyUp","key":"Tab","code":"Tab","windowsVirtualKeyCode":9}),
            Some(&session),
        )
        .await;
        if text == "b" {
            cdp.command(
                "Input.dispatchKeyEvent",
                json!({"type":"keyDown","key":"End","code":"End","windowsVirtualKeyCode":35}),
                Some(&session),
            )
            .await;
            cdp.command(
                "Input.dispatchKeyEvent",
                json!({"type":"keyUp","key":"End","code":"End","windowsVirtualKeyCode":35}),
                Some(&session),
            )
            .await;
        }
        cdp.evaluate(
            &session,
            "window.__activeInput=document.activeElement; true",
        )
        .await;
        cdp.command("Input.insertText", json!({"text":text}), Some(&session))
            .await;
        assert_eq!(cdp.evaluate(&session, "document.activeElement === window.__activeInput && document.activeElement.isConnected").await, true);
    }
    assert_eq!(cdp.evaluate(&session,"JSON.stringify([...document.querySelectorAll('view-basic-textfield input')].map(input=>input.value))").await, json!("[\"ab\",\"ab\"]"));
    assert_eq!(
        cdp.evaluate(
            &session,
            "document.querySelector('[data-view-id=echo]').textContent"
        )
        .await,
        json!("Echo: ab")
    );
    let filtered = cdp.evaluate(&session, "(()=>{const root=document.querySelector('[data-view-id=filter]');const search=root.querySelector('input[type=search]');search.value='banana';search.dispatchEvent(new Event('input',{bubbles:true}));return JSON.stringify([...root.querySelectorAll('label')].map(node=>getComputedStyle(node).display));})()").await;
    assert_eq!(filtered, json!("[\"none\",\"inline-flex\"]"));
    cdp.command(
        "Input.dispatchKeyEvent",
        json!({"type":"keyDown","key":"Tab","code":"Tab","windowsVirtualKeyCode":9}),
        Some(&session),
    )
    .await;
    cdp.command(
        "Input.dispatchKeyEvent",
        json!({"type":"keyUp","key":"Tab","code":"Tab","windowsVirtualKeyCode":9}),
        Some(&session),
    )
    .await;
    cdp.command(
        "Input.dispatchKeyEvent",
        json!({"type":"keyDown","key":"Enter","code":"Enter","windowsVirtualKeyCode":13}),
        Some(&session),
    )
    .await;
    cdp.command(
        "Input.dispatchKeyEvent",
        json!({"type":"char","key":"Enter","code":"Enter","text":"\r","windowsVirtualKeyCode":13}),
        Some(&session),
    )
    .await;
    cdp.command(
        "Input.dispatchKeyEvent",
        json!({"type":"keyUp","key":"Enter","code":"Enter","windowsVirtualKeyCode":13}),
        Some(&session),
    )
    .await;
    let exited = timeout(Duration::from_secs(10), async {
        loop {
            if cli.try_wait().unwrap().is_some() {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    if exited.is_err() {
        panic!("shared input action did not complete");
    }
    let output = cli.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({"kind":"result","result":{"code":"show_completed","contract":{"name":"view","version":"1.0"},"action":{"name":"submit","source_component_id":"submit","context":{"text":"ab"}},"result":{"text":"ab"}},"trace":{}})
    );
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn incremental_updates_preserve_unrelated_input() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, session) = connect_browser(&mut browser, profile.path()).await;
    cdp.evaluate(&session, "window.afui={connect(options){{let r=0;const d=options.onMessage;options.onMessage=m=>d(m&&m.replace?{...m,replace:{revision:++r,edits:0,...m.replace}}:m&&m.update_data_model?{...m,update_data_model:{revision:++r,...m.update_data_model}}:m);}window.__replace=(state)=>{options.onMessage({replace:{messages:state.messages}});options.onReady&&options.onReady();};window.__replayState=(state)=>{state.messages.forEach(message=>options.onMessage(message));options.onReady&&options.onReady();};return {request:async()=>({})}}};const app=document.createElement('div');app.id='app';document.body.append(app);true").await;
    cdp.evaluate(&session, &renderer_script()).await;
    let initial = json!({"messages":[
        {"update_data_model":{"value":{}}},
        {"update_components":{"components":[
            {"id":"root","component":"Section","title":"Content","children":["field","status","choice","chips","time","list","slider"]},
            {"id":"field","component":"TextInput","label":"Field","value":{"@path":"/text"}},
            {"id":"status","component":"Text","text":{"@path":"/status"}},
            {"id":"choice","component":"ChoiceInput","filterable":true,"options":[{"label":{"@path":"/option"},"value":"one"}],"value":{"@path":"/selected"}},
            {"id":"chips","component":"ChoiceInput","options":[{"label":"One","value":"one"},{"label":"Two","value":"two"}],"value":{"@path":"/chip"}},
            {"id":"time","component":"DateTimeInput","kind":"time","min":{"@path":"/minimum"},"value":{"@path":"/time"}},
            {"id":"slider","component":"NumberInput","max":10,"value":{"@path":"/slider"}},
            {"id":"list","component":"List","children":{"each":{"@path":"/items"},"component":"item"}},
            {"id":"item","component":"TextInput","label":"Item","value":{"@item":"/value"}}]}},{"update_view":{"content":["root"]}},
        {"update_data_model":{"value":{"text":"","status":"initial","option":"Apple","slider":2.5,"minimum":"08:00","time":"09:00","items":[{"value":"one"},{"value":"two"}]}}}
    ]});
    let update =
        |path: &str, value: Value| json!({"update_data_model":{"path":path,"value":value}});
    let changed = json!({"messages":[update("/status", json!("changed")),update("/option",json!("Banana")),update("/minimum",json!(""))]});
    let repeated = json!({"messages":[update("/status", json!("initial"))]});
    cdp.evaluate(&session, &format!("window.__replace({initial}); true"))
        .await;
    assert_eq!(
        cdp.evaluate(
            &session,
            "document.querySelector('[data-view-id=slider] input').value"
        )
        .await,
        json!("2.5")
    );
    cdp.evaluate(&session, "window.__field=document.querySelector('input');window.__field.focus();window.__field.value='ab';window.__field.dispatchEvent(new Event('input',{bubbles:true}));true").await;
    assert_eq!(cdp.evaluate(&session, &format!("window.__replayState({repeated}); document.activeElement === window.__field && window.__field.value === 'ab'")).await, true);
    assert_eq!(cdp.evaluate(&session, "(()=>{const root=document.querySelector('[data-view-id=choice]');const search=root.querySelector('input[type=search]');search.value='banana';search.dispatchEvent(new Event('input',{bubbles:true}));return root.querySelector('label').hidden})()").await, true);
    assert_eq!(
        cdp.evaluate(
            &session,
            "document.querySelector('[data-view-id=time] input[type=time]').getAttribute('min')"
        )
        .await,
        json!("08:00")
    );
    let reordered = format!(
        "(()=>{{ const reverse=value=>Array.isArray(value)?value.map(reverse):value && typeof value==='object'?Object.fromEntries(Object.entries(value).reverse().map(([key,item])=>[key,reverse(item)])):value; let created=0; const original=document.createElement; document.createElement=function(...args){{created++;return original.apply(this,args)}}; window.__replayState(reverse({repeated})); document.createElement=original; return created; }})()"
    );
    assert_eq!(cdp.evaluate(&session, &reordered).await, json!(0));
    assert_eq!(cdp.evaluate(&session, &format!("window.__replayState({changed}); document.querySelector('[data-view-id=status]').textContent")).await, json!("changed"));
    assert_eq!(cdp.evaluate(&session, "document.activeElement === window.__field && window.__field.isConnected && window.__field.value === 'ab'").await, true);
    assert_eq!(
        cdp.evaluate(
            &session,
            "document.querySelector('[data-view-id=choice] label').hidden"
        )
        .await,
        false
    );
    assert_eq!(
        cdp.evaluate(
            &session,
            "document.querySelector('[data-view-id=time] input[type=time]').hasAttribute('min')"
        )
        .await,
        false
    );
    let changed = json!({"messages":[update("/text", json!("server"))]});
    assert_eq!(cdp.evaluate(&session, &format!("window.__replayState({changed}); document.activeElement === window.__field && window.__field.value === 'server' && document.querySelectorAll('view-surface').length === 1")).await, true);
    assert_eq!(cdp.evaluate(&session, "(()=>{const root=document.querySelector('[data-view-id=chips]');const items=root.querySelectorAll('button');items[0].focus();return JSON.stringify({group:root.getAttribute('role'),roles:[...items].map(item=>item.getAttribute('role')),tabs:[...items].map(item=>item.tabIndex)})})()").await, json!("{\"group\":\"radiogroup\",\"roles\":[\"radio\",\"radio\"],\"tabs\":[0,-1]}"));
    cdp.command(
        "Input.dispatchKeyEvent",
        json!({"type":"keyDown","key":"ArrowRight","code":"ArrowRight","windowsVirtualKeyCode":39}),
        Some(&session),
    )
    .await;
    cdp.command(
        "Input.dispatchKeyEvent",
        json!({"type":"keyUp","key":"ArrowRight","code":"ArrowRight","windowsVirtualKeyCode":39}),
        Some(&session),
    )
    .await;
    assert_eq!(cdp.evaluate(&session, "(()=>{const items=document.querySelectorAll('[data-view-id=chips] button');return JSON.stringify({checked:[...items].map(item=>item.getAttribute('aria-checked')),tabs:[...items].map(item=>item.tabIndex),focused:document.activeElement===items[1]})})()").await, json!("{\"checked\":[\"false\",\"true\"],\"tabs\":[-1,0],\"focused\":true}"));
    cdp.evaluate(&session, "window.__removed=document.querySelector('[data-view-id=list]').children[1].querySelector('input');window.__writes=0;const original=window.__removed.setAttribute;window.__removed.setAttribute=function(...args){window.__writes++;return original.apply(this,args)};true").await;
    let changed = json!({"messages":[update("/items", json!([{"value":"one"}]))]});
    cdp.evaluate(
        &session,
        &format!("window.__replayState({changed});window.__writes=0;true"),
    )
    .await;
    let changed =
        json!({"messages":[update("/items", json!([{"value":"one"},{"value":"again"}]))]});
    let detached = cdp.evaluate(&session, &format!("window.__replayState({changed});JSON.stringify({{connected:window.__removed.isConnected,writes:window.__writes,current:document.querySelector('[data-view-id=list]').children[1].querySelector('input').value}})")).await;
    assert_eq!(
        detached,
        json!("{\"connected\":false,\"writes\":0,\"current\":\"again\"}")
    );
    // A whole new view built from the same messages draws the surface again.
    let changed = json!({"messages":[
        initial["messages"][0],
        initial["messages"][1],
        initial["messages"][2],
        update("/text", json!("server"))
    ]});
    assert_eq!(cdp.evaluate(&session, &format!("window.__replace({changed});JSON.stringify({{oldConnected:window.__field.isConnected,newValue:document.querySelector('[data-view-id=field] input').value,surfaces:document.querySelectorAll('view-surface').length}})")).await, json!("{\"oldConnected\":false,\"newValue\":\"server\",\"surfaces\":1}"));
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn synchronous_initial_state_error_is_reported_once() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, session) = connect_browser(&mut browser, profile.path()).await;
    cdp.evaluate(&session, "window.__calls=[];window.afui={connect(options){{let r=0;const d=options.onMessage;options.onMessage=m=>d(m&&m.replace?{...m,replace:{revision:++r,edits:0,...m.replace}}:m&&m.update_data_model?{...m,update_data_model:{revision:++r,...m.update_data_model}}:m);}((state)=>{options.onConnectionState&&options.onConnectionState({state:'reconnecting'});options.onRestart&&options.onRestart({});options.onMessage({replace:{messages:state.messages}});options.onReady&&options.onReady();})({messages:[{bad:{}}]});((state)=>{options.onConnectionState&&options.onConnectionState({state:'reconnecting'});options.onRestart&&options.onRestart({});options.onMessage({replace:{messages:state.messages}});options.onReady&&options.onReady();})({messages:[{bad:{}}]});return {sendMessage(message){window.__calls.push(message)},request:async()=>({})}}};const app=document.createElement('div');app.id='app';document.body.append(app);true").await;
    cdp.evaluate(&session, &renderer_script()).await;
    let observed = cdp.evaluate(&session, "JSON.stringify({ready:document.documentElement.dataset.rendererReady,text:document.querySelector('#app').textContent,calls:window.__calls})").await;
    assert_eq!(
        observed,
        json!(
            "{\"ready\":\"true\",\"text\":\"The interface could not be displayed.\",\"calls\":[{\"fault\":{\"fatal\":true,\"code\":\"view_validation_failed\",\"path\":\"/messages/0\",\"message\":\"Invalid message kind\"}}]}"
        )
    );
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[cfg(feature = "cli")]
#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn cli_ask_external_close_returns_no_answers() {
    let profile = tempfile::tempdir().unwrap();
    let request = json!({"questions":[{
        "id": "choice",
        "question": "Close this question",
        "options": [{"id": "one", "label": "One"}],
        "allow_custom": false,
    }]});
    let encoded = request.to_string();
    let mut cli = afui_command()
        .args(["show", "ask", "--data", &encoded, "--mode", "hosted"])
        .env(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(profile.path()),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_owned()
        .unwrap();
    let mut stderr = cli.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufRead::lines(std::io::BufReader::new(&mut stderr)) {
            let Ok(line) = line else { break };
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(session_id) = find_string_field(&value, "session_id") {
                let _ = ready_sender.send(session_id);
                return;
            }
        }
    });
    let session_id = ready_receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("ask session emits its id");
    let closed = afui_command()
        .args(["session", "close", &session_id, "--output", "json"])
        .env(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(profile.path()),
        )
        .output()
        .unwrap();
    assert!(
        closed.status.success(),
        "external session close failed: {}",
        String::from_utf8_lossy(&closed.stderr)
    );
    let status = timeout(Duration::from_secs(15), async {
        loop {
            if let Some(status) = cli.try_wait().unwrap() {
                break status;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("external close ends ask");
    assert_eq!(status.code(), Some(0));
    let mut stdout = String::new();
    cli.stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(stdout.trim()).unwrap(),
        json!({"kind":"result","result":{"code":"show_closed"},"trace":{}})
    );
}

#[cfg(feature = "cli")]
#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn cli_ask_renders_context_retries_and_returns_ordered_answers() {
    let binary = browser_config::browser_binary();
    let fixture = tempfile::tempdir().unwrap();
    let image_path = fixture.path().join("context.png");
    std::fs::write(
        &image_path,
        decode_base64("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/XioAAAAASUVORK5CYII="),
    )
    .unwrap();
    let request = json!({
        "context": [
            {"type": "paragraph", "text": "Context paragraph"},
            {"type": "list", "items": ["Context list item"]},
            {"type": "code", "text": "context-code()"},
            {"type": "image", "path": image_path, "title": "Context image"},
            {"type": "table", "columns": ["Column"], "rows": [["Table cell"]]},
            {"type": "diff", "text": "context-diff"},
        ],
        "questions": [
            {
                "id": "single",
                "question": "Single selection",
                "options": [{"id": "yes", "label": "<img src=x onerror=alert(1)>", "description": "Option description", "recommended": true}],
            },
            {
                "id": "multi",
                "question": "Multiple selection",
                "options": [{"id": "a", "label": "Option A"}, {"id": "b", "label": "Option B"}],
                "multiple": true,
                "allow_custom": false,
            },
            {"id": "free", "question": "Free answer"},
        ],
    });
    let mut browser = start_browser(&binary, fixture.path());
    let mut cli = start_afui_command("ask", request);
    let mut cli_stderr = cli.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufRead::lines(std::io::BufReader::new(&mut cli_stderr)) {
            let Ok(line) = line else { break };
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(url) = find_http_url(&value) {
                let _ = ready_sender.send(url);
                return;
            }
        }
    });
    let (mut cdp, session) = connect_browser(&mut browser, fixture.path()).await;
    let url = ready_receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("afui ask should emit its link");
    cdp.command("Page.navigate", json!({"url":url}), Some(&session))
        .await;
    timeout(Duration::from_secs(20), async {
        loop {
            if cdp
                .evaluate(&session, "document.querySelector('view-surface')?.textContent.includes('Single selection')")
                .await
                == true
            {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("ask page should render");
    let initial = cdp
        .evaluate(&session, "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); return JSON.stringify({checked:visit(document).filter(node=>((node.type==='checkbox'||node.type==='radio')&&node.checked)||node.getAttribute('aria-checked')==='true').length,fields:visit(document).filter(node=>node.tagName==='TEXTAREA').length,images:visit(document).filter(node=>node.tagName==='IMG').length,literal:document.querySelector('view-surface')?.textContent.includes('<img src=x onerror=alert(1)>'),text:document.querySelector('view-surface')?.textContent||''}); })()")
        .await;
    let initial: Value = serde_json::from_str(initial.as_str().unwrap()).unwrap();
    assert_eq!(initial["checked"], 0);
    assert_eq!(initial["fields"], 2);
    assert_eq!(initial["images"], 1);
    assert_eq!(initial["literal"], true);
    for expected in [
        "Context paragraph",
        "Context list item",
        "context-code()",
        "Table cell",
        "context-diff",
        "Option description",
        "Recommended",
    ] {
        assert!(
            initial["text"].as_str().unwrap().contains(expected),
            "missing {expected} in {}",
            initial["text"]
        );
    }
    // A single choice never holds an option and written words together: choosing the written entry
    // takes the option away (R-CHOICE-3), so the page has no conflicting answer to refuse.
    let exclusive = cdp
        .evaluate(&session, "(() => { const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const selected=node=>node.checked===true||node.getAttribute('aria-checked')==='true'; const single=[...document.querySelectorAll('[data-view-id=choices_0] :is([role=radio], input[type=radio]):not([data-custom])')]; const entry=document.querySelector('[data-view-id=choices_0] [data-custom]'); const multi=[...document.querySelectorAll('[data-view-id=choices_1] [role=checkbox], [data-view-id=choices_1] input[type=checkbox]')]; const fields=visit(document).filter(node=>node.tagName==='TEXTAREA'); if(single.length!==1||!entry||multi.length!==2||fields.length!==2)return JSON.stringify({single:single.length,entry:!!entry,multi:multi.length,fields:fields.length}); single[0].click(); entry.click(); fields[0].value='written instead'; fields[0].dispatchEvent(new Event('input',{bubbles:true,composed:true})); return JSON.stringify({option:selected(single[0]),entry:selected(entry),shown:!fields[0].closest('[data-part=custom]').hidden}); })()")
        .await;
    assert_eq!(
        exclusive,
        json!("{\"option\":false,\"entry\":true,\"shown\":true}"),
        "unexpected view inputs: {exclusive}"
    );
    let answered = cdp
        .evaluate(&session, "(async()=>{ const visit=root=>[...root.querySelectorAll('*')].flatMap(node=>[node,...(node.shadowRoot?visit(node.shadowRoot):[])]); const fields=visit(document).filter(node=>node.tagName==='TEXTAREA'); fields[0].value=''; fields[0].dispatchEvent(new Event('input',{bubbles:true,composed:true})); const single=document.querySelector('[data-view-id=choices_0] [role=radio], [data-view-id=choices_0] input[type=radio]'); if(!(single.checked||single.getAttribute('aria-checked')==='true'))single.click(); const options=()=>[...document.querySelectorAll('[data-view-id=choices_1] [role=checkbox], [data-view-id=choices_1] input[type=checkbox]')]; const selected=node=>node.checked===true||node.getAttribute('aria-checked')==='true'; for(let i=0;i<2;i++){ const option=options()[i]; if(!selected(option))option.click(); await new Promise(resolve=>setTimeout(resolve,100)); } const currentFields=visit(document).filter(node=>node.tagName==='TEXTAREA'); currentFields[1].value='free response'; currentFields[1].dispatchEvent(new Event('input',{bubbles:true,composed:true})); await new Promise(resolve=>setTimeout(resolve,100)); const selection=JSON.stringify(options().map(node=>[node.value||node.dataset.value,selected(node)])); document.querySelector('[data-view-id=submit] button').click(); return selection; })()")
        .await;
    assert_eq!(answered, json!("[[\"a\",true],[\"b\",true]]"));
    let mut stdout_pipe = cli.stdout.take().unwrap();
    let status = tokio::task::spawn_blocking(move || cli.wait().unwrap())
        .await
        .unwrap();
    let mut stdout = String::new();
    stdout_pipe.read_to_string(&mut stdout).unwrap();
    assert_eq!(status.code(), Some(0), "CLI ask failed: {stdout}");
    let mut got = serde_json::from_str::<Value>(stdout.trim()).unwrap();
    let action = got["result"]
        .as_object_mut()
        .unwrap()
        .remove("action")
        .unwrap();
    assert_eq!(action["name"], "submit");
    assert_eq!(
        got,
        json!({"kind":"result","result":{"code":"show_completed","contract":{"name":"ask","version":"1.0"},"result":{"cancelled":false,"answers":[
            {"question_id":"single","selected":[{"option_id":"yes","label":"<img src=x onerror=alert(1)>"}],"text":null},
            {"question_id":"multi","selected":[{"option_id":"a","label":"Option A"},{"option_id":"b","label":"Option B"}],"text":null},
            {"question_id":"free","selected":[],"text":"free response"}
        ]}},"trace":{}})
    );
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[cfg(feature = "cli")]
#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn cli_ask_cancel_returns_no_answers() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let request = json!({"questions":[{
        "id": "choice",
        "question": "Cancel this question",
        "options": [{"id": "one", "label": "One"}],
        "allow_custom": false,
    }]});
    let mut cli = start_afui_command("ask", request);
    let mut stderr = cli.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufRead::lines(std::io::BufReader::new(&mut stderr)) {
            let Ok(line) = line else { break };
            if let Ok(value) = serde_json::from_str::<Value>(&line)
                && let Some(url) = find_http_url(&value)
            {
                let _ = ready_sender.send(url);
                return;
            }
        }
    });
    let (mut cdp, session) = connect_browser(&mut browser, profile.path()).await;
    let url = ready_receiver
        .recv_timeout(Duration::from_secs(30))
        .expect("ask emits a link");
    cdp.command("Page.navigate", json!({"url":url}), Some(&session))
        .await;
    timeout(Duration::from_secs(15), async {
        loop {
            if cdp.evaluate(&session, "document.querySelector('view-surface')?.textContent.includes('Cancel this question')").await == true { break; }
            sleep(Duration::from_millis(100)).await;
        }
    }).await.expect("ask page renders");
    cdp.evaluate(
        &session,
        "document.querySelector('view-surface view-basic-button button')?.click(); true",
    )
    .await;
    let mut stdout_pipe = cli.stdout.take().unwrap();
    let status = tokio::task::spawn_blocking(move || cli.wait().unwrap())
        .await
        .unwrap();
    let mut stdout = String::new();
    stdout_pipe.read_to_string(&mut stdout).unwrap();
    assert_eq!(status.code(), Some(0));
    let mut got = serde_json::from_str::<Value>(stdout.trim()).unwrap();
    let action = got["result"]
        .as_object_mut()
        .unwrap()
        .remove("action")
        .unwrap();
    assert_eq!(action["name"], "cancel");
    assert_eq!(
        got,
        json!({"kind":"result","result":{"code":"show_completed","contract":{"name":"ask","version":"1.0"},"result":{"cancelled":true,"answers":[]}},"trace":{}})
    );
    shutdown_browser(&mut cdp, &mut browser).await;
}

/// Select a real browser File and let the live View offer its bytes.
async fn choose_session_file(cdp: &mut Cdp, page: &str, url: &str) {
    cdp.command("Page.navigate", json!({"url":url}), Some(page))
        .await;
    timeout(Duration::from_secs(20), async {
        while cdp
            .evaluate(
                page,
                "!!document.querySelector('view-fileinput input[type=file]')",
            )
            .await
            != true
        {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the View renders its file input");
    assert_eq!(cdp.evaluate(page, r#"(() => {
        const input = document.querySelector('view-fileinput input[type=file]');
        const selection = new DataTransfer();
        selection.items.add(new File(['bytes from the browser'], 'report.txt', {type: 'text/plain'}));
        input.files = selection.files;
        input.dispatchEvent(new Event('change', {bubbles: true}));
        return true;
    })()"#).await, true);
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn rust_provider_reads_the_fileinputs_unmodified_reference() {
    use agent_first_ui::view::{ViewEvent, ViewOptions, ViewRenderer};
    use std::sync::Arc;

    let (session, runtime) = UiSession::<()>::new("inspector", "upload")
        .unwrap()
        .with_declaration(ViewRenderer::declaration(
            "main",
            vec![agent_first_ui::UiPanelDeclaration {
                id: "main".into(),
                title: "Upload".into(),
                reads_focus: vec![],
                requests_focus: vec![],
            }],
        ))
        .unwrap()
        .with_runtime_options(ViewRenderer::runtime_options())
        .unwrap();
    let runtime = Arc::new(runtime);
    let options = ViewOptions {
        messages: [("main".into(), vec![
            json!({"update_components":{"components":[{"id":"file","component":"FileInput","label":"Report","value":{"@path":"/files"}}]}}),
            json!({"update_view":{"content":["file"]}}),
        ])].into(),
        ..Default::default()
    };
    let renderer = ViewRenderer::new(&session, Arc::clone(&runtime), options).unwrap();
    let active = session
        .serve(
            renderer.clone(),
            UiUrlDelivery::new(agent_first_ui::UiExpiry::Never),
        )
        .await
        .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&browser_config::browser_binary(), profile.path());
    let (mut cdp, page) = connect_browser(&mut browser, profile.path()).await;
    choose_session_file(&mut cdp, &page, active.access_url()).await;
    let (participant_id, files) = timeout(Duration::from_secs(10), async {
        loop {
            if let Some(ViewEvent::Edit {
                participant_id,
                path,
                value,
                ..
            }) = renderer.recv().await.unwrap()
            {
                assert_eq!(path, "/files");
                break (participant_id, value);
            }
        }
    })
    .await
    .expect("the provider receives the selected file");
    assert_eq!(files.as_array().unwrap().len(), 1);
    assert_eq!(files[0]["name"], "report.txt");
    assert_eq!(files[0].as_object().unwrap().len(), 2);
    let reference: agent_first_ui::UiBytesRef =
        serde_json::from_value(files[0]["ref"].clone()).unwrap();
    assert_eq!(reference.media_type, "text/plain");
    assert_eq!(
        reference.size_bytes,
        Some(b"bytes from the browser".len() as u64)
    );
    let chunk = runtime
        .read_bytes(&participant_id, &reference, 0, 4096)
        .await
        .unwrap();
    assert_eq!(chunk.data.as_ref(), b"bytes from the browser");
    assert!(chunk.end);
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn script_provider_reads_the_fileinputs_reference_id() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let rig = script_host::Rig::new();
    let request = script_host::Rig::request(
        "view",
        &script_host::python_executable(),
        json!([
            "-u",
            script_host::fixtures().join("script-view/file_input.py")
        ]),
    );
    let mut child = rig.start(&request);
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready: Value = serde_json::from_str(
        &timeout(Duration::from_secs(10), output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let id = ready["progress"]["session_id"]
        .as_str()
        .expect("the script announces its session");
    let entry = agent_first_ui::find_session_in(&rig.sessions, id)
        .unwrap()
        .unwrap();

    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&browser_config::browser_binary(), profile.path());
    let (mut cdp, page) = connect_browser(&mut browser, profile.path()).await;
    choose_session_file(
        &mut cdp,
        &page,
        &entry.endpoint.logical_url_secret().unwrap(),
    )
    .await;
    timeout(Duration::from_secs(10), async {
        while cdp
            .evaluate(
                &page,
                "document.querySelector('[data-view-id=status]')?.textContent",
            )
            .await
            != "bytes from the browser"
        {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the script reads the bytes and publishes the content");
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn a_broken_expression_is_reported_once_and_the_page_goes_on_in_a_real_page() {
    use agent_first_ui::view::{ViewEvent, ViewOptions, ViewRenderer, ViewSession};
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let registry = tempfile::tempdir().unwrap();
    let original_launch = std::env::var_os(agent_first_ui::LAUNCH_FILE_ENV);
    let mut launch = agent_first_ui::UiLaunchFile::from_env()
        .unwrap()
        .unwrap_or_default();
    launch.sessions_directory_path = Some(registry.path().to_owned());
    let launch = launch.write_temporary().unwrap();
    // The fixed browser script runs this binary serially.
    unsafe { std::env::set_var(agent_first_ui::LAUNCH_FILE_ENV, launch.path()) };
    let options = ViewOptions::default();
    let plan =
        agent_first_ui::UiDeliveryPlan::resolve(Some(agent_first_ui::UiDeliveryMode::Hosted))
            .unwrap();
    let session = async {
        let (session, runtime) = agent_first_ui::UiSession::<Value>::new("afui", "review")?
            .with_subject("View")
            .with_declaration(ViewRenderer::declaration(
                "surface",
                vec![agent_first_ui::UiPanelDeclaration {
                    id: "surface".into(),
                    title: "View".into(),
                    reads_focus: Vec::new(),
                    requests_focus: Vec::new(),
                }],
            ))?
            .with_runtime_options(ViewRenderer::runtime_options())?;
        let runtime = std::sync::Arc::new(runtime);
        let renderer = ViewRenderer::new(&session, std::sync::Arc::clone(&runtime), options)?;
        let delivery = plan.start(session, renderer.clone()).await?;
        Ok::<_, agent_first_ui::Error>((
            ViewSession::new(renderer.clone(), delivery),
            runtime,
            renderer,
        ))
    }
    .await;
    // SAFETY: the same serial test gate owns these changes.
    unsafe {
        if let Some(original_launch) = original_launch {
            std::env::set_var(agent_first_ui::LAUNCH_FILE_ENV, original_launch);
        } else {
            std::env::remove_var(agent_first_ui::LAUNCH_FILE_ENV);
        }
    }
    let (session, runtime, renderer) = session.unwrap();
    let url = agent_first_ui::find_session_in(registry.path(), &session.facts().session_id)
        .unwrap()
        .unwrap()
        .endpoint
        .logical_url_secret()
        .unwrap();
    session
        .send("surface", &[
            json!({"update_data_model":{"value":{"name":"Ada"}}}),
            json!({"update_components":{"components":[
                {"id":"root","component":"Section","title":"Content","children":["greeting","broken","done"]},
                {"id":"greeting","component":"Text","text":{"@call":"format_string","args":{"value":"Hello {name}","with":{"name":{"@path":"/name"}}}}},
                {"id":"broken","component":"Text","text":{"@call":"format_string","args":{"value":"{check}","with":{"check":{"@call":"regex","args":{"value":{"@path":"/name"},"pattern":"("}}}}}},
                {"id":"done","component":"Button","label":"Done","action":{"event":{"name":"done","context":{"who":{"@path":"/name"}}}}}]}}),
            json!({"update_view":{"content":["root"]}}),
        ])
        .unwrap();
    let (heard, mut heard_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut viewers = runtime.subscribe_participants();
    let provider = tokio::spawn(async move {
        while let Some(event) = session.recv().await.unwrap() {
            match event {
                ViewEvent::Fault(fault) => {
                    heard
                        .send((
                            "fault",
                            json!({"fatal": fault.fatal, "code": fault.code, "path": fault.path}),
                        ))
                        .unwrap();
                }
                ViewEvent::Action(action) => {
                    heard.send(("action", action.payload().clone())).unwrap();
                    action.accept().await.unwrap();
                }
                ViewEvent::Edit { .. } | ViewEvent::ParticipantRefused(_) => {}
            }
        }
        session
    });
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, page) = connect_browser(&mut browser, profile.path()).await;
    cdp.command("Page.navigate", json!({"url":url}), Some(&page))
        .await;
    let shown = timeout(Duration::from_secs(20), async {
        loop {
            let text = cdp
                .evaluate(&page, "[...document.querySelectorAll('view-basic-text')].map(node=>node.textContent).join('|')")
                .await;
            if text.as_str().is_some_and(|text| text.contains("Hello Ada")) {
                break text;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the page shows what can be shown");
    // The broken expression is a missing value in its place; nothing else is touched.
    assert_eq!(shown.as_str().unwrap(), "Hello Ada|");
    // The renderer says nothing about catalogs when it connects: a session has the one.
    let viewer = viewers
        .borrow_and_update()
        .values()
        .next()
        .cloned()
        .unwrap();
    assert!(
        viewer.content.get("viewRendererCapabilities").is_none(),
        "{}",
        viewer.content
    );
    let (kind, fault) = timeout(Duration::from_secs(10), heard_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kind, "fault");
    assert_eq!(fault["fatal"], false);
    assert_eq!(fault["code"], "view_expression_error");
    assert!(
        fault["path"]
            .as_str()
            .is_some_and(|path| path.starts_with('/') && path.contains("components")),
        "{fault}"
    );
    // Every write the broken expression reads evaluates it again; the Provider hears of it once.
    renderer
        .send(
            "surface",
            &[json!({"update_data_model":{"path":"/name","value":"Grace"}})],
        )
        .unwrap();
    let regreeted = timeout(Duration::from_secs(10), async {
        loop {
            let text = cdp
                .evaluate(
                    &page,
                    "document.querySelector('view-basic-text').textContent",
                )
                .await;
            if text.as_str() == Some("Hello Grace") {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert!(
        regreeted.is_ok(),
        "the page follows the data after the fault"
    );
    cdp.evaluate(
        &page,
        "document.querySelector('view-basic-button button').click();true",
    )
    .await;
    // The fault was heard before the action it came ahead of, and no second one in between.
    let (kind, action) = timeout(Duration::from_secs(10), heard_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kind, "action");
    assert_eq!(action["name"], "done");
    assert_eq!(action["context"]["who"], "Grace");
    shutdown_browser(&mut cdp, &mut browser).await;
    provider.abort();
}

/// The renderer says what it implements when it connects, and when the session declines it the
/// person reads one sentence about who has to update, built from the code and the structured
/// detail; the renderer draws nothing and the words the session sent with the refusal are not
/// shown.
#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn a_declined_renderer_declares_what_it_draws_and_tells_the_person_who_must_update() {
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&browser_config::browser_binary(), profile.path());
    let (mut cdp, session) = connect_browser(&mut browser, profile.path()).await;
    cdp.evaluate(&session, r#"(() => {
      document.body.innerHTML = '<p data-afui-slot="fatal" hidden></p><main id="app"></main>';
      window.afui = {panel: () => 'ghost', connect(options) {
        window.implements = options.implements;
        window.decline = (code, details) => options.onConnectionState({state: 'closed', error: {code, details}});
        return {sendMessage() {}, request: () => new Promise(() => {})};
      }};
    })()"#).await;
    let version = agent_first_ui::view::catalog_version();
    let renderer = test_renderer_source(json!({
        "implements": {"view": version}
    }));
    cdp.evaluate(&session, &renderer).await;
    let hello = cdp
        .evaluate(&session, "JSON.stringify(window.implements)")
        .await;
    let hello: Value = serde_json::from_str(hello.as_str().unwrap()).unwrap();
    assert_eq!(hello, json!({"view": version}));
    cdp.evaluate(
        &session,
        r#"window.decline('ui_contract_unsupported', {requires: {version: '1.4'}, offered: {version: '1.0'},
            missing: [{kind: 'version', requires: '1.4', offered: '1.0'}]}); true"#,
    )
    .await;
    let said = cdp
        .evaluate(
            &session,
            "(() => { const r = document.querySelector('[data-afui-slot=fatal]'); return JSON.stringify([r.hidden, r.dataset.errorCode, r.textContent, document.querySelectorAll('view-surface').length]); })()",
        )
        .await;
    let said: Value = serde_json::from_str(said.as_str().unwrap()).unwrap();
    assert_eq!(said[0], false);
    assert_eq!(said[1], "ui_contract_unsupported");
    let text = said[2].as_str().unwrap();
    assert!(
        text.contains("1.4") && text.contains("1.0") && text.contains("Update the app"),
        "{text}"
    );
    assert_eq!(said[3], 0);
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn busy_button_keeps_its_loading_icon_and_blocks_activation() {
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&browser_config::browser_binary(), profile.path());
    let (mut cdp, session) = connect_browser(&mut browser, profile.path()).await;
    cdp.evaluate(
        &session,
        r#"(() => {
      document.body.innerHTML = '<main id="app"></main>';
      window.actions = 0;
      window.afui = {connect(options) {
        window.sendView = options.onMessage;
        return {sendMessage() {}, request() {
          window.actions += 1;
          return Promise.resolve({});
        }};
      }};
    })()"#,
    )
    .await;
    let renderer = test_renderer_source(json!({}));
    cdp.evaluate(&session, &renderer).await;
    let message = json!({"replace":{"revision":1,"edits":0,"messages":[
        {"update_data_model":{"value":{"busy":true}}},
        {"update_components":{"components":[
            {"id":"start","component":"Button","label":"Working…","icon":"loading",
             "busy":{"@path":"/busy"},"action":{"event":{"name":"start"}}}
        ]}},
        {"update_view":{"content":["start"]}}
    ]}});
    cdp.evaluate(&session, &format!("window.sendView({message})"))
        .await;
    assert_eq!(
        cdp.evaluate(
            &session,
            r#"(() => {
          const button = document.querySelector('[data-view-id="start"] button');
          button.click();
          return [button.disabled, button.getAttribute('aria-busy'),
            !!button.querySelector('[data-view-icon="loading"]'), window.actions];
        })()"#
        )
        .await,
        json!([true, "true", true, 0])
    );
    assert_eq!(
        cdp.evaluate(
            &session,
            r#"(() => {
          window.sendView({update_data_model:{revision:2,path:'/busy',value:false}});
          const button = document.querySelector('[data-view-id="start"] button');
          const state = [button.disabled, button.getAttribute('aria-busy')];
          button.click();
          return [...state, window.actions];
        })()"#
        )
        .await,
        json!([false, null, 1])
    );
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn renderer_uses_shell_slots_and_localized_labels_with_catalog_icons() {
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&browser_config::browser_binary(), profile.path());
    let (mut cdp, session) = connect_browser(&mut browser, profile.path()).await;
    cdp.evaluate(&session, r#"(() => {
      document.documentElement.dataset.afuiLabelTimeAriaLabel = 'Document time';
      document.body.innerHTML = '<p data-afui-slot="notice" hidden></p><p data-afui-slot="error" hidden></p><p data-afui-slot="fatal" hidden></p><main id="app" data-afui-label-time-aria-label="Shell time"></main>';
      window.afui = {connect(options) {
        // The session stamps each write of the Provider with its revision, and each replacement with the edits it holds.
        {let r=0;const d=options.onMessage;options.onMessage=m=>d(m&&m.replace?{...m,replace:{revision:++r,edits:0,...m.replace}}:m&&m.update_data_model?{...m,update_data_model:{revision:++r,...m.update_data_model}}:m);}
        // The Provider's labels arrive as they do from a session: in the View metadata of the welcome, before the view.
        const metadata = {view: {labels: {time_aria_label: 'Session time', filter_aria_label: 'Find a choice',
          filter_placeholder: 'Search', date_aria_label: 'Pick a date',
          renderer_failure: 'Temporarily unavailable', action_rejected: 'Try again'}}};
        window.replay = messages => {
          options.onConnectionState?.({state: 'reconnecting'});
          options.onRestart();
          options.onReady(metadata);
          options.onMessage({replace:{messages}});
        };
        return {sendMessage(message) { (window.edits = window.edits || []).push(message.edit); }, request: message => new Promise((resolve, reject) => {
          window.reply = {resolve, reject};
        })};
      }};
    })()"#).await;
    let renderer = test_renderer_source(json!({"notice": "Restored"}));
    cdp.evaluate(&session, &renderer).await;

    let catalog: Value =
        serde_json::from_str(include_str!("../spec/afui-view-v1/catalog.json")).unwrap();
    let names = catalog["$defs"]["IconName"]["oneOf"][0]["enum"]
        .as_array()
        .unwrap();
    let mut components = vec![
        json!({"id":"root","component":"Section","title":"Content","children":["button","link","field","picker","date","video","audio"]}),
        json!({"id":"button","component":"Button","variant":"primary","label":"Save","action":{"event":{"name":"save"}}}),
        json!({"id":"link","component":"Button","variant":"borderless","label":"Save","action":{"event":{"name":"save"}}}),
        json!({"id":"field","component":"TextInput","label":"Field","value":"text"}),
        json!({"id":"picker","component":"ChoiceInput","label":"Pick","filterable":true,"options":[],"value":{"@path":"/picked"}}),
        json!({"id":"date","component":"DateTimeInput","kind":"date_time","value":""}),
        json!({"id":"video","component":"Video","url":""}),
        json!({"id":"audio","component":"AudioPlayer","url":""}),
    ];
    let mut icon_ids = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let id = format!("icon-{index}");
        icon_ids.push(json!(id));
        components.push(json!({"id":id,"component":"Icon","name":name}));
    }
    components[0]["children"]
        .as_array_mut()
        .unwrap()
        .extend(icon_ids);
    let stream = json!([{"update_components":{"components":components}},{"update_view":{"content":["root"]}}]);
    cdp.evaluate(&session, &format!("window.replay({stream})"))
        .await;
    let observed = cdp.evaluate(&session, r#"(() => {
      const byId = id => document.querySelector('[data-view-id="' + id + '"]');
      const notice = document.querySelector('[data-afui-slot="notice"]');
      const picker = byId('picker');
      return JSON.stringify({
        notice: [notice.textContent, notice.hidden, document.querySelectorAll('[data-afui-slot="notice"]').length],
        variants: [byId('button').dataset.variant, byId('link').dataset.variant, picker.dataset.presentation],
        labels: [picker.querySelector('input').ariaLabel, picker.querySelector('input').placeholder,
          byId('date').querySelector('[type=date]').ariaLabel, byId('date').querySelector('[type=time]').ariaLabel,
          byId('video').querySelector('video').textContent, byId('audio').querySelector('audio').textContent],
        paths: [...document.querySelectorAll('[data-view-id^="icon-"]')].filter(el => {
          const svg = el.querySelector('svg[aria-hidden=true][fill=currentColor]');
          return svg?.getAttribute('viewBox') === '0 0 24 24' && svg.querySelector('path').getAttribute('d').length > 0;
        }).length
      });
    })()"#).await;
    assert_eq!(
        serde_json::from_str::<Value>(observed.as_str().unwrap()).unwrap(),
        json!({
            "notice":["Restored",false,1],
            "variants":["primary","borderless","list"],
            "labels":["Find a choice","Search","Pick a date","Shell time",
                "Your browser does not support the video tag.","Your browser does not support the audio tag."],
            "paths":names.len()
        })
    );

    cdp.evaluate(&session, r#"(() => {
      const host = document.querySelector('[data-view-id="button"]');
      window.press = () => host.querySelector('button').click();
      window.errorState = () => {
        const region = document.querySelector('[data-afui-slot="error"]');
        return [region.textContent, region.dataset.errorCode, host.dataset.errorCode, region.hidden];
      };
      window.press();
      window.reply.reject({code:'missing_title', message:'Enter a title'});
    })()"#).await;
    assert_eq!(
        cdp.evaluate(&session, "window.errorState()").await,
        json!(["Enter a title", "missing_title", "missing_title", false])
    );
    assert_eq!(
        cdp.evaluate(&session, "window.press(); window.errorState()")
            .await,
        json!(["", null, null, false])
    );
    cdp.evaluate(&session, "window.reply.reject({})").await;
    assert_eq!(
        cdp.evaluate(&session, "window.errorState()").await,
        json!(["Try again", "action_failed", "action_failed", false])
    );
    cdp.evaluate(&session, "window.press(); window.reply.resolve()")
        .await;
    assert_eq!(
        cdp.evaluate(&session, "window.errorState()").await,
        json!(["", null, null, false])
    );

    cdp.evaluate(&session, "window.replay([{bad:{}}])").await;
    assert_eq!(cdp.evaluate(&session, r#"(() => {
      const fatal = document.querySelector('[data-afui-slot="fatal"]');
      return [fatal.textContent, fatal.dataset.errorCode, fatal.hidden, document.querySelector('#app').dataset.afuiState];
    })()"#).await, json!(["Temporarily unavailable","view_validation_failed",false,"failed"]));
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn structured_components_and_actions_stay_live_across_incremental_batches() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, page) = connect_browser(&mut browser, profile.path()).await;
    cdp.evaluate(
        &page,
        r#"(() => {
      document.body.innerHTML = '<main id="app"></main>';
      window.afui = {connect(options) {
        // The session stamps each write of the Provider with its revision, and each replacement with the edits it holds.
        {let r=0;const d=options.onMessage;options.onMessage=m=>d(m&&m.replace?{...m,replace:{revision:++r,edits:0,...m.replace}}:m&&m.update_data_model?{...m,update_data_model:{revision:++r,...m.update_data_model}}:m);}
        // The first batch is the view the viewer is started with; the ones after it arrive one message at a time.
        let begun = false;
        window.batch = messages => {
          if (begun) messages.forEach(message => options.onMessage(message));
          else { begun = true; options.onMessage({replace:{messages}}); }
        };
        return {sendMessage(message) { (window.edits = window.edits || []).push(message.edit); }, request(message, options) {
          return new Promise(resolve => { window.action = {...options, resolve}; });
        }};
      }};
    })()"#,
    )
    .await;
    cdp.evaluate(&page, &renderer_script()).await;
    let code = "line 1\n\t  <script>alert(1)</script>\n  \"quoted\"";
    let initial = json!([{"update_components":{"components":[
        {"id":"root","component":"Section","title":"Content","children":["tabs","disclosure","run","counter"]},
        {"id":"tabs","component":"Tabs","children":["tab_first","tab_second"]},
        {"id":"tab_first","component":"Tab","title":"First","children":["first"]},
        {"id":"tab_second","component":"Tab","title":"Second","children":["field"]},
        {"id":"first","component":"Text","text":"First panel"},
        {"id":"field","component":"TextInput","label":"Field","value":{"@path":"/text"}},
        {"id":"counter","component":"Text","text":{"@path":"/counter"}},
        {"id":"disclosure","component":"Disclosure","title":"Details","children":["details"]},
        {"id":"details","component":"Section","title":"Content","children":["table","code"]},
        {"id":"table","component":"Table","columns":[{"key":"value","label":"Value"}],
            "rows":[{"value":null},{"value":""},{},{"value":"NULL"}]},
        {"id":"code","component":"CodeBlock","code":code},
        {"id":"run","component":"Button","label":"Run","action":{"event":{"name":"run"}}}
    ]}},{"update_view":{"content":["root"]}}]);
    cdp.evaluate(&page, &format!("window.batch({initial});true"))
        .await;
    assert_eq!(
        cdp.evaluate(&page, "document.querySelector('th[scope=col]').textContent")
            .await,
        "Value"
    );
    assert_eq!(cdp.evaluate(&page, "[...document.querySelectorAll('td[data-column=value][data-label=Value]')].map(cell=>cell.dataset.cellState).join(',')").await, "null,empty,missing,value");
    assert_eq!(
        cdp.evaluate(&page, "document.querySelector('code').textContent")
            .await,
        code
    );
    assert_eq!(
        cdp.evaluate(&page, "document.querySelector('code script') === null")
            .await,
        true
    );
    cdp.evaluate(
        &page,
        r#"(() => {
      document.querySelector('summary').click();
      document.querySelectorAll('[role=tab]')[1].click();
      const field = document.querySelector('input');
      field.focus();
      field.value = 'typed';
      field.setSelectionRange(1, 4);
      field.dispatchEvent(new Event('input', {bubbles:true}));
      for (let i=0;i<200;i++) window.batch([{update_data_model:{path:'/counter',value:i}}]);
    })()"#,
    )
    .await;
    assert_eq!(cdp.evaluate(&page, "document.activeElement.value === 'typed' && document.activeElement.selectionStart === 1 && document.activeElement.selectionEnd === 4 && document.querySelectorAll('[role=tab]')[1].getAttribute('aria-selected') === 'true'").await, true);
    assert_eq!(cdp.evaluate(&page, "document.querySelector('view-basic-button button').click();document.querySelector('view-basic-button').dataset.actionState").await, "pending");
    assert_eq!(cdp.evaluate(&page, "window.action.onProgress({code:'working',message:'Working'});document.querySelector('view-basic-button').dataset.actionState + ':' + document.querySelector('[data-afui-slot=status]').textContent").await, "progress:Working");
    cdp.evaluate(&page, "window.action.resolve({message:'Done'});true")
        .await;
    assert_eq!(cdp.evaluate(&page, "document.querySelector('view-basic-button').dataset.actionState + ':' + document.querySelector('[data-afui-slot=status]').textContent").await, "succeeded:Done");
    cdp.evaluate(
        &page,
        "document.querySelector('view-basic-button button').click();true",
    )
    .await;
    assert_eq!(cdp.evaluate(&page, "window.batch([{update_components:{components:[{id:'label',component:'Text',text:'Run again'}]}}]);document.querySelector('details').open && window.action.signal.aborted && document.querySelectorAll('[role=tab]')[1].getAttribute('aria-selected') === 'true'").await, true);
    shutdown_browser(&mut cdp, &mut browser).await;
}

async fn table_harness(cdp: &mut Cdp, page: &str) {
    cdp.evaluate(
        page,
        r#"(() => {
      document.body.innerHTML = '<main id="app"></main>';
      window.afui = {connect(options) {
        // The session stamps each write of the Provider with its revision, and each replacement with the edits it holds.
        {let r=0;const d=options.onMessage;options.onMessage=m=>d(m&&m.replace?{...m,replace:{revision:++r,edits:0,...m.replace}}:m&&m.update_data_model?{...m,update_data_model:{revision:++r,...m.update_data_model}}:m);}
        // The first batch is the view the viewer is started with; the ones after it arrive one message at a time.
        let begun = false;
        window.batch = messages => {
          if (begun) messages.forEach(message => options.onMessage(message));
          else { begun = true; options.onMessage({replace:{messages}}); }
        };
        return {sendMessage(message) { (window.edits = window.edits || []).push(message.edit); }, request(message, options) {
          window.lastMessage = message;
          return new Promise(resolve => { window.action = {...options, resolve}; });
        }};
      }};
    })()"#,
    )
    .await;
    cdp.evaluate(page, &renderer_script()).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn table_columns_keep_short_cells_whole_and_scroll_when_narrow() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let long = "x".repeat(500);
    let long_sql = format!("SELECT {}", "column_name, ".repeat(40));
    let rows_a = json!([{
        "pid": 12345, "state": "active", "db": "public", "cpu": 12.5, "mem": 1048576,
        "user": "postgres", "query": long_sql, "blob": long
    }]);
    let request = json!({"messages":[
        {"update_data_model":{"value":{}}},
        {"update_components":{"components":[
            {"id":"root","component":"Section","title":"Content","children":["a","b"]},
            {"id":"a","component":"Table","caption":"A","rows":rows_a,"columns":[
                {"key":"pid","label":"PID","align":"end"},
                {"key":"state","label":"State"},
                {"key":"db","label":"Database"},
                {"key":"cpu","label":"CPU","align":"end"},
                {"key":"mem","label":"Memory","align":"end"},
                {"key":"user","label":"User"},
                {"key":"query","label":"Query","monospace":true},
                {"key":"blob","label":"Blob","monospace":true}]},
            {"id":"b","component":"Table","caption":"B","rows":[{"name":"connections","n":42}],"columns":[
                {"key":"name","label":"Name"},{"key":"n","label":"Count","align":"end"}]}
        ]}},{"update_view":{"content":["root"]}}
    ]});
    let mut cli = start_afui(request);
    let stderr = cli.stderr.take().unwrap();
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufRead::lines(std::io::BufReader::new(stderr)).map_while(Result::ok) {
            if let Ok(value) = serde_json::from_str::<Value>(&line)
                && let Some(url) = find_http_url(&value)
            {
                let _ = sender.send(url);
                break;
            }
        }
    });
    let (mut cdp, page) = connect_browser(&mut browser, profile.path()).await;
    let url = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
    cdp.command("Page.navigate", json!({"url":url}), Some(&page))
        .await;
    timeout(Duration::from_secs(20), async {
        while cdp
            .evaluate(
                &page,
                "document.documentElement.dataset.rendererReady === 'true'",
            )
            .await
            != true
        {
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let single_line = r#"(() => [...document.querySelectorAll('view-table th, view-table td[data-align=end]')].every(cell => {
      const range = document.createRange();
      range.selectNodeContents(cell);
      const lineHeight = parseFloat(getComputedStyle(cell).fontSize) * 1.5;
      return range.getBoundingClientRect().height <= lineHeight * 1.6;
    }))()"#;
    // A panel has one scroll, the page's own, so a table wider than the room is reached by scrolling the page sideways.
    let scrolls = r#"(() => {
      const page = document.scrollingElement;
      if (!(page.scrollWidth > page.clientWidth)) return false;
      window.scrollTo({left: page.scrollWidth, behavior: "instant"});
      const last = document.querySelector('view-table th:last-child').getBoundingClientRect();
      const reached = last.right <= page.clientWidth + 1 && last.right > 0;
      window.scrollTo({left: 0, behavior: "instant"});
      return reached;
    })()"#;
    for width in [360, 420] {
        cdp.command(
            "Emulation.setDeviceMetricsOverride",
            json!({"width":width,"height":800,"deviceScaleFactor":1,"mobile":false}),
            Some(&page),
        )
        .await;
        assert_eq!(
            cdp.evaluate(&page, single_line).await,
            true,
            "{width}px: headers and numeric cells stay on one line"
        );
        assert_eq!(
            cdp.evaluate(&page, scrolls).await,
            true,
            "{width}px: table A is reached by scrolling the page sideways to its last column"
        );
    }
    cdp.command(
        "Emulation.setDeviceMetricsOverride",
        json!({"width":1280,"height":900,"deviceScaleFactor":1,"mobile":false}),
        Some(&page),
    )
    .await;
    assert_eq!(cdp.evaluate(&page, single_line).await, true);
    assert_eq!(
        cdp.evaluate(
            &page,
            r#"(() => {
              const cell = document.querySelector('view-table td[data-column=query]');
              const table = document.querySelector('view-table table');
              const height = cell.getBoundingClientRect().height;
              const lineHeight = parseFloat(getComputedStyle(cell).lineHeight) || 16;
              return cell.getBoundingClientRect().width < 600 && height > lineHeight * 2 && table.getBoundingClientRect().width < 2400;
            })()"#,
        )
        .await,
        true,
        "a long monospace cell wraps at its cap instead of widening the table"
    );
    cdp.command(
        "Emulation.clearDeviceMetricsOverride",
        json!({}),
        Some(&page),
    )
    .await;
    let _ = cli.kill();
    let _ = cli.wait();
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn table_selection_follows_the_data_model_and_respects_text_selection() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, page) = connect_browser(&mut browser, profile.path()).await;
    table_harness(&mut cdp, &page).await;
    let batch = json!([{"update_components":{"components":[
        {"id":"root","component":"Section","title":"Content","children":["plain","t","probe"]},
        {"id":"plain","component":"Table","rows":[{"pid":1}],"columns":[{"key":"pid","label":"PID"}]},
        {"id":"t","component":"Table","row_key":"pid","selection":{"@path":"/selected"},"rows":{"@path":"/rows"},
            "columns":[{"key":"pid","label":"PID","align":"end"},{"key":"name","label":"Name"}]},
        {"id":"probe","component":"Button","label":"Probe","action":{"event":{"name":"probe","context":{"selected":{"@path":"/selected"}}}}},
    ]}},{"update_view":{"content":["root"]}},
    {"update_data_model":{"value":{"selected":null,"rows":[{"pid":10,"name":"a"},{"pid":20,"name":"b"},{"pid":30,"name":"c"}]}}}]);
    cdp.evaluate(&page, &format!("window.batch({batch});true"))
        .await;
    let model = r#"(() => { document.querySelector('view-basic-button button').click();
      const selected = JSON.stringify(window.lastMessage.context.selected);
      window.action.resolve({message:'ok'});
      return selected; })()"#;
    let state = |index: usize| {
        format!(
            "(() => {{ const r = document.querySelectorAll('view-table[data-selectable=true] tbody tr')[{index}]; return r.dataset.selected + ':' + r.getAttribute('aria-selected'); }})()"
        )
    };
    assert_eq!(
        cdp.evaluate(&page, "document.querySelector('view-table:not([data-selectable]) tr[tabindex]') === null && document.querySelector('view-table:not([data-selectable]) tbody tr').dataset.selected === undefined").await,
        true,
        "a table without selection stays read-only"
    );
    cdp.evaluate(
        &page,
        "document.querySelectorAll('view-table[data-selectable=true] tbody tr')[1].click();true",
    )
    .await;
    assert_eq!(cdp.evaluate(&page, &state(1)).await, "true:true");
    assert_eq!(cdp.evaluate(&page, model).await, "20");
    cdp.evaluate(
        &page,
        "document.querySelectorAll('view-table[data-selectable=true] tbody tr')[1].click();true",
    )
    .await;
    assert_eq!(cdp.evaluate(&page, &state(1)).await, "false:false");
    assert_eq!(cdp.evaluate(&page, model).await, "null");
    // Keyboard: ArrowDown moves focus, Enter selects.
    cdp.evaluate(&page, r#"(() => {
      const rows = document.querySelectorAll('view-table[data-selectable=true] tbody tr');
      rows[0].focus();
      rows[0].dispatchEvent(new KeyboardEvent('keydown', {key:'ArrowDown', bubbles:true}));
      document.activeElement.dispatchEvent(new KeyboardEvent('keydown', {key:'Enter', bubbles:true}));
    })()"#).await;
    assert_eq!(cdp.evaluate(&page, &state(1)).await, "true:true");
    assert_eq!(cdp.evaluate(&page, model).await, "20");
    // A refresh that keeps the key keeps the highlight; one that drops it clears it without rewriting the model.
    cdp.evaluate(&page, "window.batch([{update_data_model:{path:'/rows',value:[{pid:5,name:'z'},{pid:20,name:'b2'}]}}]);true").await;
    assert_eq!(cdp.evaluate(&page, &state(1)).await, "true:true");
    assert_eq!(cdp.evaluate(&page, &state(0)).await, "false:false");
    cdp.evaluate(
        &page,
        "window.batch([{update_data_model:{path:'/rows',value:[{pid:5,name:'z'}]}}]);true",
    )
    .await;
    assert_eq!(cdp.evaluate(&page, &state(0)).await, "false:false");
    assert_eq!(cdp.evaluate(&page, model).await, "20");
    // External reset to null clears; external initialisation highlights.
    cdp.evaluate(
        &page,
        "window.batch([{update_data_model:{path:'/selected',value:5}}]);true",
    )
    .await;
    assert_eq!(cdp.evaluate(&page, &state(0)).await, "true:true");
    // A non-collapsed text selection inside the table suppresses the toggle.
    cdp.evaluate(&page, r#"(() => {
      const cell = document.querySelectorAll('view-table[data-selectable=true] tbody tr')[0].cells[1];
      getSelection().selectAllChildren(cell);
    })()"#).await;
    cdp.evaluate(
        &page,
        "document.querySelectorAll('view-table[data-selectable=true] tbody tr')[0].click();true",
    )
    .await;
    assert_eq!(cdp.evaluate(&page, &state(0)).await, "true:true");
    assert_eq!(cdp.evaluate(&page, model).await, "5");
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn conditional_fields_retain_values_and_link_descriptions() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, page) = connect_browser(&mut browser, profile.path()).await;
    cdp.evaluate(
        &page,
        r#"window.calls = [];
      window.afui = {connect(options) {
        // The session stamps each write of the Provider with its revision, and each replacement with the edits it holds.
        {let r=0;const d=options.onMessage;options.onMessage=m=>d(m&&m.replace?{...m,replace:{revision:++r,edits:0,...m.replace}}:m&&m.update_data_model?{...m,update_data_model:{revision:++r,...m.update_data_model}}:m);}
        options.onRestart();
        options.onReady();
        // What comes before the viewer is started is not drawn.
        options.onMessage({update_data_model:{value:{}}});
        let begun = false;
        window.replay = messages => {
          if (begun) messages.forEach(message => options.onMessage(message));
          else { begun = true; options.onMessage({replace:{messages}}); }
        };
        return {sendMessage(message) { if (message.fault) window.calls.push(message); else (window.edits = window.edits || []).push(message.edit); }, request: async args => { window.calls.push(args); return {}; }};
      }};
      const app = document.createElement('div'); app.id = 'app'; document.body.append(app);"#,
    )
    .await;
    cdp.evaluate(&page, &renderer_script()).await;
    let initial = json!([{"update_data_model":{"value":{"choices":[],"help":"Enter a custom value","items":[{"value":"one"},{"value":"two"}]}}},{"update_components":{"components":[
        {"id":"root","component":"Section","title":"Content","children":["choice","field","submit","broken","list"]},
        {"id":"choice","component":"ChoiceInput","multiple":true,
         "options":[{"value":"other","label":"Other"}],"value":{"@path":"/choices"}},
        {"id":"field","component":"TextInput","label":"Custom","@checks":[{"condition":{"@call":"required","args":{"value":{"@path":"/custom"}}},"message":"Required"}],"value":{"@path":"/custom"},"description":{"@path":"/help"},
         "visible":{"@call":"contains","args":{"items":{"@path":"/choices"},"item":"other"}}},
        {"id":"submit","component":"Button","label":"Save","action":{"event":{"name":"save"}},
         "@checks":[{"condition":{"@call":"if","args":{
            "condition":{"@call":"contains","args":{"items":{"@path":"/choices"},"item":"other"}},
            "then":{"@call":"required","args":{"value":{"@path":"/custom"}}},
            "else":true
         }},"message":"Required"}]},
        {"id":"broken","component":"Text","text":"Still visible","visible":{"@call":"format_string","args":{"value":"{check}","with":{"check":{"@call":"regex","args":{"value":"","pattern":"("}}}}}},
        {"id":"list","component":"List","children":{"each":{"@path":"/items"},"component":"item"}},
        {"id":"item","component":"TextInput","label":"Item","value":{"@item":"/value"},"description":"Item help"}
    ]}},{"update_view":{"content":["root"]}}]);
    cdp.evaluate(&page, &format!("window.replay({initial})"))
        .await;
    let observed = cdp
        .evaluate(
            &page,
            r#"(() => {
      const field = document.querySelector('[data-view-id=field]');
      const choice = document.querySelector('[data-view-id=choice] [role=checkbox]');
      const input = field.querySelector('input');
      const description = field.querySelector('.view-field-description');
      const button = document.querySelector('[data-view-id=submit] button');
      const enabledWhileHidden = !button.disabled;
      const failedConditionVisible = !document.querySelector('[data-view-id=broken]').hidden;
      const itemDescriptions = [...document.querySelectorAll('[data-view-id=item] input')];
      const distinctDescriptions = itemDescriptions.length === 2
        && new Set(itemDescriptions.map(item => item.getAttribute('aria-describedby'))).size === 2;
      const initiallyHidden = field.hidden;
      choice.click();
      const shown = !field.hidden;
      const disabledWhileEmpty = button.disabled;
      input.value = 'retained';
      input.dispatchEvent(new Event('input'));
      choice.click();
      const hiddenAgain = field.hidden;
      choice.click();
      window.replay([{update_data_model:{path:'/help', value:''}}]);
      return {initiallyHidden, shown, hiddenAgain, value: input.value, enabledWhileHidden,
              disabledWhileEmpty, failedConditionVisible, distinctDescriptions,
              linked: input.getAttribute('aria-describedby') === description.id,
              descriptionHidden: description.hidden, calls: window.calls.length,
              reported: window.calls.map(call => call.fault?.code)};
    })()"#,
        )
        .await;
    assert_eq!(
        observed,
        json!({
            "initiallyHidden":true,"shown":true,"hiddenAgain":true,"value":"retained",
            "linked":true,"descriptionHidden":true,"calls":1,"reported":["view_expression_error"],
            "enabledWhileHidden":true,"disabledWhileEmpty":true,"failedConditionVisible":true,"distinctDescriptions":true
        })
    );
    let rejected = cdp
        .evaluate(
            &page,
            r#"(() => {
      window.replay([{update_components:{components:[
        {id:'field', component:'TextInput', '@catalogId':'unsupported-catalog'}
      ]}}]);
      return window.calls.at(-1).fault;
    })()"#,
        )
        .await;
    assert_eq!(rejected["fatal"], true);
    assert_eq!(rejected["code"], "view_validation_failed");
    assert_eq!(
        rejected["path"],
        "/messages/0/update_components/components/0/@catalogId"
    );
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn table_sorts_raw_values_and_preserves_selection_across_refresh() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, page) = connect_browser(&mut browser, profile.path()).await;
    table_harness(&mut cdp, &page).await;
    let batch = json!([{"update_data_model":{"value":{"selected":0,"sort":null,"rows":[
        {"total_bytes":880803840,"time":"2026-01-02T08:00:00.000001+08:00"},
        {"total_bytes":900,"time":"2026-01-02T00:00:00Z"},
        {"total_bytes":null,"time":"2026-01-02T00:00:00.500Z"}
    ]}}},{"update_components":{"components":[{"id":"root","component":"Section","title":"Content","children":["table","probe"]},
        {"id":"table","component":"Table","sort":{"@path":"/sort"},"selection":{"@path":"/selected"},"rows":{"@path":"/rows"},
            "columns":[
                {"key":"total_bytes","label":"Size","text":{"@call":"format_quantity","args":{"value":{"@item":"/total_bytes"},"unit":"byte"}}},
                {"key":"time","label":"Time"}
            ]},
        {"id":"probe","component":"Button","label":"Probe","action":{"event":{
            "name":"probe","context":{"sort":{"@path":"/sort"},"selected":{"@path":"/selected"}}
        }}}
    ]}},{"update_view":{"content":["root"]}}]);
    cdp.evaluate(&page, &format!("window.batch({batch}); true"))
        .await;
    let inspect = r#"(() => {
        document.querySelector('view-basic-button button').click();
        const context = window.lastMessage.context;
        window.action.resolve({});
        return {order:[...document.querySelectorAll('tbody tr')].map(row => row.dataset.rowKey),
                selected:document.querySelector('tr[aria-selected=true]')?.dataset.rowKey,
                sort:context.sort};
    })()"#;
    let bytes = "document.querySelector('th[data-column=total_bytes] button').click();true";
    assert_eq!(
        cdp.evaluate(
            &page,
            "document.querySelector('tbody td').title.includes('880,803,840')"
        )
        .await,
        true
    );
    cdp.evaluate(&page, bytes).await;
    assert_eq!(
        cdp.evaluate(&page, inspect).await,
        json!({"order":["1","0","2"],"selected":"0","sort":{"key":"total_bytes","direction":"ascending"}})
    );
    assert_eq!(
        cdp.evaluate(
            &page,
            "document.querySelector('th[data-column=total_bytes]').getAttribute('aria-sort')"
        )
        .await,
        "ascending"
    );
    assert_eq!(
        cdp.evaluate(
            &page,
            r#"(() => {
        const rows = document.querySelectorAll('tbody tr');
        rows[0].focus();
        rows[0].dispatchEvent(new KeyboardEvent('keydown', {key:'ArrowDown', bubbles:true}));
        return document.activeElement.dataset.rowKey;
    })()"#
        )
        .await,
        "0"
    );
    cdp.evaluate(&page, bytes).await;
    assert_eq!(
        cdp.evaluate(&page, inspect).await,
        json!({"order":["0","1","2"],"selected":"0","sort":{"key":"total_bytes","direction":"descending"}})
    );
    cdp.evaluate(&page, bytes).await;
    assert_eq!(
        cdp.evaluate(&page, inspect).await,
        json!({"order":["0","1","2"],"selected":"0","sort":null})
    );
    cdp.command(
        "Emulation.setDeviceMetricsOverride",
        json!({"width":400,"height":700,"deviceScaleFactor":1,"mobile":false}),
        Some(&page),
    )
    .await;
    assert_eq!(
        cdp.evaluate(
            &page,
            r#"(() => {
        const menu = document.querySelector('.view-table-sort select');
        menu.value = '1:ascending';
        menu.dispatchEvent(new Event('change'));
        return menu.checkVisibility()
    })()"#
        )
        .await,
        true
    );
    assert_eq!(
        cdp.evaluate(&page, inspect).await,
        json!({"order":["1","0","2"],"selected":"0","sort":{"key":"time","direction":"ascending"}})
    );
    cdp.evaluate(
        &page,
        "window.batch([{update_data_model:{path:'/rows/2/time',value:'2026-01-01T23:00:00Z'}}]);true",
    )
    .await;
    assert_eq!(
        cdp.evaluate(&page, inspect).await,
        json!({"order":["2","1","0"],"selected":"0","sort":{"key":"time","direction":"ascending"}})
    );
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn quantity_and_datetime_inputs_write_standard_values() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, page) = connect_browser(&mut browser, profile.path()).await;
    cdp.command(
        "Emulation.setTimezoneOverride",
        json!({"timezoneId":"America/New_York"}),
        Some(&page),
    )
    .await;
    cdp.evaluate(
        &page,
        "Object.defineProperty(navigator, 'languages', {value:['en-US']});true",
    )
    .await;
    table_harness(&mut cdp, &page).await;
    let batch = json!([{"update_data_model":{"value":{"temperature":0,"slider":0,"bytes":512,"time":"2026-11-30T01:30:00Z"}}},{"update_components":{"components":[{"id":"root","component":"Section","title":"Content","children":["temperature","slider","bytes","time","probe"]},
        {"id":"temperature","component":"NumberInput","label":"Temperature","unit":"celsius","value":{"@path":"/temperature"}},
        {"id":"bytes","component":"NumberInput","label":"Size","unit":"byte","value":{"@path":"/bytes"}},
        {"id":"slider","component":"NumberInput","label":"Temperature","min":0,"max":100,"step":1,"unit":"celsius","value":{"@path":"/slider"}},
        {"id":"time","component":"DateTimeInput","kind":"date_time","value":{"@path":"/time"}},
        {"id":"probe","component":"Button","label":"Probe","action":{"event":{"name":"probe","context":{
            "temperature":{"@path":"/temperature"},"slider":{"@path":"/slider"},"bytes":{"@path":"/bytes"},"time":{"@path":"/time"}
        }}}}
    ]}},{"update_view":{"content":["root"]}}]);
    cdp.evaluate(&page, &format!("window.batch({batch}); true"))
        .await;
    let edit = r#"(() => {
        const set = (id, next) => {
            const input = document.querySelector(id), previous = input.value;
            input.value = next; input.dispatchEvent(new Event('input'));
            return previous;
        };
        const temperature = set('[data-view-id=temperature] input', '68');
        const slider = set('[data-view-id=slider] input', '68');
        const bytes = set('[data-view-id=bytes] input', '1024');
        const time = set('[data-view-id=time] input[type=time]', '21:30');
        document.querySelector('view-basic-button button').click();
        const model = window.lastMessage.context; window.action.resolve({});
        return {temperature,slider,bytes,time,model};
    })()"#;
    assert_eq!(
        cdp.evaluate(&page, edit).await,
        json!({"temperature":"32","slider":"32","bytes":"512","time":"20:30",
        "model":{"temperature":20,"slider":20,"bytes":1024,"time":"2026-11-29T21:30:00-05:00"}})
    );
    shutdown_browser(&mut cdp, &mut browser).await;
}

/// Wait until `expression` is true in the page, for as long as a slow machine may take.
async fn eventually(cdp: &mut Cdp, page: &str, expression: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if cdp.evaluate(page, expression).await == json!(true) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "never true in the page: {expression}"
        );
        sleep(Duration::from_millis(50)).await;
    }
}

async fn save_screenshot(cdp: &mut Cdp, page: &str, name: &str) {
    let screenshot = cdp
        .command(
            "Page.captureScreenshot",
            json!({"format":"png","captureBeyondViewport":true}),
            Some(page),
        )
        .await;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/screenshots")
        .join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, decode_base64(screenshot["data"].as_str().unwrap())).unwrap();
}

/// A person fills in the built-in question template, reloads the page and finds it as they left
/// it, sees what the Provider writes over a field, and submits with the last thing they typed.
#[cfg(feature = "cli")]
#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn ask_keeps_what_was_typed_across_a_reload_and_shows_what_the_provider_writes() {
    use agent_first_ui::{Outcome, UiHost, template::ShowSnapshot, view::ViewHostContext};

    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let registry = workspace.path().join("registry");
    std::fs::create_dir_all(&registry).unwrap();
    let host = UiHost::bind_local().await.unwrap();
    let request = json!({"questions":[
        {"id":"plan","question":"Which plan?","options":[{"id":"yes","label":"Ship it"},{"id":"no","label":"Hold"}],"allow_custom":true},
        {"id":"why","question":"Why?"}
    ]});
    let active = ShowSnapshot {
        rendered: agent_first_ui::template::COMMAND_TEMPLATES
            .preset("ask")
            .unwrap()
            .prepare(
                request,
                Some(&agent_first_ui::TemplateContract {
                    name: "ask".into(),
                    version: agent_first_ui::UiVersion::new(1, 0),
                }),
            )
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
    let renderer: agent_first_ui::view::ViewRenderer = (**active.session()).clone();
    let panel = renderer.default_panel().to_owned();
    let outcome = tokio::spawn(async move { active.wait().await });

    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, page) = connect_browser(&mut browser, profile.path()).await;
    cdp.command(
        "Emulation.setDeviceMetricsOverride",
        json!({"width":900,"height":900,"deviceScaleFactor":1,"mobile":false}),
        Some(&page),
    )
    .await;
    cdp.command(
        "Page.navigate",
        json!({"url": entry.endpoint.logical_url_secret().unwrap()}),
        Some(&page),
    )
    .await;
    eventually(
        &mut cdp,
        &page,
        "document.querySelectorAll('textarea').length === 2",
    )
    .await;

    // The person chooses, writes and moves on; nothing is submitted.
    cdp.evaluate(
        &page,
        r#"(() => {
          document.querySelector('[data-view-id=choices_0] [role=radio][data-value=yes]').click();
          const field = document.querySelector('[data-view-id=written_1] textarea');
          field.focus();
          field.value = 'Because the tests pass';
          field.dispatchEvent(new Event('input', {bubbles: true}));
          field.blur();
          return true;
        })()"#,
    )
    .await;
    // The page reports on its own: no wait for a pause, because focus left the field.
    sleep(Duration::from_millis(400)).await;
    save_screenshot(&mut cdp, &page, "ask-filled-in.png").await;

    // The same tab opens the page again: it is the same viewer, and what it typed is still there.
    cdp.command("Page.reload", json!({}), Some(&page)).await;
    eventually(
        &mut cdp,
        &page,
        r#"document.querySelector('[data-view-id=written_1] textarea')?.value === 'Because the tests pass'
            && document.querySelector('[data-view-id=choices_0] [role=radio][data-value=yes]')?.getAttribute('aria-checked') === 'true'"#,
    )
    .await;
    save_screenshot(&mut cdp, &page, "ask-after-reload.png").await;

    // What the Provider writes over a field is what the person sees, whatever they had typed there.
    renderer
        .send(
            &panel,
            &[json!({"update_data_model":{"path":"/answers/1/text","value":"Written by the Provider"}})],
        )
        .unwrap();
    eventually(
        &mut cdp,
        &page,
        "document.querySelector('[data-view-id=written_1] textarea')?.value === 'Written by the Provider'",
    )
    .await;
    // The person's other edits were not touched.
    assert_eq!(
        cdp.evaluate(
            &page,
            "document.querySelector('[data-view-id=choices_0] [role=radio][data-value=yes]').getAttribute('aria-checked') === 'true'"
        )
        .await,
        json!(true)
    );
    save_screenshot(&mut cdp, &page, "ask-provider-write.png").await;

    // A write larger than one WebSocket message travels in pieces and reaches the page whole.
    let long = "x".repeat(5 * 1024 * 1024 / 2);
    renderer
        .send(
            &panel,
            &[json!({"update_data_model":{"path":"/answers/1/text","value":long}})],
        )
        .unwrap();
    eventually(
        &mut cdp,
        &page,
        &format!(
            "document.querySelector('[data-view-id=written_1] textarea')?.value.length === {}",
            long.len()
        ),
    )
    .await;

    // The person types over it and submits at once: the last thing typed goes out with the submit.
    cdp.evaluate(
        &page,
        r#"(() => {
          const field = document.querySelector('[data-view-id=written_1] textarea');
          field.value = 'Typed just before submitting';
          field.dispatchEvent(new Event('input', {bubbles: true}));
          document.querySelector('[data-view-id=submit] button').click();
          return true;
        })()"#,
    )
    .await;
    let outcome = timeout(Duration::from_secs(20), outcome)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Outcome::Completed(done) = outcome else {
        panic!("expected a completed show");
    };
    let answers = &done.action["context"]["answers"];
    assert_eq!(answers[0]["choice"], json!("yes"));
    assert_eq!(answers[0]["text"], "");
    assert_eq!(answers[1]["text"], "Typed just before submitting");
    shutdown_browser(&mut cdp, &mut browser).await;
}

/// The renderer with a hook that lets the executor read the view's data model.
fn conformance_renderer() -> String {
    let source = test_renderer_source(json!({}));
    let body = source
        .strip_suffix("})();")
        .expect("the renderer is one function");
    format!("{body}window.__conformance={{view:()=>currentView}};}})();")
}

/// Every case of the conformance suite, from the manifest, against the web renderer in a real browser.
#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn renderer_conformance_cases() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, _idle) = connect_browser(&mut browser, profile.path()).await;
    let executor = include_str!("support/renderer_executor.js");
    let catalog: Value =
        serde_json::from_str(include_str!("../spec/afui-session-v2/errors.json")).unwrap();
    let install = format!("window.__executor.install({});true", catalog["errors"]);
    // The floor every page stands on (it holds the baseline of every theme parameter), then the renderer's stylesheet.
    let stylesheet = format!(
        "{{for (const text of [{}, {}]) {{const style = document.createElement('style'); style.textContent = text; document.head.append(style);}}}}",
        json!(agent_first_ui::page_base_style_source()),
        json!(include_str!("../src/view/page.css"))
    );
    let mut failures = Vec::new();
    let cases = conformance::cases();
    assert!(!cases.is_empty(), "the manifest lists no case");
    for case in &cases {
        let target = cdp
            .command("Target.createTarget", json!({"url":"about:blank"}), None)
            .await;
        let attached = cdp
            .command(
                "Target.attachToTarget",
                json!({"targetId":target["targetId"],"flatten":true}),
                None,
            )
            .await;
        let session = attached["sessionId"].as_str().unwrap().to_owned();
        cdp.command("Page.enable", json!({}), Some(&session)).await;
        cdp.command("Runtime.enable", json!({}), Some(&session))
            .await;
        let viewport = &case.body["viewport"];
        cdp.command(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": viewport["width"].as_u64().unwrap_or(800),
                "height": viewport["height"].as_u64().unwrap_or(600),
                "deviceScaleFactor": 1,
                "mobile": false,
            }),
            Some(&session),
        )
        .await;
        cdp.command(
            "Emulation.setFocusEmulationEnabled",
            json!({"enabled": true}),
            Some(&session),
        )
        .await;
        cdp.evaluate(&session, &stylesheet).await;
        cdp.evaluate(&session, executor).await;
        cdp.evaluate(&session, &install).await;
        cdp.evaluate(&session, &conformance_renderer()).await;
        let outcome = cdp
            // Parsed in the page: an object literal would read a `__proto__` key as the prototype, not as data.
            .evaluate(
                &session,
                &format!(
                    "window.__executor.run(JSON.parse({}))",
                    Value::String(case.body.to_string())
                ),
            )
            .await;
        for failure in outcome
            .as_array()
            .expect("the executor returns its failures")
        {
            failures.push(format!(
                "{}: {}",
                case.path,
                failure.as_str().unwrap_or("?")
            ));
        }
        cdp.command(
            "Target.closeTarget",
            json!({"targetId": target["targetId"]}),
            None,
        )
        .await;
    }
    shutdown_browser(&mut cdp, &mut browser).await;
    assert!(
        failures.is_empty(),
        "{} conformance failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The theme conformance suite: where a theme puts the page.
mod theme_conformance {
    use std::path::PathBuf;

    use agent_first_ui::theme::{Scheme, Theme, generate::expected_value, resolve_theme};
    use serde_json::Value;

    pub fn root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("spec/afui-view-v1/conformance/theme")
    }

    pub fn read(path: &str) -> Value {
        serde_json::from_str(&std::fs::read_to_string(root().join(path)).unwrap()).unwrap()
    }

    pub fn theme(path: &str) -> Theme {
        Theme::from_json(&std::fs::read_to_string(root().join(path)).unwrap()).unwrap()
    }

    /// The host theme a page receives for `path`: the CSS projection of the resolved theme.
    pub fn tokens(path: &str) -> Value {
        serde_json::to_value(resolve_theme(&theme(path), Scheme::Light).css_tokens()).unwrap()
    }

    /// A case's rows with the value the page must draw: the resolved value, or the baseline's
    /// where the case says the group is the platform's.
    pub fn rows(case: &Value) -> Value {
        let baseline = resolve_theme(&Theme::baseline(), Scheme::Light);
        let rows: Vec<Value> = case["expect"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                let mut row = row.clone();
                row["value"] = match &row["expected"] {
                    Value::String(platform) if platform == "platform" => serde_json::json!(
                        expected_value(
                            row["measure"].as_str().unwrap(),
                            row["param"].as_str().unwrap(),
                            &baseline
                        )
                        .unwrap()
                    ),
                    value => value.clone(),
                };
                row
            })
            .collect();
        Value::Array(rows)
    }
}

async fn theme_page(cdp: &mut Cdp, viewport: &Value) -> (String, Value) {
    let target = cdp
        .command("Target.createTarget", json!({"url":"about:blank"}), None)
        .await;
    let attached = cdp
        .command(
            "Target.attachToTarget",
            json!({"targetId":target["targetId"],"flatten":true}),
            None,
        )
        .await;
    let session = attached["sessionId"].as_str().unwrap().to_owned();
    cdp.command("Page.enable", json!({}), Some(&session)).await;
    cdp.command("Runtime.enable", json!({}), Some(&session))
        .await;
    cdp.command(
        "Emulation.setDeviceMetricsOverride",
        json!({
            "width": viewport["width"].as_u64().unwrap_or(800),
            "height": viewport["height"].as_u64().unwrap_or(600),
            "deviceScaleFactor": 1,
            "mobile": false,
        }),
        Some(&session),
    )
    .await;
    cdp.command(
        "Emulation.setFocusEmulationEnabled",
        json!({"enabled": true}),
        Some(&session),
    )
    .await;
    // The floor every page stands on, with the baseline of every parameter, then the renderer's own stylesheet.
    for sheet in [
        agent_first_ui::page_base_style_source(),
        include_str!("../src/view/page.css"),
    ] {
        cdp.evaluate(
            &session,
            &format!(
                "{{const style = document.createElement('style'); style.textContent = {}; document.head.append(style);}}",
                json!(sheet)
            ),
        )
        .await;
    }
    cdp.evaluate(&session, include_str!("support/theme_executor.js"))
        .await;
    cdp.evaluate(&session, "window.__themeExecutor.install();true")
        .await;
    cdp.evaluate(&session, &conformance_renderer()).await;
    (session, target["targetId"].clone())
}

/// Every case of the theme conformance suite, from its manifest: a sample view under a theme, measured against the
/// parameters the theme resolves to.
#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn theme_conformance_cases() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, _idle) = connect_browser(&mut browser, profile.path()).await;
    let manifest = theme_conformance::read("manifest.json");
    let cases = manifest["cases"].as_array().unwrap();
    assert!(!cases.is_empty(), "the manifest lists no case");
    let mut failures = Vec::new();
    for entry in cases {
        let path = entry["path"].as_str().unwrap();
        let case = theme_conformance::read(path);
        let view = theme_conformance::read(case["view"].as_str().unwrap());
        let (session, target) = theme_page(&mut cdp, &view["viewport"]).await;
        let tokens = theme_conformance::tokens(case["theme"].as_str().unwrap());
        cdp.evaluate(
            &session,
            &format!("window.__themeExecutor.setTheme({tokens});true"),
        )
        .await;
        cdp.evaluate(
            &session,
            &format!(
                "window.__themeExecutor.show(JSON.parse({}));true",
                Value::String(view["messages"].to_string())
            ),
        )
        .await;
        sleep(Duration::from_millis(150)).await;
        let rows = theme_conformance::rows(&case);
        let outcome = cdp
            .evaluate(
                &session,
                &format!(
                    "window.__themeExecutor.measure(JSON.parse({}))",
                    Value::String(rows.to_string())
                ),
            )
            .await;
        for failure in outcome
            .as_array()
            .expect("the executor returns its failures")
        {
            failures.push(format!("{path}: {}", failure.as_str().unwrap_or("?")));
        }
        // Switching back to the empty theme leaves no variable of this one on the root element.
        cdp.evaluate(&session, "window.__themeExecutor.setTheme({});true")
            .await;
        let left = cdp
            .evaluate(
                &session,
                "[...document.documentElement.style].filter(name => name.startsWith('--afui-')).length",
            )
            .await;
        if left != json!(0) {
            failures.push(format!(
                "{path}: {left} variables left after the empty theme"
            ));
        }
        cdp.command("Target.closeTarget", json!({"targetId": target}), None)
            .await;
    }
    shutdown_browser(&mut cdp, &mut browser).await;
    assert!(
        failures.is_empty(),
        "{} theme conformance failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Under a coarse pointer a small control answers over the contract's hit area while it keeps the size its theme gives it.
#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn theme_hit_area_under_a_coarse_pointer() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, _idle) = connect_browser(&mut browser, profile.path()).await;
    let case = theme_conformance::read("interaction/hit-area.json");
    let (session, _target) = theme_page(&mut cdp, &case["viewport"]).await;
    cdp.command(
        "Emulation.setTouchEmulationEnabled",
        json!({"enabled": true, "maxTouchPoints": 1}),
        Some(&session),
    )
    .await;
    let theme_path = case["theme"].as_str().unwrap();
    let tokens = theme_conformance::tokens(theme_path);
    cdp.evaluate(
        &session,
        &format!("window.__themeExecutor.setTheme({tokens});true"),
    )
    .await;
    cdp.evaluate(
        &session,
        &format!(
            "window.__themeExecutor.show(JSON.parse({}));true",
            Value::String(case["messages"].to_string())
        ),
    )
    .await;
    sleep(Duration::from_millis(150)).await;
    let resolved = agent_first_ui::theme::resolve_theme(
        &theme_conformance::theme(theme_path),
        agent_first_ui::theme::Scheme::Light,
    );
    for expect in case["expect"].as_array().unwrap() {
        let area = cdp
            .evaluate(
                &session,
                &format!(
                    "JSON.stringify(window.__themeExecutor.hitArea({}, {}))",
                    expect["component"], expect["part"]
                ),
            )
            .await;
        let area: Value = serde_json::from_str(area.as_str().unwrap()).unwrap();
        assert_eq!(
            area["coarse"], true,
            "the page must see a coarse pointer: {area}"
        );
        let drawn = agent_first_ui::theme::generate::expected_value(
            "height",
            expect["drawn_height_param"].as_str().unwrap(),
            &resolved,
        )
        .unwrap();
        assert!(
            (area["drawn"].as_f64().unwrap() - drawn).abs() < 0.5,
            "drawn as the theme says: {area}"
        );
        let minimum = expect["hit_min_pt"].as_f64().unwrap();
        assert!(
            area["height"].as_f64().unwrap() >= minimum - 1.0,
            "hit area height: {area}"
        );
        assert!(
            area["width"].as_f64().unwrap() >= minimum - 1.0,
            "hit area width: {area}"
        );
    }
    shutdown_browser(&mut cdp, &mut browser).await;
}

#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn segmented_forms_fit_the_label_column_to_its_content() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, _idle) = connect_browser(&mut browser, profile.path()).await;
    let (session, _target) = theme_page(&mut cdp, &json!({"width": 860, "height": 500})).await;
    let messages = json!([
        {"update_data_model":{"value":{"seed":1,"name":"draft"}}},
        {"update_components":{"components":[
            {"id":"generate","component":"Section","title":"Generate","children":["form"]},
            {"id":"clips","component":"Section","title":"Clips","children":["items"]},
            {"id":"items","component":"List","children":["clip"]},
            {"id":"clip","component":"Item","title":"Example","actions":["delete"]},
            {"id":"delete","component":"Button","label":"Delete","icon":"delete","action":{"event":{"name":"delete"}}},
            {"id":"form","component":"Form","children":["name","seed"]},
            {"id":"name","component":"TextInput","label":"Prompt","value":{"@path":"/name"}},
            {"id":"seed","component":"NumberInput","label":"Seed","value":{"@path":"/seed"}}
        ]}},
        {"update_view":{"content":["generate","clips"]}}
    ]);
    cdp.evaluate(
        &session,
        &format!("window.__themeExecutor.show({messages});true"),
    )
    .await;
    sleep(Duration::from_millis(150)).await;
    let fits = cdp.evaluate(
        &session,
        r#"(() => {
          const form = document.querySelector('view-form');
          const cards = [...document.querySelectorAll('view-panel > [data-part=body] > view-section')];
          const controls = [...form.querySelectorAll('[data-part=control]')];
          const labels = [...form.querySelectorAll('[data-part=label]')];
          const range = document.createRange();
          const labelWidth = Math.max(...labels.map(label => {
            range.selectNodeContents(label);
            return Math.ceil(range.getBoundingClientRect().width);
          }));
          const button = document.querySelector('view-item [data-part=more]');
          const glyph = button.querySelector('svg').getBoundingClientRect();
          const bounds = button.getBoundingClientRect();
          const centered = Math.abs(bounds.x + bounds.width / 2 - glyph.x - glyph.width / 2) < 1
            && Math.abs(bounds.y + bounds.height / 2 - glyph.y - glyph.height / 2) < 1;
          return bounds.width === bounds.height && parseFloat(getComputedStyle(button).borderRadius) >= bounds.width / 2
            && centered && form.dataset.layout === 'wide' && cards.length === 2 && controls.length === 2
            && cards.every(card => parseFloat(getComputedStyle(card).borderTopWidth) > 0)
            && parseFloat(getComputedStyle(labels[0].parentElement).gridTemplateColumns) === labelWidth
            && controls[0].getBoundingClientRect().left === controls[1].getBoundingClientRect().left;
        })()"#,
    ).await;
    assert_eq!(fits, true);
    shutdown_browser(&mut cdp, &mut browser).await;
}

/// The interaction case of the theme conformance suite: a theme switch that crosses `form.wide_threshold_pt` in the
/// middle of an edit re-lays the form out and changes nothing else.
#[tokio::test]
#[ignore = "requires Chrome; run through scripts/test.sh browser"]
async fn theme_switch_keeps_the_edit() {
    let binary = browser_config::browser_binary();
    let profile = tempfile::tempdir().unwrap();
    let mut browser = start_browser(&binary, profile.path());
    let (mut cdp, _idle) = connect_browser(&mut browser, profile.path()).await;
    let case = theme_conformance::read("interaction/form-switch.json");
    let (session, _target) = theme_page(&mut cdp, &case["viewport"]).await;
    let before = theme_conformance::tokens(case["theme_before"].as_str().unwrap());
    let after = theme_conformance::tokens(case["theme_after"].as_str().unwrap());
    cdp.evaluate(
        &session,
        &format!("window.__themeExecutor.setTheme({before});true"),
    )
    .await;
    cdp.evaluate(
        &session,
        &format!(
            "window.__themeExecutor.show(JSON.parse({}));true",
            Value::String(case["messages"].to_string())
        ),
    )
    .await;
    sleep(Duration::from_millis(150)).await;
    let expect = &case["expect"];
    let field = expect["component"].as_str().unwrap();
    assert_eq!(
        cdp.evaluate(&session, "window.__themeExecutor.layout('root')")
            .await,
        expect["layout_before"]
    );
    for step in case["steps"].as_array().unwrap() {
        match step["op"].as_str().unwrap() {
            "focus" => {
                cdp.evaluate(
                    &session,
                    &format!(
                        "window.__themeExecutor.focus({}, {});true",
                        json!(step["component"]),
                        step["caret"]
                    ),
                )
                .await;
            }
            "type" => {
                cdp.command(
                    "Input.insertText",
                    json!({"text": step["text"]}),
                    Some(&session),
                )
                .await;
            }
            "switch-theme" => {
                cdp.evaluate(
                    &session,
                    &format!("window.__themeExecutor.setTheme({after});true"),
                )
                .await;
                sleep(Duration::from_millis(150)).await;
                assert_eq!(
                    cdp.evaluate(&session, "window.__themeExecutor.layout('root')")
                        .await,
                    expect["layout_after"],
                    "the switch must cross the form's threshold"
                );
            }
            "submit" => {
                for kind in ["keyDown", "keyUp"] {
                    cdp.command(
                        "Input.dispatchKeyEvent",
                        json!({"type": kind, "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "text": if kind == "keyDown" { "\r" } else { "" }}),
                        Some(&session),
                    )
                    .await;
                }
            }
            other => panic!("unknown step {other}"),
        }
        sleep(Duration::from_millis(100)).await;
    }
    let state = cdp
        .evaluate(
            &session,
            &format!(
                "JSON.stringify(window.__themeExecutor.editing({}))",
                json!(field)
            ),
        )
        .await;
    let state: Value = serde_json::from_str(state.as_str().unwrap()).unwrap();
    assert_eq!(state["text"], expect["text"], "{state}");
    assert_eq!(
        state["focused"],
        json!(expect["focused"] == json!(field)),
        "{state}"
    );
    assert_eq!(state["submissions"], expect["submissions"], "{state}");
    assert_eq!(state["visible"], expect["caret_visible"], "{state}");
    shutdown_browser(&mut cdp, &mut browser).await;
}

use agent_first_ui::view::afui_catalog_v1;
#[path = "../src/view/renderer.rs"]
mod renderer;
use renderer::{default_renderer_labels, renderer_source};

#[cfg(test)]
/// Assemble a renderer with the same default labels as a live session. A Provider's labels
/// reach it as in a live session: in the View metadata its `onReady` receives.
fn test_renderer_source(mut session_catalog: Value) -> String {
    session_catalog["labels"] = json!(default_renderer_labels());
    renderer_source(&session_catalog)
}

use test_support::InstalledFrontend;

#[path = "support/provider.rs"]
mod test_support;
