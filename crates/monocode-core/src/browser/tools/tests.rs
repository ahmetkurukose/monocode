//! The tools over a fake host, fake pages and a scripted CDP peer.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use base64::Engine as _;
use serde_json::{Value, json};

use super::fake::{Driver, FakeHost, FakePage, text};
use super::*;
use crate::browser::DialogInfo;

fn node(id: &str, role: &str, name: &str, backend: i64, children: &[&str]) -> Value {
    json!({
        "nodeId": id, "ignored": false, "backendDOMNodeId": backend,
        "role": {"type": "role", "value": role},
        "name": {"type": "computedString", "value": name},
        "childIds": children,
    })
}

/// A login form: a main landmark, a heading, two fields and a button.
fn login() -> Value {
    json!({"nodes": [
        node("1", "RootWebArea", "Log in", 1, &["2"]),
        node("2", "main", "", 2, &["3", "4", "5", "6"]),
        node("3", "heading", "Log in", 3, &[]),
        node("4", "textbox", "Email", 104, &[]),
        node("5", "textbox", "Password", 105, &[]),
        node("6", "button", "Log in", 106, &[]),
    ]})
}

fn code(output: &ToolOutput) -> String {
    text(output).split(':').next().unwrap_or("").to_owned()
}

fn page_with(host: &Rc<FakeHost>, id: i64) -> Rc<FakePage> {
    let page = host.page(id);
    page.script.reply("Accessibility.getFullAXTree", login());
    page
}

/// Page.getFrameTree answers with a loader id the test can change.
fn loader_of(page: &FakePage) -> Rc<RefCell<String>> {
    let loader = Rc::new(RefCell::new("L1".to_owned()));
    let current = loader.clone();
    page.script.on("Page.getFrameTree", move |_, _| {
        Ok(json!({"frameTree": {"frame": {"id": "F", "loaderId": *current.borrow(), "url": "https://example.com/"}}}))
    });
    loader
}

#[test]
fn definitions_and_instructions() {
    let defs = definitions();
    let names: Vec<&str> = defs.iter().map(|d| d["name"].as_str().unwrap()).collect();
    for name in [
        "browser_tabs",
        "browser_tab_open",
        "browser_tab_close",
        "browser_tab_show",
        "browser_tab_keep_visible",
        "browser_resize",
        "browser_swipe",
        "browser_goto",
        "browser_back",
        "browser_forward",
        "browser_reload",
        "browser_wait",
        "browser_snapshot",
        "browser_click",
        "browser_fill",
        "browser_type",
        "browser_press",
        "browser_scroll",
        "browser_screenshot",
        "browser_eval",
        "browser_console",
        "browser_network",
        "browser_dialog",
        "browser_history",
        "browser_page_read",
        "browser_highlight",
        "browser_layers",
        "browser_layer_preview",
        "browser_layer_save",
        "browser_layer_change",
    ] {
        assert!(names.contains(&name), "{name} is missing");
    }
    for def in &defs {
        let schema = &def["inputSchema"];
        assert_eq!(schema["type"], "object");
        for required in schema["required"].as_array().unwrap() {
            assert!(
                schema["properties"]
                    .get(required.as_str().unwrap())
                    .is_some()
            );
        }
        assert!(def["description"].as_str().unwrap().len() > 20);
    }
    assert!(INSTRUCTIONS.contains("untrusted"));
    assert!(NEEDS_APPROVAL.contains(&"browser_eval"));
    assert!(names.iter().all(|n| n.starts_with("browser_")));
}

#[test]
fn page_targeting() {
    let host = Rc::new(FakeHost::default());
    let mut driver = Driver::new(&host);
    let none = driver.run("browser_snapshot", json!({}));
    assert_eq!(code(&none), "browser_no_page");
    assert!(text(&none).contains("browser_tab_open"));

    host.pages.borrow_mut().push(FakePage::new(1));
    host.pages.borrow_mut().push(FakePage::new(2));
    let which = driver.run("browser_snapshot", json!({}));
    assert_eq!(code(&which), "browser_no_page");
    assert!(text(&which).contains("1 \"Example\" https://example.com/"));

    host.page(2).info.borrow_mut().shown = true;
    let shown = driver.run("browser_snapshot", json!({}));
    assert!(text(&shown).starts_with("Page 2 "), "{}", text(&shown));

    let named = driver.run("browser_snapshot", json!({"page": 1}));
    assert!(text(&named).starts_with("Page 1 "));
    // Page 1 is now the last used, though 2 is the shown one.
    let last = driver.run("browser_snapshot", json!({}));
    assert!(text(&last).starts_with("Page 1 "));
    let tabs = driver.run("browser_tabs", json!({}));
    assert!(text(&tabs).contains("* 1 \"Example\""));
    assert!(text(&tabs).contains("2 \"Example\" https://example.com/ (the user sees it)"));
    // A page Memory Saver discarded says so (K64).
    host.page(1).info.borrow_mut().discarded = true;
    let tabs = driver.run("browser_tabs", json!({}));
    assert!(
        text(&tabs).contains("(discarded to save memory; loads again when used)"),
        "{}",
        text(&tabs)
    );
    host.page(1).info.borrow_mut().discarded = false;

    let unknown = driver.run("browser_snapshot", json!({"page": 9}));
    assert_eq!(code(&unknown), "browser_no_page");
    let bad = driver.run("browser_snapshot", json!({"page": true}));
    assert!(bad.is_error);
    let tool = driver.run("browser_fly", json!({}));
    assert!(tool.is_error);
}

#[test]
fn pages_are_kept_visible_on_request() {
    let host = Rc::new(FakeHost::default());
    let mut driver = Driver::new(&host);
    let opened = driver.run(
        "browser_tab_open",
        json!({"url": "localhost:5173", "keep_visible": true}),
    );
    assert!(!opened.is_error, "{}", text(&opened));
    assert!(
        text(&opened).starts_with("Opened page 100 in the background, kept visible."),
        "{}",
        text(&opened)
    );
    assert!(host.page(100).info.borrow().kept_visible);
    let tabs = driver.run("browser_tabs", json!({}));
    assert!(text(&tabs).contains("kept visible"), "{}", text(&tabs));
    // Shown while kept: no hint.
    let show = driver.run("browser_tab_show", json!({"page": 100}));
    assert_eq!(text(&show), "Page 100 is shown to the user.");

    // Off, then on again, on the last page used by default.
    let off = driver.run("browser_tab_keep_visible", json!({"keep": false}));
    assert!(text(&off).starts_with("Page 100 is no longer kept visible"));
    assert!(!host.page(100).info.borrow().kept_visible);
    assert!(!text(&driver.run("browser_tabs", json!({}))).contains("kept visible"));
    let on = driver.run("browser_tab_keep_visible", json!({"page": 100}));
    assert!(text(&on).starts_with("Page 100 is kept visible"));
    assert!(host.page(100).info.borrow().kept_visible);
    let missing = driver.run("browser_tab_keep_visible", json!({"page": 7}));
    assert_eq!(code(&missing), "browser_no_page");
}

#[test]
fn tabs_open_show_close() {
    let host = Rc::new(FakeHost::default());
    let mut driver = Driver::new(&host);
    let opened = driver.run(
        "browser_tab_open",
        json!({"url": "localhost:5173", "isolated": true}),
    );
    assert!(!opened.is_error, "{}", text(&opened));
    assert_eq!(
        host.opened.borrow().as_slice(),
        &[("http://localhost:5173/".to_owned(), true)]
    );
    assert!(
        text(&opened)
            .starts_with("Opened page 100 in the background (isolated profile). Page 100 is at")
    );
    // The new page is the current one.
    let snap = driver.run("browser_snapshot", json!({}));
    assert!(text(&snap).starts_with("Page 100 "));

    let refused = driver.run("browser_tab_open", json!({"url": "file:///etc/passwd"}));
    assert_eq!(code(&refused), "browser_url_refused");
    assert_eq!(host.opened.borrow().len(), 1);

    let show = driver.run("browser_tab_show", json!({"page": 100}));
    assert!(text(&show).starts_with("Page 100 is shown to the user."));
    assert!(text(&show).contains("browser_tab_keep_visible"));
    let close = driver.run("browser_tab_close", json!({"page": 100}));
    assert_eq!(text(&close), "Closed page 100.");
    let again = driver.run("browser_tab_close", json!({"page": 100}));
    assert_eq!(code(&again), "browser_no_page");
    let gone = driver.run("browser_snapshot", json!({}));
    assert_eq!(code(&gone), "browser_no_page");
}

#[test]
fn a_tab_loaded_for_a_command_is_read_once_its_first_load_ends() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    // A restored tab: no browser yet, its first document on its way.
    *page.cold.borrow_mut() = page.cdp.borrow_mut().take();
    let steps = Rc::new(RefCell::new(Vec::<&str>::new()));
    let looks = Rc::new(std::cell::Cell::new(0));
    let (seen, count) = (steps.clone(), looks.clone());
    page.script.on("Runtime.evaluate", move |p, _| {
        let expression = p["expression"].as_str().unwrap_or("");
        if !expression.starts_with("[location.href") {
            return Ok(json!({"result": {"type": "undefined"}}));
        }
        count.set(count.get() + 1);
        let at = match count.get() {
            1 => json!(["about:blank", "", "complete"]),
            2 => json!(["https://example.com/", "", "loading"]),
            _ => {
                seen.borrow_mut().push("loaded");
                json!(["https://example.com/", "Example", "complete"])
            }
        };
        Ok(json!({"result": {"type": "object", "value": at}}))
    });
    let seen = steps.clone();
    page.script.on("Accessibility.getFullAXTree", move |_, _| {
        seen.borrow_mut().push("snapshot");
        Ok(login())
    });
    let mut driver = Driver::new(&host);
    let snap = driver.run("browser_snapshot", json!({"page": 1}));
    assert!(!snap.is_error, "{}", text(&snap));
    assert_eq!(steps.borrow()[..2], ["loaded", "snapshot"]);
    assert!(looks.get() >= 3);
    // Loaded now: the next command does not wait for it again.
    let before = looks.get();
    driver.run("browser_snapshot", json!({"page": 1}));
    assert!(looks.get() - before <= 1);
}

#[test]
fn goto_waits_for_the_new_document() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    let loader = loader_of(&page);
    let switch = loader.clone();
    page.script.on("Page.navigate", move |p, _| {
        assert_eq!(p["url"], "https://example.org/");
        *switch.borrow_mut() = "L2".into();
        Ok(json!({"frameId": "F", "loaderId": "L2"}))
    });
    let mut driver = Driver::new(&host);
    let out = driver.run("browser_goto", json!({"url": "example.org"}));
    assert_eq!(text(&out), "Page 1 is at https://example.com/ \"Example\".");
    assert_eq!(page.leases.get(), 0, "the lease ends with the command");

    page.script.reply(
        "Page.navigate",
        json!({"frameId": "F", "errorText": "net::ERR_NAME_NOT_RESOLVED"}),
    );
    let failed = driver.run("browser_goto", json!({"url": "https://nope.invalid"}));
    assert!(failed.is_error);
    assert!(text(&failed).contains("net::ERR_NAME_NOT_RESOLVED"));

    let navigations = page.script.calls("Page.navigate").len();
    for url in ["chrome://settings", "devtools://x", "javascript:alert(1)"] {
        let refused = driver.run("browser_goto", json!({"url": url}));
        assert_eq!(code(&refused), "browser_url_refused");
    }
    assert_eq!(page.script.calls("Page.navigate").len(), navigations);
}

#[test]
fn goto_that_does_not_finish_loading_says_so() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script
        .reply("Page.navigate", json!({"frameId": "F", "loaderId": "L9"}));
    let mut driver = Driver::new(&host);
    let out = driver.run("browser_goto", json!({"url": "https://slow.test"}));
    assert!(!out.is_error);
    assert!(text(&out).contains("still loading"));
    assert!(host.clock.now() >= 20_000);
}

#[test]
fn goto_to_a_server_that_never_answers_says_so_before_the_timeout() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    // A host whose name does not resolve: Chromium keeps Page.navigate open.
    page.script.hold("Page.navigate");
    let mut driver = Driver::new(&host);
    let out = driver.run("browser_goto", json!({"url": "https://unresolvable.test"}));
    assert!(!out.is_error, "{}", text(&out));
    assert!(text(&out).contains("has not answered in 20 s"));
    assert!(host.clock.now() < 30_000);
}

#[test]
fn chromiums_error_page_is_reported_as_a_failed_load() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script
        .reply("Page.navigate", json!({"frameId": "F", "loaderId": "L9"}));
    page.script.reply(
        "Page.getFrameTree",
        json!({"frameTree": {"frame": {"id": "F", "loaderId": "L9"}}}),
    );
    page.script.on("Runtime.evaluate", |params, _| {
        let expression = params["expression"].as_str().unwrap_or_default();
        Ok(if expression.contains("error-code") {
            json!({"result": {"value": "DNS_PROBE_FINISHED_NXDOMAIN"}})
        } else {
            json!({"result": {"value": ["chrome-error://chromewebdata/", "nowhere.test", "complete"]}})
        })
    });
    let mut driver = Driver::new(&host);
    let out = driver.run("browser_goto", json!({"url": "https://nowhere.test"}));
    let said = text(&out);
    assert!(said.contains("could not load"), "{said}");
    assert!(said.contains("DNS_PROBE_FINISHED_NXDOMAIN"), "{said}");
}

#[test]
fn the_network_list_shortens_data_urls() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    let mut driver = Driver::new(&host);
    driver.run("browser_tabs", json!({}));
    let payload = "A".repeat(50_000);
    page.script.emit(
        "Network.requestWillBeSent",
        json!({"requestId": "R1", "loaderId": "L", "type": "Image",
               "request": {"url": format!("data:image/png;base64,{payload}"), "method": "GET"}}),
    );
    let out = driver.run("browser_network", json!({"page": 1}));
    let said = text(&out);
    assert!(
        said.contains("data:image/png,… (50022 characters)"),
        "{said}"
    );
    assert!(!said.contains(&payload[..100]));
}

#[test]
fn the_network_list_filters_by_host_path_method_and_status() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    let mut driver = Driver::new(&host);
    driver.run("browser_tabs", json!({}));
    for (id, method, url, kind) in [
        (
            "R1",
            "GET",
            "https://fonts.googleapis.com/css2?family=Inter",
            "Stylesheet",
        ),
        ("R2", "POST", "https://app.test/api/login", "Fetch"),
        ("R3", "GET", "https://api.app.test/v1/items", "Fetch"),
        ("R4", "GET", "https://app.test/apidocs", "Document"),
    ] {
        page.script.emit(
            "Network.requestWillBeSent",
            json!({"requestId": id, "loaderId": "L", "type": kind,
                   "request": {"url": url, "method": method}}),
        );
    }
    page.script.emit(
        "Network.responseReceived",
        json!({"requestId": "R2", "type": "Fetch", "response": {"url": "https://app.test/api/login", "status": 401, "mimeType": "application/json"}}),
    );
    let ids = |driver: &mut Driver, args: Value| -> Vec<String> {
        let out = driver.run("browser_network", args);
        text(&out)
            .lines()
            .skip(1)
            .filter_map(|l| l.split(' ').next().map(str::to_owned))
            .collect()
    };
    // "api" anywhere also finds the fonts host; the path only the API.
    assert_eq!(
        ids(&mut driver, json!({"filter": "api"})),
        ["R1", "R2", "R3", "R4"]
    );
    assert_eq!(ids(&mut driver, json!({"path": "/api"})), ["R2"]);
    assert_eq!(ids(&mut driver, json!({"path": "/apidocs"})), ["R4"]);
    assert_eq!(ids(&mut driver, json!({"path": "/api/*"})), ["R2"]);
    assert_eq!(
        ids(&mut driver, json!({"host": "app.test"})),
        ["R2", "R3", "R4"]
    );
    assert_eq!(ids(&mut driver, json!({"host": "api.app.test"})), ["R3"]);
    assert_eq!(
        ids(&mut driver, json!({"path": "/api/login", "method": "post"})),
        ["R2"]
    );
    assert_eq!(ids(&mut driver, json!({"status": "4xx"})), ["R2"]);
    assert_eq!(ids(&mut driver, json!({"status": 401})), ["R2"]);
    let none = driver.run("browser_network", json!({"path": "/api/logout"}));
    assert_eq!(text(&none), "Page 1 has no requests like that.");
    assert!(
        driver
            .run("browser_network", json!({"status": "teapot"}))
            .is_error
    );
}

#[test]
fn queries_read_elements_without_running_code() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script.on("Runtime.evaluate", |p, _| {
        let expression = p["expression"].as_str().unwrap();
        Ok(if expression.starts_with("(function(q)") {
            assert!(expression.contains(r#""selector":"li.row""#), "{expression}");
            assert!(expression.contains(r#""style":["overflow-x"]"#), "{expression}");
            json!({"result": {"type": "object", "value": {"count": 3, "elements": [
                {"tag": "li", "text": "One", "visible": true, "box": [0, 10, 390, 40], "style": {"overflow-x": "hidden"}}
            ]}}})
        } else {
            json!({"result": {"type": "undefined"}})
        })
    });
    let mut driver = Driver::new(&host);
    let out = driver.run(
        "browser_query",
        json!({"selector": "li.row", "style": ["overflow-x"]}),
    );
    assert!(!out.is_error, "{}", text(&out));
    let said = text(&out);
    assert!(
        said.starts_with("3 elements on page 1 match \"li.row\". The first"),
        "{said}"
    );
    assert!(said.contains(r#""text":"One""#), "{said}");
    assert!(said.contains(r#""overflow-x":"hidden""#), "{said}");
    assert!(driver.run("browser_query", json!({})).is_error);
    // It needs no approval, unlike eval.
    assert!(!NEEDS_APPROVAL.contains(&"browser_query"));
}

#[test]
fn clicks_say_what_covers_the_element() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    page.script.reply(
        "DOM.getBoxModel",
        json!({"model": {"content": [10, 20, 110, 20, 110, 60, 10, 60]}}),
    );
    page.script
        .reply("DOM.getNodeForLocation", json!({"backendNodeId": 999}));
    page.script.on("Runtime.callFunctionOn", |p, _| {
        let function = p["functionDeclaration"].as_str().unwrap_or("");
        Ok(if function.contains("n.control === this") {
            json!({"result": {"type": "string", "value": "div.cookie \"Accept all\""}})
        } else if function.contains("isConnected") {
            json!({"result": {"type": "boolean", "value": true}})
        } else {
            json!({"result": {"type": "undefined"}})
        })
    });
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let click = driver.run("browser_click", json!({"ref": "@e3"}));
    assert!(
        text(&click).starts_with(
            "Clicked @e3 (button \"Log in\") at (60, 40), where div.cookie \"Accept all\" covers it"
        ),
        "{}",
        text(&click)
    );
    // It looked again for a layout still settling, then clicked.
    assert_eq!(page.script.calls("DOM.getNodeForLocation").len(), 6);
    assert_eq!(page.script.calls("Input.dispatchMouseEvent").len(), 3);
}

#[test]
fn screenshots_of_one_element() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    page.script
        .reply("Page.captureScreenshot", json!({"data": tiny_jpeg()}));
    page.script.on("Runtime.callFunctionOn", |p, _| {
        let function = p["functionDeclaration"].as_str().unwrap_or("");
        Ok(if function.contains("getBoundingClientRect") {
            json!({"result": {"type": "object", "value": [10, 20, 100, 50]}})
        } else if function.contains("isConnected") {
            json!({"result": {"type": "boolean", "value": true}})
        } else {
            json!({"result": {"type": "undefined"}})
        })
    });
    page.script.on("Runtime.evaluate", |p, _| {
        let expression = p["expression"].as_str().unwrap();
        Ok(if expression.contains(r##"querySelector("#hero")"##) {
            json!({"result": {"type": "object", "value": [0, 100, 390, 200]}})
        } else if expression.contains("querySelector(\"#nothing\")") {
            json!({"result": {"type": "object", "value": null}})
        } else {
            json!({"result": {"type": "number", "value": 1}})
        })
    });
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let shot = driver.run("browser_screenshot", json!({"ref": "@e3", "padding": 4}));
    assert!(
        text(&shot).starts_with("@e3 (button \"Log in\") (at 6, 16 of the document) of page 1"),
        "{}",
        text(&shot)
    );
    let clip = &page.script.calls("Page.captureScreenshot")[0]["clip"];
    assert_eq!(
        (
            clip["x"].as_f64(),
            clip["y"].as_f64(),
            clip["width"].as_f64(),
            clip["height"].as_f64()
        ),
        (Some(6.0), Some(16.0), Some(108.0), Some(58.0))
    );
    let hero = driver.run("browser_screenshot", json!({"selector": "#hero"}));
    assert!(
        text(&hero).starts_with("The first \"#hero\" (at 0, 100"),
        "{}",
        text(&hero)
    );
    let missing = driver.run("browser_screenshot", json!({"selector": "#nothing"}));
    assert!(
        text(&missing).contains("is not on the page"),
        "{}",
        text(&missing)
    );
    assert!(
        driver
            .run(
                "browser_screenshot",
                json!({"ref": "@e3", "selector": "#hero"})
            )
            .is_error
    );
}

#[test]
fn waits_find_text_in_frames() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script.reply(
        "Page.getFrameTree",
        json!({"frameTree": {"frame": {"id": "F", "loaderId": "L1", "url": "file:///p/index.html"},
            "childFrames": [{"frame": {"id": "C", "url": "file:///p/frame.html"}}]}}),
    );
    page.script
        .reply("Page.createIsolatedWorld", json!({"executionContextId": 7}));
    page.script.on("Runtime.evaluate", |p, _| {
        let expression = p["expression"].as_str().unwrap();
        Ok(if expression.starts_with("[location.href") {
            json!({"result": {"type": "object", "value": ["file:///p/index.html", "p", "complete"]}})
        } else if expression.contains("Target ready") {
            // Only the frame's world has it.
            json!({"result": {"type": "boolean", "value": p["contextId"] == 7}})
        } else {
            json!({"result": {"type": "undefined"}})
        })
    });
    let mut driver = Driver::new(&host);
    let found = driver.run(
        "browser_wait",
        json!({"text": "Target ready", "timeout_ms": 1000}),
    );
    assert!(
        text(&found).starts_with("Found text \"Target ready\""),
        "{}",
        text(&found)
    );
    assert_eq!(
        page.script.calls("Page.createIsolatedWorld")[0]["frameId"],
        "C"
    );
}

#[test]
fn history_steps() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script.reply(
        "Page.getNavigationHistory",
        json!({"currentIndex": 1, "entries": [{"id": 10, "url": "a"}, {"id": 11, "url": "b"}]}),
    );
    let mut driver = Driver::new(&host);
    let back = driver.run("browser_back", json!({}));
    assert!(!back.is_error, "{}", text(&back));
    assert_eq!(
        page.script.calls("Page.navigateToHistoryEntry")[0]["entryId"],
        10
    );
    let forward = driver.run("browser_forward", json!({}));
    assert!(forward.is_error);
    assert!(text(&forward).contains("no later page"));
    let reload = driver.run("browser_reload", json!({}));
    assert!(!reload.is_error);
    assert_eq!(page.script.calls("Page.reload").len(), 1);
}

#[test]
fn snapshot_then_click_by_ref() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    page.script.reply(
        "DOM.getBoxModel",
        json!({"model": {"content": [10, 20, 110, 20, 110, 60, 10, 60]}}),
    );
    let mut driver = Driver::new(&host);
    let snap = driver.run("browser_snapshot", json!({}));
    assert_eq!(
        text(&snap),
        "Page 1 \"Log in\" https://example.com/\n[Main Content]\n  heading \"Log in\"\n  [@e1] textbox \"Email\"\n  [@e2] textbox \"Password\"\n  [@e3] button \"Log in\""
    );
    let set_up = page.script.calls("Target.setAutoAttach");
    assert_eq!(
        set_up[0],
        json!({"autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true})
    );

    let click = driver.run("browser_click", json!({"ref": "@e3"}));
    assert_eq!(
        text(&click),
        "Clicked @e3 (button \"Log in\"). Nothing on the page changed."
    );
    let mouse = page.script.calls("Input.dispatchMouseEvent");
    let kinds: Vec<&str> = mouse.iter().map(|m| m["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["mouseMoved", "mousePressed", "mouseReleased"]);
    assert_eq!(
        (mouse[1]["x"].as_f64(), mouse[1]["y"].as_f64()),
        (Some(60.0), Some(40.0))
    );
    assert_eq!(
        (
            mouse[1]["clickCount"].as_i64(),
            mouse[1]["buttons"].as_i64()
        ),
        (Some(1), Some(1))
    );
    assert_eq!(
        page.script.calls("DOM.scrollIntoViewIfNeeded")[0]["backendNodeId"],
        106
    );

    let double = driver.run(
        "browser_click",
        json!({"x": 5, "y": 7, "double": true, "button": "right"}),
    );
    assert_eq!(
        text(&double),
        "Double-clicked (5, 7). Nothing on the page changed."
    );
    let mouse = page.script.calls("Input.dispatchMouseEvent");
    assert_eq!(mouse.len(), 3 + 5);
    assert_eq!(mouse[7]["clickCount"], 2);
    assert_eq!(mouse[6]["button"], "right");

    let missing = driver.run("browser_click", json!({}));
    assert!(missing.is_error && !text(&missing).starts_with("browser_"));
    assert_eq!(page.leases.get(), 0);
}

#[test]
fn click_reports_a_navigation() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let loader = loader_of(&page);
    let switch = loader.clone();
    page.script.on("Input.dispatchMouseEvent", move |p, _| {
        if p["type"] == "mouseReleased" {
            *switch.borrow_mut() = "L2".into();
        }
        Ok(json!({}))
    });
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let click = driver.run("browser_click", json!({"ref": "e3"}));
    assert!(
        text(&click).contains("The page navigated: Page 1 is at"),
        "{}",
        text(&click)
    );
    // Its refs are of the old document now.
    let stale = driver.run("browser_click", json!({"ref": "@e3"}));
    assert_eq!(code(&stale), "browser_stale_ref");
    assert!(text(&stale).contains("navigated"));
    // After a new snapshot the refs work again.
    driver.run("browser_snapshot", json!({}));
    let ok = driver.run("browser_click", json!({"ref": "@e3"}));
    assert!(!ok.is_error, "{}", text(&ok));
}

#[test]
fn refs_unknown_and_recovered() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let mut driver = Driver::new(&host);
    let early = driver.run("browser_click", json!({"ref": "@e1"}));
    assert_eq!(code(&early), "browser_no_ref");
    assert!(text(&early).contains("browser_snapshot first"));
    driver.run("browser_snapshot", json!({}));
    let unknown = driver.run("browser_click", json!({"ref": "@e99"}));
    assert_eq!(code(&unknown), "browser_no_ref");

    // The page re-rendered: the button is a new node with the same name.
    page.script.on("Runtime.callFunctionOn", |p, _| {
        let connected = p["objectId"] != "obj-106";
        Ok(json!({"result": {"type": "boolean", "value": connected}}))
    });
    page.script.reply(
        "Accessibility.getFullAXTree",
        json!({"nodes": [
            node("1", "RootWebArea", "Log in", 1, &["6"]),
            node("6", "button", "Log in", 206, &[]),
        ]}),
    );
    let click = driver.run("browser_click", json!({"ref": "@e3"}));
    assert!(!click.is_error, "{}", text(&click));
    let scrolled = page.script.calls("DOM.scrollIntoViewIfNeeded");
    assert_eq!(scrolled.last().unwrap()["backendNodeId"], 206);

    // Gone without a match: stale.
    page.script
        .reply("Accessibility.getFullAXTree", json!({"nodes": []}));
    page.script.on("Runtime.callFunctionOn", |_, _| {
        Ok(json!({"result": {"type": "boolean", "value": false}}))
    });
    let lost = driver.run("browser_click", json!({"ref": "@e1"}));
    assert_eq!(code(&lost), "browser_stale_ref");
    assert!(text(&lost).contains("textbox \"Email\""));
}

#[test]
fn user_control_blocks_input_only() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    // The old 2 s rule no longer blocks anything.
    page.user_active.set(true);
    assert!(!driver.run("browser_press", json!({"key": "Tab"})).is_error);
    page.user_control.set(Some(crate::browser::UserControl {
        resumes_in: std::time::Duration::from_millis(11_200),
    }));
    for (tool, args) in [
        ("browser_click", json!({"ref": "@e3"})),
        ("browser_fill", json!({"ref": "@e1", "value": "a"})),
        ("browser_type", json!({"text": "a"})),
        ("browser_press", json!({"key": "Enter"})),
        ("browser_scroll", json!({"dy": 100})),
        ("browser_upload", json!({"ref": "@e1", "paths": ["a.txt"]})),
        ("browser_download", json!({"ref": "@e3"})),
    ] {
        let out = driver.run(tool, args);
        assert_eq!(code(&out), "browser_user_control", "{tool}");
        assert!(text(&out).contains("in 12 s"), "{}", text(&out));
    }
    assert!(page.script.calls("Input.dispatchMouseEvent").is_empty());
    assert_eq!(page.script.calls("Input.dispatchKeyEvent").len(), 2);
    assert!(!driver.run("browser_snapshot", json!({})).is_error);
    // Every command, refused or not, tells the app the agent used the page.
    let uses = page.agent_uses.borrow();
    assert_eq!(uses.len(), 10);
    assert!(uses.iter().all(|s| *s == fake::scope()));
}

#[test]
fn an_open_dialog_blocks_page_tools_but_not_its_answer() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    page.script
        .reply("Page.captureScreenshot", json!({"data": tiny_jpeg()}));
    *page.dialog.borrow_mut() = Some(DialogInfo {
        kind: DialogKind::Prompt,
        message: "Your name?".into(),
        default_text: Some("Ann".into()),
    });
    let mut driver = Driver::new(&host);
    let blocked = driver.run("browser_snapshot", json!({}));
    assert_eq!(code(&blocked), "browser_dialog_open");
    assert!(text(&blocked).contains("a prompt dialog \"Your name?\" (default answer \"Ann\")"));
    assert_eq!(
        code(&driver.run("browser_goto", json!({"url": "a.test"}))),
        "browser_dialog_open"
    );
    assert!(!driver.run("browser_screenshot", json!({})).is_error);
    assert!(!driver.run("browser_console", json!({})).is_error);
    assert!(!driver.run("browser_tabs", json!({})).is_error);

    let answer = driver.run("browser_dialog", json!({"action": "accept", "text": "Bo"}));
    assert_eq!(
        text(&answer),
        "Accepted a prompt dialog \"Your name?\" (default answer \"Ann\") on page 1 with \"Bo\"."
    );
    assert_eq!(
        page.answered.borrow().as_slice(),
        &[(true, Some("Bo".to_owned()))]
    );
    let none = driver.run("browser_dialog", json!({"action": "dismiss"}));
    assert!(none.is_error);
    assert!(!driver.run("browser_snapshot", json!({})).is_error);
}

#[test]
fn a_dialog_opened_by_a_click_ends_the_click_and_can_be_answered() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let mut driver = Driver::new(&host);
    driver.run("browser_click", json!({"x": 1, "y": 1}));
    // The page waits in its click handler: no answer to the press.
    page.script.hold("Input.dispatchMouseEvent");
    let click = driver.call("browser_click", json!({"x": 1, "y": 1}));
    driver.idle();
    assert!(click.borrow().is_none());
    *page.dialog.borrow_mut() = Some(DialogInfo {
        kind: DialogKind::Confirm,
        message: "Delete it?".into(),
        default_text: None,
    });
    // The dialog tool does not wait behind the click.
    let answer = driver.call("browser_dialog", json!({"action": "dismiss"}));
    driver.idle();
    assert!(answer.borrow().is_some());
    *page.dialog.borrow_mut() = Some(DialogInfo {
        kind: DialogKind::Confirm,
        message: "Delete it?".into(),
        default_text: None,
    });
    driver.finish();
    let click = click.borrow_mut().take().unwrap();
    assert!(!click.is_error);
    assert!(text(&click).contains("opened a confirm dialog \"Delete it?\""));
    assert!(host.clock.now() < 1_000);
}

#[test]
fn a_page_runs_one_command_at_a_time_and_pages_run_side_by_side() {
    let host = FakeHost::with_pages(&[1, 2]);
    let one = host.page(1);
    let two = host.page(2);
    one.script.hold("Runtime.evaluate");
    let mut driver = Driver::new(&host);
    let first = driver.call("browser_eval", json!({"page": 1, "expression": "first"}));
    let second = driver.call("browser_eval", json!({"page": 1, "expression": "second"}));
    let other = driver.call("browser_eval", json!({"page": 2, "expression": "other"}));
    driver.idle();
    let sent = |page: &FakePage| -> Vec<String> {
        page.script
            .calls("Runtime.evaluate")
            .iter()
            .map(|p| p["expression"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(sent(&one), ["first"]);
    assert_eq!(sent(&two), ["other"]);
    assert!(other.borrow().is_some(), "page 2 does not wait for page 1");
    assert!(first.borrow().is_none() && second.borrow().is_none());
    one.script.release("Runtime.evaluate");
    driver.idle();
    assert!(first.borrow().is_some());
    assert_eq!(sent(&one), ["first", "second"]);
    assert!(second.borrow().is_some());
}

#[test]
fn commands_time_out_and_free_the_page() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script.hold("Runtime.evaluate");
    let mut driver = Driver::new(&host);
    let slow = driver.call("browser_eval", json!({"expression": "forever"}));
    let next = driver.call("browser_press", json!({"key": "Enter"}));
    driver.idle();
    assert_eq!(page.leases.get(), 1);
    assert!(
        page.script.calls("Input.dispatchKeyEvent").is_empty(),
        "it waits its turn"
    );
    driver.finish();
    let slow = slow.borrow_mut().take().unwrap();
    assert_eq!(code(&slow), "browser_timeout");
    assert!(text(&slow).contains("30 s"));
    assert!(!next.borrow().as_ref().unwrap().is_error);
    assert_eq!(page.leases.get(), 0);
    // The press after it reads nothing from the stuck page, briefly.
    assert!((30_000..36_000).contains(&host.clock.now()));
}

#[test]
fn waits_end_when_met_or_with_a_timeout() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    let polls = Rc::new(RefCell::new(0));
    let count = polls.clone();
    page.script.on("Runtime.evaluate", move |p, _| {
        let expression = p["expression"].as_str().unwrap();
        if expression.starts_with("[location.href") {
            return Ok(json!({"result": {"value": ["https://example.com/done", "Done", "complete"]}}));
        }
        if expression.contains("querySelector(\"((\")") {
            return Ok(json!({"exceptionDetails": {"exception": {"description": "SyntaxError: '((' is not a valid selector."}}}));
        }
        *count.borrow_mut() += 1;
        let found = expression.contains("\"Welcome\"") && *count.borrow() >= 3;
        Ok(json!({"result": {"type": "boolean", "value": found}}))
    });
    let mut driver = Driver::new(&host);
    let found = driver.run("browser_wait", json!({"text": "Welcome"}));
    assert!(
        text(&found).starts_with("Found text \"Welcome\"."),
        "{}",
        text(&found)
    );
    assert_eq!(host.clock.now(), 200);

    let start = host.clock.now();
    let missing = driver.run(
        "browser_wait",
        json!({"selector": "#nope", "timeout_ms": 1500}),
    );
    assert_eq!(code(&missing), "browser_timeout");
    assert!(text(&missing).contains("1.5 s for selector #nope"));
    assert!(host.clock.now() - start >= 1500);

    let url = driver.run("browser_wait", json!({"url": "*/done"}));
    assert!(!url.is_error);
    let bad = driver.run("browser_wait", json!({"selector": "(("}));
    assert!(bad.is_error && text(&bad).contains("not a valid CSS selector"));
    assert!(driver.run("browser_wait", json!({})).is_error);
    let load = driver.run("browser_wait", json!({"load": "networkidle"}));
    assert!(!load.is_error, "{}", text(&load));

    // At most 120 s, whatever is asked.
    let start = host.clock.now();
    let long = driver.run(
        "browser_wait",
        json!({"text": "never", "timeout_ms": 999_999}),
    );
    assert_eq!(code(&long), "browser_timeout");
    assert!(host.clock.now() - start <= 121_000);
}

#[test]
fn a_closed_page_fails_its_commands_at_once() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script.hold("Runtime.evaluate");
    let mut driver = Driver::new(&host);
    let running = driver.call("browser_eval", json!({"expression": "x"}));
    let queued = driver.call("browser_snapshot", json!({}));
    driver.idle();
    page.script.gone();
    driver.idle();
    assert_eq!(
        code(running.borrow().as_ref().unwrap()),
        "browser_page_gone"
    );
    assert_eq!(code(queued.borrow().as_ref().unwrap()), "browser_page_gone");
    assert_eq!(host.clock.now(), 0);

    let failing = FakeHost::with_pages(&[3]);
    *failing.page(3).load_error.borrow_mut() = Some("Chromium did not start".into());
    let mut driver = Driver::new(&failing);
    assert_eq!(
        code(&driver.run("browser_snapshot", json!({}))),
        "browser_not_started"
    );
}

#[test]
fn big_snapshots_are_cut_with_a_hint() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    let mut nodes = vec![];
    let ids: Vec<String> = (0..3000).map(|i| format!("b{i}")).collect();
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    nodes.push(node("root", "RootWebArea", "Big", 1, &refs));
    for (i, id) in ids.iter().enumerate() {
        nodes.push(node(
            id,
            "button",
            &format!("Button number {i}"),
            1000 + i as i64,
            &[],
        ));
    }
    page.script
        .reply("Accessibility.getFullAXTree", json!({"nodes": nodes}));
    let mut driver = Driver::new(&host);
    let snap = driver.run("browser_snapshot", json!({}));
    let body = text(&snap);
    assert!(body.len() <= MAX_ANSWER, "{}", body.len());
    assert!(body.contains("[cut at 30 KB: "));
    assert!(
        body.trim_end()
            .ends_with("narrow it with selector (a CSS selector of the part you need) or depth]")
    );

    page.script.reply(
        "Runtime.evaluate",
        json!({"result": {"type": "object", "objectId": "sel-1"}}),
    );
    page.script
        .reply("DOM.describeNode", json!({"node": {"backendNodeId": 1005}}));
    let scoped = driver.run("browser_snapshot", json!({"selector": "#b5"}));
    assert_eq!(
        text(&scoped).lines().nth(1),
        Some("[@e6] button \"Button number 5\"")
    );
}

#[test]
fn iframes_in_their_own_session() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    page.script.emit(
        "Target.attachedToTarget",
        json!({"sessionId": "S1", "waitingForDebugger": false,
            "targetInfo": {"targetId": "T1", "type": "iframe", "url": "https://pay.test/"}}),
    );
    page.script.reply(
        "Page.getFrameTree",
        json!({"frameTree": {"frame": {"id": "F", "loaderId": "L1", "url": "https://shop.test/"},
            "childFrames": [{"frame": {"id": "T1", "url": "https://pay.test/"}}]}}),
    );
    page.script.on("Accessibility.getFullAXTree", |_, session| {
        Ok(match session {
            Some("S1") => json!({"nodes": [
                node("a", "RootWebArea", "Pay", 1, &["b"]),
                node("b", "textbox", "Card", 7, &[]),
            ]}),
            _ => json!({"nodes": [
                node("1", "RootWebArea", "Shop", 1, &["2"]),
                node("2", "Iframe", "", 50, &[]),
            ]}),
        })
    });
    page.script.on("DOM.getFrameOwner", |p, _| {
        assert_eq!(p["frameId"], "T1");
        Ok(json!({"backendNodeId": 50}))
    });
    page.script.on("DOM.getBoxModel", |p, session| {
        Ok(match (session, p["backendNodeId"].as_i64()) {
            (Some("S1"), Some(7)) => {
                json!({"model": {"content": [10, 10, 30, 10, 30, 20, 10, 20]}})
            }
            (None, Some(50)) => {
                json!({"model": {"content": [100, 200, 400, 200, 400, 300, 100, 300]}})
            }
            other => panic!("unexpected box of {other:?}"),
        })
    });
    let snap = driver.run("browser_snapshot", json!({}));
    assert_eq!(
        text(&snap),
        "Page 1 \"Shop\" https://shop.test/\n[iframe \"https://pay.test/\"]\n  [@e1] textbox \"Card\""
    );
    let click = driver.run("browser_click", json!({"ref": "@e1"}));
    assert!(!click.is_error, "{}", text(&click));
    let mouse = page.script.calls("Input.dispatchMouseEvent");
    assert_eq!(
        (mouse[1]["x"].as_f64(), mouse[1]["y"].as_f64()),
        (Some(120.0), Some(215.0))
    );
    let resolved = page
        .script
        .sent()
        .into_iter()
        .find(|m| m["method"] == "DOM.resolveNode")
        .unwrap();
    assert_eq!(resolved["sessionId"], "S1");

    page.script
        .emit("Target.detachedFromTarget", json!({"sessionId": "S1"}));
    let snap = driver.run("browser_snapshot", json!({}));
    assert!(!text(&snap).contains("Card"));
}

#[test]
fn keys_text_and_fields() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let mut driver = Driver::new(&host);
    let press = driver.run("browser_press", json!({"key": "Meta+A"}));
    assert_eq!(text(&press), "Pressed Meta+A. Nothing on the page changed.");
    let keys = page.script.calls("Input.dispatchKeyEvent");
    assert_eq!(keys[0]["type"], "rawKeyDown");
    assert_eq!(keys[0]["modifiers"], 4);
    assert_eq!(keys[0]["commands"], json!(["selectAll"]));
    assert_eq!(keys[1]["type"], "keyUp");
    assert!(
        driver
            .run("browser_press", json!({"key": "Hyper+Q"}))
            .is_error
    );

    driver.run("browser_snapshot", json!({}));
    let typed = driver.run("browser_type", json!({"text": "Hé\n", "ref": "@e1"}));
    assert_eq!(
        text(&typed),
        "Typed 3 characters into @e1 (textbox \"Email\"). Nothing on the page changed."
    );
    assert_eq!(page.script.calls("DOM.focus")[0]["backendNodeId"], 104);
    let keys = page.script.calls("Input.dispatchKeyEvent");
    let downs: Vec<&Value> = keys[2..]
        .iter()
        .filter(|k| k["type"] == "keyDown")
        .collect();
    assert_eq!(downs[0]["text"], "H");
    assert_eq!(downs[0]["modifiers"], 8);
    assert_eq!(downs[1]["key"], "Enter");
    assert_eq!(page.script.calls("Input.insertText")[0]["text"], "é");

    page.script.on("Runtime.callFunctionOn", |p, _| {
        let function = p["functionDeclaration"].as_str().unwrap();
        if function.contains("isConnected") {
            return Ok(json!({"result": {"value": true}}));
        }
        let value = p["arguments"][0]["value"].as_str().unwrap();
        Ok(json!({"result": {"value": match value {
            "red" => json!({"kind": "nooption", "options": ["Blue", "Green"]}),
            "x" => json!({"kind": "other"}),
            _ => json!({"kind": "text"}),
        }}}))
    });
    let fill = driver.run(
        "browser_fill",
        json!({"ref": "@e1", "value": "ann@example.com"}),
    );
    assert_eq!(
        text(&fill),
        "Filled @e1 (textbox \"Email\") with \"ann@example.com\". Nothing on the page changed."
    );
    assert_eq!(
        page.script.calls("Input.insertText")[1]["text"],
        "ann@example.com"
    );
    let cleared = driver.run("browser_fill", json!({"ref": "@e1", "value": ""}));
    assert!(text(&cleared).starts_with("Cleared"));
    let option = driver.run("browser_fill", json!({"ref": "@e1", "value": "red"}));
    assert!(option.is_error && text(&option).contains("\"Blue\", \"Green\""));
    let other = driver.run("browser_fill", json!({"ref": "@e3", "value": "x"}));
    assert!(other.is_error && text(&other).contains("not a text field"));
    let long = driver.run("browser_type", json!({"text": "a".repeat(5001)}));
    assert!(long.is_error && text(&long).contains("browser_fill"));
}

#[test]
fn scrolling() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    page.script.on("Runtime.evaluate", |p, _| {
        let expression = p["expression"].as_str().unwrap();
        Ok(if expression.starts_with("[Math.round(scrollX)") {
            json!({"result": {"value": [0, 600, 3000, 800]}})
        } else {
            json!({"result": {"value": ["https://example.com/", "Example", "complete"]}})
        })
    });
    let mut driver = Driver::new(&host);
    let out = driver.run("browser_scroll", json!({"dy": 600}));
    assert_eq!(
        text(&out),
        "Scrolled by (0, 600); the page is scrolled to x=0, y=600 of 3000 px (the viewport is 800 px high)."
    );
    let wheel = &page.script.calls("Input.dispatchMouseEvent")[0];
    assert_eq!(wheel["type"], "mouseWheel");
    assert_eq!(
        (wheel["x"].as_f64(), wheel["y"].as_f64()),
        (Some(640.0), Some(400.0))
    );
    driver.run("browser_snapshot", json!({}));
    let into = driver.run("browser_scroll", json!({"ref": "@e3"}));
    assert!(text(&into).starts_with("Scrolled @e3 (button \"Log in\") into view;"));
    assert!(driver.run("browser_scroll", json!({})).is_error);
}

fn tiny_jpeg() -> String {
    let image = image::RgbImage::from_pixel(4, 3, image::Rgb([1, 2, 3]));
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
        .encode_image(&image)
        .unwrap();
    base64::engine::general_purpose::STANDARD.encode(jpeg)
}

#[test]
fn screenshots() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script
        .reply("Page.captureScreenshot", json!({"data": tiny_jpeg()}));
    page.script.reply(
        "Page.getLayoutMetrics",
        json!({"cssVisualViewport": {"pageX": 0, "pageY": 50, "clientWidth": 3136, "clientHeight": 1000},
            "cssContentSize": {"width": 3136, "height": 90000}}),
    );
    let mut driver = Driver::new(&host);
    let shot = driver.run("browser_screenshot", json!({}));
    assert!(
        text(&shot)
            .starts_with("The visible part of page 1 (4×3 px for 3136×1000 CSS px: 1 CSS px is "),
        "{}",
        text(&shot)
    );
    assert!(matches!(&shot.content[1], Content::Image { mime, .. } if mime == "image/jpeg"));
    let params = &page.script.calls("Page.captureScreenshot")[0];
    assert_eq!(params["format"], "jpeg");
    assert_eq!(params["clip"]["y"], 50.0);
    assert_eq!(params["clip"]["scale"], 0.5);
    assert_eq!(params["captureBeyondViewport"], false);

    let dir = tempfile::tempdir().unwrap();
    let project = std::fs::canonicalize(dir.path()).unwrap();
    *host.project.borrow_mut() = Some(project.to_str().unwrap().to_owned());
    let path = project.join("shots/full.jpg");
    let outside = driver.run(
        "browser_screenshot",
        json!({"path": project.parent().unwrap().join("x.jpg").to_str().unwrap()}),
    );
    assert_eq!(code(&outside), "browser_path_refused");
    let full = driver.run(
        "browser_screenshot",
        json!({"full_page": true, "path": "shots/full.jpg"}),
    );
    assert!(text(&full).contains("its first 16384 CSS px"));
    assert!(text(&full).contains(&format!("Saved to {}.", path.display())));
    assert!(std::fs::read(&path).unwrap().starts_with(&[0xff, 0xd8]));
    let params = &page.script.calls("Page.captureScreenshot")[1];
    assert_eq!(params["captureBeyondViewport"], true);
    assert_eq!(params["clip"]["height"], 16384.0);

    // Zoomed to 150%: the clip is the same view, counted unzoomed.
    page.script.reply(
        "Page.getLayoutMetrics",
        json!({"cssVisualViewport": {"pageX": 0, "pageY": 50, "clientWidth": 800, "clientHeight": 600, "zoom": 1.5}}),
    );
    driver.run("browser_screenshot", json!({}));
    let params = &page.script.calls("Page.captureScreenshot")[2];
    assert_eq!(params["clip"]["y"], 75.0);
    assert_eq!(params["clip"]["width"], 1200.0);
    assert_eq!(params["clip"]["height"], 900.0);
}

#[test]
fn a_page_just_shown_is_given_a_moment_to_know_it() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    let asked = Rc::new(Cell::new(0));
    let count = asked.clone();
    page.script.on("Runtime.evaluate", move |p, _| {
        Ok(match p["expression"].as_str().unwrap() {
            "document.visibilityState" => {
                count.set(count.get() + 1);
                let state = if count.get() < 3 { "hidden" } else { "visible" };
                json!({"result": {"type": "string", "value": state}})
            }
            _ => json!({"result": {"type": "string", "value": "ran"}}),
        })
    });
    let mut driver = Driver::new(&host);
    // Not just shown: no question asked.
    let ran = driver.run("browser_eval", json!({"expression": "1"}));
    assert!(text(&ran).contains("ran"), "{}", text(&ran));
    assert_eq!(asked.get(), 0);
    // Just shown: the command runs once the page says it is visible.
    page.just_shown.set(true);
    let ran = driver.run("browser_eval", json!({"expression": "1"}));
    assert!(text(&ran).contains("ran"), "{}", text(&ran));
    assert_eq!(asked.get(), 3);
}

#[test]
fn pages_get_an_emulated_screen_that_stays() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script.on("Runtime.evaluate", |p, _| {
        Ok(
            if p["expression"].as_str().unwrap().starts_with("[innerWidth") {
                json!({"result": {"type": "object", "value": [390, 844, 3, true, true]}})
            } else {
                json!({"result": {"type": "undefined"}})
            },
        )
    });
    let mut driver = Driver::new(&host);
    let set = driver.run("browser_resize", json!({"preset": "iphone-14"}));
    assert!(!set.is_error, "{}", text(&set));
    assert!(
        text(&set).starts_with("Page 1 now has a 390×844 at 3×, mobile, touch screen (iphone-14)"),
        "{}",
        text(&set)
    );
    assert!(text(&set).contains(
        "innerWidth 390, innerHeight 844, devicePixelRatio 3, pointer coarse, touch events on"
    ));
    let metrics = &page.script.calls("Emulation.setDeviceMetricsOverride")[0];
    assert_eq!(metrics["width"], 390);
    assert_eq!(metrics["height"], 844);
    assert_eq!(metrics["deviceScaleFactor"], 3.0);
    assert_eq!(metrics["mobile"], true);
    assert_eq!(
        page.script.calls("Emulation.setTouchEmulationEnabled")[0]["enabled"],
        true
    );
    // A click on a touch screen is a tap.
    driver.run("browser_click", json!({"x": 10, "y": 20}));
    let taps = page.script.calls("Input.dispatchTouchEvent");
    assert_eq!(taps.len(), 2);
    assert_eq!(taps[0]["type"], "touchStart");
    assert_eq!(taps[0]["touchPoints"][0]["x"], 10.0);
    assert!(page.script.calls("Input.dispatchMouseEvent").is_empty());
    assert_eq!(
        page.viewports.borrow().as_slice(),
        &[Some("390×844 at 3×, mobile, touch".to_owned())]
    );
    // Later commands on the same client do not set it again.
    driver.run("browser_eval", json!({"expression": "1"}));
    assert_eq!(
        page.script
            .calls("Emulation.setDeviceMetricsOverride")
            .len(),
        1
    );

    // A new client of the page (its renderer went) gets it before the command.
    let (cdp, script) = super::fake::Script::client();
    *page.cdp.borrow_mut() = Some(cdp);
    driver.run("browser_eval", json!({"expression": "1"}));
    assert_eq!(
        script.calls("Emulation.setDeviceMetricsOverride")[0]["width"],
        390
    );

    // Reset: cleared, and not set on later clients.
    let reset = driver.run("browser_resize", json!({"reset": true}));
    assert!(
        text(&reset).starts_with("Page 1 has its tab's own size again."),
        "{}",
        text(&reset)
    );
    assert_eq!(
        script.calls("Emulation.clearDeviceMetricsOverride").len(),
        1
    );
    assert_eq!(page.viewports.borrow().last(), Some(&None));
    let (cdp, again) = super::fake::Script::client();
    *page.cdp.borrow_mut() = Some(cdp);
    driver.run("browser_eval", json!({"expression": "1"}));
    assert!(again.calls("Emulation.setDeviceMetricsOverride").is_empty());

    let bad = driver.run("browser_resize", json!({"preset": "nokia-3310"}));
    assert!(bad.is_error && text(&bad).contains("iphone-14"));
}

#[test]
fn swipes_are_touch_moves() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script.reply(
        "Page.getLayoutMetrics",
        json!({"cssVisualViewport": {"pageX": 0, "pageY": 0, "clientWidth": 400, "clientHeight": 800}}),
    );
    let mut driver = Driver::new(&host);
    let swiped = driver.run(
        "browser_swipe",
        json!({"direction": "left", "x": 300, "y": 100}),
    );
    assert!(!swiped.is_error, "{}", text(&swiped));
    assert!(
        text(&swiped).starts_with("Swiped left 160 px from (300, 100) to (140, 100)"),
        "{}",
        text(&swiped)
    );
    let touches = page.script.calls("Input.dispatchTouchEvent");
    assert_eq!(touches.first().unwrap()["type"], "touchStart");
    assert_eq!(touches.last().unwrap()["type"], "touchEnd");
    assert_eq!(touches.len(), 14);
    let last_move = &touches[touches.len() - 2];
    assert_eq!(last_move["touchPoints"][0]["x"], 140.0);
    // The middle of the page, a distance of its own, upwards.
    let up = driver.run("browser_swipe", json!({"direction": "up", "distance": 300}));
    assert!(
        text(&up)
            .starts_with("Swiped up 300 px from the middle of the page (200, 400) to (200, 100)"),
        "{}",
        text(&up)
    );
    assert!(
        driver
            .run("browser_swipe", json!({"direction": "sideways"}))
            .is_error
    );
    // A hidden page takes no touch: said at once, nothing sent.
    page.script.on("Runtime.evaluate", |p, _| {
        Ok(if p["expression"] == "document.visibilityState" {
            json!({"result": {"type": "string", "value": "hidden"}})
        } else {
            json!({"result": {"type": "undefined"}})
        })
    });
    let sent = page.script.calls("Input.dispatchTouchEvent").len();
    let hidden = driver.run("browser_swipe", json!({"direction": "left"}));
    assert_eq!(code(&hidden), "browser_page_hidden");
    assert_eq!(page.script.calls("Input.dispatchTouchEvent").len(), sent);
}

#[test]
fn eval_results_and_exceptions() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script.on("Runtime.evaluate", |p, _| {
        // By reference: an object is read separately, so the expression
        // runs once whatever it returns.
        assert_ne!(p["returnByValue"], true);
        Ok(match p["expression"].as_str().unwrap() {
            "obj" => json!({"result": {"type": "object", "objectId": "o1"}}),
            "window" => json!({"result": {"type": "object", "className": "Window",
                "description": "Window", "objectId": "w1"}}),
            "body" => json!({"result": {"type": "object", "subtype": "node",
                "className": "HTMLBodyElement", "description": "body#main", "objectId": "n1"}}),
            "nan" => json!({"result": {"type": "number", "unserializableValue": "NaN"}}),
            "nothing" => json!({"result": {"type": "undefined"}}),
            "big" => json!({"result": {"type": "string", "value": "x".repeat(40_000)}}),
            _ => json!({"result": {"type": "object"},
                "exceptionDetails": {"text": "Uncaught", "exception": {"description": "ReferenceError: nope is not defined"}}}),
        })
    });
    page.script.on("Runtime.callFunctionOn", |p, _| {
        assert_eq!(p["returnByValue"], true);
        match p["objectId"].as_str().unwrap() {
            "o1" => Ok(json!({"result": {"type": "object", "value": {"a": [1, 2]}}})),
            "n1" => Ok(json!({"result": {"type": "object", "value": {}}})),
            _ => Err("Object reference chain is too long".into()),
        }
    });
    let mut driver = Driver::new(&host);
    let out = |driver: &mut Driver, e: &str| driver.run("browser_eval", json!({"expression": e}));
    assert_eq!(
        text(&out(&mut driver, "obj")),
        "{\n  \"a\": [\n    1,\n    2\n  ]\n}"
    );
    // Not JSON: described, not an error, and evaluated only once.
    let window = out(&mut driver, "window");
    assert!(!window.is_error);
    assert_eq!(text(&window), "Window");
    let windows = (page.script.calls("Runtime.evaluate").iter())
        .filter(|p| p["expression"] == "window")
        .count();
    assert_eq!(windows, 1);
    assert_eq!(text(&out(&mut driver, "body")), "body#main");
    assert_eq!(page.script.calls("Runtime.releaseObjectGroup").len(), 3);
    assert_eq!(text(&out(&mut driver, "nan")), "NaN");
    assert_eq!(text(&out(&mut driver, "nothing")), "undefined");
    let big = out(&mut driver, "big");
    assert!(text(&big).len() <= MAX_ANSWER && text(&big).contains("return less"));
    let thrown = out(&mut driver, "nope");
    assert!(thrown.is_error);
    assert_eq!(
        text(&thrown),
        "The expression threw: ReferenceError: nope is not defined"
    );
}

#[test]
fn console_and_network_tools() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script.emit(
        "Runtime.consoleAPICalled",
        json!({"type": "error", "timestamp": 0.0, "args": [{"type": "string", "value": "boom"}],
            "stackTrace": {"callFrames": [{"url": "https://example.com/a.js", "lineNumber": 4}]}}),
    );
    page.script.emit(
        "Runtime.consoleAPICalled",
        json!({"type": "log", "timestamp": 0.0, "args": [{"type": "string", "value": "hello"}]}),
    );
    page.script.emit(
        "Network.requestWillBeSent",
        json!({"requestId": "r1", "type": "Fetch", "wallTime": 1.0, "request": {"url": "https://api.test/items", "method": "POST"}}),
    );
    page.script.emit(
        "Network.responseReceived",
        json!({"requestId": "r1", "response": {"status": 201, "mimeType": "application/json"}}),
    );
    page.script.emit(
        "Network.loadingFinished",
        json!({"requestId": "r1", "encodedDataLength": 52.0}),
    );
    page.script.reply(
        "Network.getResponseBody",
        json!({"body": base64::engine::general_purpose::STANDARD.encode("{\"id\":1}"), "base64Encoded": true}),
    );
    let mut driver = Driver::new(&host);
    let errors = text(&driver.run("browser_console", json!({"level": "error"})));
    assert!(errors.starts_with("Console of page 1, oldest first:\n"));
    assert!(errors.contains("error   boom  (https://example.com/a.js:5)"));
    assert!(!errors.contains("hello"));
    assert!(
        driver
            .run("browser_console", json!({"level": "loud"}))
            .is_error
    );
    let all = text(&driver.run("browser_console", json!({"limit": 1})));
    assert!(all.contains("hello") && !all.contains("boom"));

    let network = text(&driver.run("browser_network", json!({"filter": "api.test"})));
    assert!(
        network.ends_with("r1 POST 201 fetch https://api.test/items 52 B"),
        "{network}"
    );
    let body = driver.run("browser_network", json!({"body_of": "r1"}));
    assert_eq!(text(&body), "{\"id\":1}");
    let none = text(&driver.run("browser_network", json!({"filter": "nothing"})));
    assert_eq!(none, "Page 1 has no requests like that.");
}

#[test]
fn cap_cuts_at_a_line_end() {
    let text = (0..5000)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let cut = cap(text.clone(), "ask for less");
    assert!(cut.len() <= MAX_ANSWER);
    let kept = cut.lines().count() - 1;
    assert!(cut.ends_with(&format!(
        "[cut at 30 KB: {} more lines left out; ask for less]",
        5000 - kept
    )));
    assert_eq!(cap("short".into(), "x"), "short");
}

/// A project folder for the calls, symlinks resolved.
fn project(host: &Rc<FakeHost>) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = std::fs::canonicalize(dir.path()).unwrap().join("project");
    std::fs::create_dir_all(&path).unwrap();
    *host.project.borrow_mut() = Some(path.to_str().unwrap().to_owned());
    (dir, path)
}

/// The login form with the button renamed and an alert added.
fn login_failed() -> Value {
    json!({"nodes": [
        node("1", "RootWebArea", "Log in", 1, &["2"]),
        node("2", "main", "", 2, &["3", "4", "5", "6", "7"]),
        node("3", "heading", "Log in", 3, &[]),
        node("4", "textbox", "Email", 104, &[]),
        node("5", "textbox", "Password", 105, &[]),
        node("6", "button", "Try again", 106, &[]),
        node("7", "link", "Forgot password?", 107, &[]),
    ]})
}

#[test]
fn a_click_says_what_it_did() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let script = Rc::downgrade(&page.script);
    let tabs = Rc::downgrade(&host);
    page.script.on("Input.dispatchMouseEvent", move |p, _| {
        if p["type"] == "mouseReleased" {
            let script = script.upgrade().unwrap();
            script.reply("Accessibility.getFullAXTree", login_failed());
            script.emit(
                "Runtime.exceptionThrown",
                json!({"exceptionDetails": {"text": "Uncaught", "exception": {"description": "Error: boom"}}}),
            );
            script.emit(
                "Page.downloadWillBegin",
                json!({"frameId": "F", "guid": "g", "url": "https://example.com/r.csv", "suggestedFilename": "r.csv"}),
            );
            let tabs = tabs.upgrade().unwrap();
            let popup = FakePage::new(7);
            popup.info.borrow_mut().url = "https://example.com/help".into();
            tabs.pages.borrow_mut().push(popup);
        }
        Ok(json!({}))
    });
    let click = text(&driver.run("browser_click", json!({"ref": "@e3"})));
    assert_eq!(
        click,
        "Clicked @e3 (button \"Log in\"). It opened page 7 (https://example.com/help). \
It started a download of \"r.csv\" (https://example.com/r.csv). Console error: \"Error: boom\".\n\
The page changed (+ added, - removed, ~ changed):\n\
~   [@e3] button \"Try again\"\n\
+   [@e4] link \"Forgot password?\""
    );
    // The delta is the new baseline: the same page again is no change.
    let again = text(&driver.run("browser_press", json!({"key": "Tab"})));
    assert_eq!(again, "Pressed Tab. Nothing on the page changed.");
    let delta = text(&driver.run("browser_snapshot", json!({"delta": true})));
    assert!(
        delta.ends_with(": nothing changed since your last snapshot."),
        "{delta}"
    );
}

#[test]
fn a_big_change_asks_for_a_snapshot() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let mut nodes = vec![node(
        "1",
        "RootWebArea",
        "List",
        1,
        &(0..60)
            .map(|i| format!("n{i}"))
            .collect::<Vec<_>>()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    )];
    for i in 0..60 {
        nodes.push(node(
            &format!("n{i}"),
            "button",
            &format!("Item {i}"),
            1000 + i,
            &[],
        ));
    }
    let big = json!({"nodes": nodes});
    let script = Rc::downgrade(&page.script);
    page.script.on("Input.dispatchKeyEvent", move |p, _| {
        if p["type"] == "keyUp" {
            script
                .upgrade()
                .unwrap()
                .reply("Accessibility.getFullAXTree", big.clone());
        }
        Ok(json!({}))
    });
    let press = text(&driver.run("browser_press", json!({"key": "Enter"})));
    assert!(
        press.ends_with("The page changed a lot (65 lines); take a browser_snapshot to see it."),
        "{press}"
    );
}

#[test]
fn a_quiet_dom_is_not_read_again() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let count = Rc::new(std::cell::Cell::new(5.0));
    let counter = count.clone();
    page.script
        .reply("Page.createIsolatedWorld", json!({"executionContextId": 9}));
    page.script.on("Runtime.evaluate", move |p, _| {
        let expression = p["expression"].as_str().unwrap_or("");
        Ok(if p["contextId"] == 9 {
            assert!(expression.contains("__monocodeChanges"));
            json!({"result": {"type": "number", "value": counter.get()}})
        } else if expression.starts_with("[location.href") {
            json!({"result": {"value": ["https://example.com/", "Example", "complete"]}})
        } else {
            json!({"result": {"type": "undefined"}})
        })
    });
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let trees = || page.script.calls("Accessibility.getFullAXTree").len();
    let read = trees();
    let press = text(&driver.run("browser_press", json!({"key": "Tab"})));
    assert_eq!(press, "Pressed Tab. Nothing on the page changed.");
    assert_eq!(trees(), read, "no snapshot when nothing moved");
    // The world is made once per document.
    assert_eq!(page.script.calls("Page.createIsolatedWorld").len(), 1);
    assert_eq!(
        page.script.calls("Page.createIsolatedWorld")[0]["frameId"],
        "F"
    );
    // The DOM moved: the page is read again.
    let script = Rc::downgrade(&page.script);
    let moved = count.clone();
    page.script.on("Input.dispatchKeyEvent", move |p, _| {
        if p["type"] == "keyUp" {
            moved.set(6.0);
            script
                .upgrade()
                .unwrap()
                .reply("Accessibility.getFullAXTree", login_failed());
        }
        Ok(json!({}))
    });
    let press = text(&driver.run("browser_press", json!({"key": "Enter"})));
    assert!(press.contains("~   [@e3] button \"Try again\""), "{press}");
    assert!(trees() > read);
    assert_eq!(page.script.calls("Page.createIsolatedWorld").len(), 1);
    // The DOM moves again but no control does: not "nothing changed".
    let bump = count.clone();
    page.script.on("Input.dispatchKeyEvent", move |p, _| {
        if p["type"] == "keyUp" {
            bump.set(bump.get() + 1.0);
        }
        Ok(json!({}))
    });
    let press = text(&driver.run("browser_press", json!({"key": "Enter"})));
    assert_eq!(
        press,
        "Pressed Enter. The page changed, but none of its controls did (browser_snapshot with mode full shows its text)."
    );
}

#[test]
fn an_action_waits_for_the_navigation_it_started() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let loader = loader_of(&page);
    let script = Rc::downgrade(&page.script);
    let started = Rc::new(std::cell::Cell::new(false));
    let start = started.clone();
    page.script.on("Input.dispatchKeyEvent", move |p, _| {
        if p["type"] == "keyUp" {
            start.set(true);
            script
                .upgrade()
                .unwrap()
                .emit("Page.frameStartedLoading", json!({"frameId": "F"}));
        }
        Ok(json!({}))
    });
    // The new document commits a while after the request starts.
    let polls = Rc::new(std::cell::Cell::new(0));
    let switch = loader.clone();
    page.script.on("Page.getFrameTree", move |_, _| {
        if started.get() {
            polls.set(polls.get() + 1);
            if polls.get() > 10 {
                *switch.borrow_mut() = "L2".into();
            }
        }
        Ok(json!({"frameTree": {"frame": {"id": "F", "loaderId": *switch.borrow(), "url": "https://example.com/"}}}))
    });
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let at = host.clock.now();
    let press = text(&driver.run("browser_press", json!({"key": "Enter"})));
    assert!(
        press.starts_with("Pressed Enter. The page navigated: Page 1 is at https://example.com/"),
        "{press}"
    );
    assert!(press.ends_with("Refs of earlier snapshots no longer work."));
    assert!(host.clock.now() - at >= 400, "it waited for the commit");
    // A stop without a new document (a download, a 204) ends the wait.
    let script = Rc::downgrade(&page.script);
    page.script.on("Input.dispatchKeyEvent", move |p, _| {
        if p["type"] == "keyUp" {
            let script = script.upgrade().unwrap();
            script.emit("Page.frameStartedLoading", json!({"frameId": "F"}));
            script.emit("Page.frameStoppedLoading", json!({"frameId": "F"}));
        }
        Ok(json!({}))
    });
    let at = host.clock.now();
    let press = text(&driver.run("browser_press", json!({"key": "Enter"})));
    assert!(!press.contains("navigated"), "{press}");
    assert!(host.clock.now() - at < 1_000);
}

#[test]
fn delta_snapshots() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let loader = loader_of(&page);
    let mut driver = Driver::new(&host);
    let first = text(&driver.run("browser_snapshot", json!({"delta": true})));
    assert!(
        first.contains(
            "(There is no earlier snapshot to compare; all of it follows.)\n[Main Content]"
        )
    );
    let same = text(&driver.run("browser_snapshot", json!({"delta": true})));
    assert_eq!(
        same,
        "Page 1 \"Log in\" https://example.com/: nothing changed since your last snapshot."
    );
    page.script
        .reply("Accessibility.getFullAXTree", login_failed());
    let changed = text(&driver.run("browser_snapshot", json!({"delta": true})));
    assert_eq!(
        changed,
        "Page 1 \"Log in\" https://example.com/, what changed since your last snapshot (+ added, - removed, ~ changed):\n\
~   [@e3] button \"Try again\"\n\
+   [@e4] link \"Forgot password?\""
    );
    // Another mode is not compared with.
    let full = text(&driver.run("browser_snapshot", json!({"delta": true, "mode": "full"})));
    assert!(full.contains("another mode, selector or depth"));
    // A new document starts over.
    *loader.borrow_mut() = "L2".into();
    let new = text(&driver.run("browser_snapshot", json!({"delta": true, "mode": "full"})));
    assert!(new.contains("(It is a new document since your last snapshot; all of it follows.)"));
}

#[test]
fn expect_url_guards_every_page_tool() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    for (tool, args) in [
        (
            "browser_click",
            json!({"ref": "@e3", "expect_url": "https://shop.test/*"}),
        ),
        (
            "browser_snapshot",
            json!({"expect_url": "https://example.com/other"}),
        ),
        (
            "browser_console",
            json!({"expect_url": "https://shop.test/"}),
        ),
        (
            "browser_goto",
            json!({"url": "a.test", "expect_url": "http://example.com/"}),
        ),
    ] {
        let out = driver.run(tool, args);
        assert_eq!(code(&out), "browser_expected_url_mismatch", "{tool}");
        assert!(text(&out).contains("page 1 is at https://example.com/"));
    }
    assert!(page.script.calls("Input.dispatchMouseEvent").is_empty());
    assert!(page.script.calls("Page.navigate").is_empty());
    for pattern in [
        "https://example.com/",
        "https://example.com",
        "https://example.*/",
    ] {
        let ok = driver.run(
            "browser_click",
            json!({"ref": "@e3", "expect_url": pattern}),
        );
        assert!(!ok.is_error, "{pattern}: {}", text(&ok));
    }
}

#[test]
fn pdfs_are_saved_in_the_project() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    let (_dir, project) = project(&host);
    let pdf = b"%PDF-1.7 fake";
    page.script.reply(
        "Page.printToPDF",
        json!({"data": base64::engine::general_purpose::STANDARD.encode(pdf)}),
    );
    let mut driver = Driver::new(&host);
    let out = driver.run(
        "browser_pdf",
        json!({"path": "out/page.pdf", "landscape": true}),
    );
    let path = project.join("out/page.pdf");
    assert_eq!(
        text(&out),
        format!("Saved page 1 as a PDF (13 B) to {}.", path.display())
    );
    assert_eq!(std::fs::read(&path).unwrap(), pdf);
    let params = &page.script.calls("Page.printToPDF")[0];
    assert_eq!(
        (
            params["landscape"].as_bool(),
            params["printBackground"].as_bool()
        ),
        (Some(true), Some(false))
    );
    for escape in ["../page.pdf", "/tmp/page.pdf"] {
        let refused = driver.run("browser_pdf", json!({"path": escape}));
        assert_eq!(code(&refused), "browser_path_refused", "{escape}");
    }
    assert_eq!(page.script.calls("Page.printToPDF").len(), 1);
    page.script.on("Page.printToPDF", |_, _| {
        Err("PrintToPDF is not implemented".into())
    });
    let failed = driver.run("browser_pdf", json!({"path": "b.pdf"}));
    assert_eq!(code(&failed), "browser_cdp_error");
    assert!(driver.run("browser_pdf", json!({})).is_error);
}

/// Answers the file-input lookups: the ref's input is `input-1`, node 500.
fn file_inputs(page: &FakePage, found: bool, multiple: bool) {
    page.script.on("Runtime.callFunctionOn", move |p, _| {
        let function = p["functionDeclaration"].as_str().unwrap_or("");
        Ok(if function.contains("isConnected") {
            json!({"result": {"type": "boolean", "value": true}})
        } else if function.contains("input[type=file]") {
            if found {
                json!({"result": {"type": "object", "objectId": "input-1"}})
            } else {
                json!({"result": {"type": "object", "subtype": "null", "value": null}})
            }
        } else if function.contains("this.multiple") {
            json!({"result": {"type": "boolean", "value": multiple}})
        } else {
            json!({"result": {"type": "undefined"}})
        })
    });
    page.script.on("DOM.describeNode", |p, _| {
        assert_eq!(p["objectId"], "input-1");
        Ok(json!({"node": {"backendNodeId": 500}}))
    });
}

#[test]
fn uploads_choose_project_files_only() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let (dir, project) = project(&host);
    std::fs::write(project.join("a.txt"), "a").unwrap();
    std::fs::write(project.join("b.png"), "b").unwrap();
    let secret = dir.path().join("secret.txt");
    std::fs::write(&secret, "s").unwrap();
    std::os::unix::fs::symlink(&secret, project.join("link.txt")).unwrap();
    file_inputs(&page, true, false);
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let out = driver.run("browser_upload", json!({"ref": "@e3", "paths": ["a.txt"]}));
    assert_eq!(
        text(&out),
        "Chose \"a.txt\" for @e3 (button \"Log in\"). Nothing on the page changed."
    );
    let set = &page.script.calls("DOM.setFileInputFiles")[0];
    assert_eq!(set["backendNodeId"], 500);
    assert_eq!(
        set["files"],
        json!([project.join("a.txt").to_str().unwrap()])
    );
    // One file only, for an input without multiple.
    let two = driver.run(
        "browser_upload",
        json!({"ref": "@e3", "paths": ["a.txt", "b.png"]}),
    );
    assert!(two.is_error && text(&two).contains("takes one file"));
    for escape in ["link.txt", "../secret.txt", secret.to_str().unwrap()] {
        let refused = driver.run("browser_upload", json!({"ref": "@e3", "paths": [escape]}));
        assert_eq!(code(&refused), "browser_path_refused", "{escape}");
    }
    let missing = driver.run(
        "browser_upload",
        json!({"ref": "@e3", "paths": ["none.txt"]}),
    );
    assert!(missing.is_error && text(&missing).contains("there is no file none.txt"));
    assert!(
        driver
            .run("browser_upload", json!({"ref": "@e3", "paths": []}))
            .is_error
    );
    file_inputs(&page, false, false);
    let none = driver.run("browser_upload", json!({"ref": "@e3", "paths": ["a.txt"]}));
    assert!(none.is_error && text(&none).contains("is not a file input"));
    assert_eq!(page.script.calls("DOM.setFileInputFiles").len(), 1);
    // A button that opens a hidden input from script: its chooser says
    // which input, and the chooser is intercepted only meanwhile.
    let script = Rc::downgrade(&page.script);
    page.script.on("Input.dispatchMouseEvent", move |p, _| {
        if p["type"] == "mouseReleased" {
            script.upgrade().unwrap().emit(
                "Page.fileChooserOpened",
                json!({"frameId": "F", "mode": "selectMultiple", "backendNodeId": 600}),
            );
        }
        Ok(json!({}))
    });
    let chose = driver.run(
        "browser_upload",
        json!({"ref": "@e3", "paths": ["a.txt", "b.png"]}),
    );
    assert!(
        text(&chose).starts_with("Chose \"a.txt\", \"b.png\" for @e3"),
        "{}",
        text(&chose)
    );
    assert_eq!(
        page.script.calls("DOM.setFileInputFiles")[1]["backendNodeId"],
        600
    );
    let intercepts = page.script.calls("Page.setInterceptFileChooserDialog");
    let intercepts: Vec<&Value> = intercepts.iter().map(|c| &c["enabled"]).collect();
    assert_eq!(
        intercepts,
        [&json!(true), &json!(false), &json!(true), &json!(false)]
    );
}

#[test]
fn downloads_land_in_the_project() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let (dir, project) = project(&host);
    *page.download.borrow_mut() = Some(Ok(("r.csv".into(), b"a,b\n".to_vec())));
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let out = driver.run("browser_download", json!({"ref": "@e3"}));
    let file = project.join("downloads/r.csv");
    assert_eq!(
        text(&out),
        format!(
            "Downloaded {} (4 B) from clicking @e3 (button \"Log in\").",
            file.display()
        )
    );
    assert_eq!(page.download_dirs.borrow()[0], project.join("downloads"));
    assert_eq!(page.script.calls("Input.dispatchMouseEvent").len(), 3);

    // By URL, into a folder of the agent's choice.
    let out = driver.run(
        "browser_download",
        json!({"url": "https://example.com/r.csv", "dir": "data/in"}),
    );
    assert!(!out.is_error, "{}", text(&out));
    assert!(project.join("data/in/r.csv").is_file());
    let fetch = page
        .script
        .calls("Runtime.evaluate")
        .into_iter()
        .find(|p| {
            p["expression"]
                .as_str()
                .unwrap()
                .contains("a.download = ''")
        })
        .expect("the page fetched the URL");
    assert!(
        fetch["expression"]
            .as_str()
            .unwrap()
            .contains("\"https://example.com/r.csv\"")
    );
    assert_eq!(fetch["userGesture"], true);

    // Folders outside the project, bad URLs, both or neither.
    std::os::unix::fs::symlink(dir.path(), project.join("up")).unwrap();
    for (args, expected) in [
        (json!({"ref": "@e3", "dir": "../x"}), "browser_path_refused"),
        (json!({"ref": "@e3", "dir": "up"}), "browser_path_refused"),
        (json!({"url": "file:///etc/passwd"}), "browser_url_refused"),
    ] {
        assert_eq!(
            code(&driver.run("browser_download", args.clone())),
            expected,
            "{args}"
        );
    }
    assert!(driver.run("browser_download", json!({})).is_error);
    assert!(
        driver
            .run("browser_download", json!({"ref": "@e3", "url": "a.test"}))
            .is_error
    );
    assert_eq!(page.download_dirs.borrow().len(), 2);

    // Failed, and never finished.
    *page.download.borrow_mut() = Some(Err("canceled".into()));
    let failed = driver.run("browser_download", json!({"ref": "@e3"}));
    assert_eq!(code(&failed), "browser_download_failed");
    assert!(text(&failed).contains("canceled"));
    *page.download.borrow_mut() = None;
    let at = host.clock.now();
    let slow = driver.run(
        "browser_download",
        json!({"ref": "@e3", "timeout_ms": 2000}),
    );
    assert_eq!(code(&slow), "browser_timeout");
    assert!(text(&slow).contains("in 2 s"));
    assert!((2_000..3_000).contains(&(host.clock.now() - at)));
}

#[test]
fn scrolling_a_ref_reports_its_scroll_container() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    page.script.on("Runtime.callFunctionOn", |p, _| {
        let function = p["functionDeclaration"].as_str().unwrap_or("");
        Ok(if function.contains("isConnected") {
            json!({"result": {"value": true}})
        } else if function.contains("scrollTop") {
            json!({"result": {"value": [0, 300, 2000, 400, false]}})
        } else {
            json!({"result": {"type": "undefined"}})
        })
    });
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let out = text(&driver.run("browser_scroll", json!({"ref": "@e3", "dy": 300})));
    assert_eq!(
        out,
        "Scrolled @e3 (button \"Log in\") into view by (0, 300); its scroll container is scrolled to x=0, y=300 of 2000 px (400 px are shown)."
    );
}

#[test]
fn a_permission_the_page_asks_for_during_an_action_is_reported() {
    use crate::browser::sites::{Outcome, PermissionNote};
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    page.permission_notes.borrow_mut().push(PermissionNote {
        seq: 3,
        permissions: vec!["notifications".into()],
        origin: "https://example.com".into(),
        outcome: Outcome::BlockedBySetting,
    });
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let asked = Rc::downgrade(&page);
    page.script.on("Input.dispatchMouseEvent", move |p, _| {
        if p["type"] == "mouseReleased" {
            let page = asked.upgrade().unwrap();
            page.permission_notes.borrow_mut().push(PermissionNote {
                seq: 4,
                permissions: vec!["camera".into(), "microphone".into()],
                origin: "https://example.com".into(),
                outcome: Outcome::DeniedBackground,
            });
        }
        Ok(json!({}))
    });
    let click = text(&driver.run("browser_click", json!({"ref": "@e3"})));
    // Only what the action brought, not the earlier note.
    assert!(
        click.contains(
            r#"permissionRequest {"kind":"camera,microphone","origin":"https://example.com","outcome":"denied_background"}"#
        ),
        "{click}"
    );
    assert!(!click.contains("blocked_by_setting"), "{click}");
    assert!(click.contains("agents cannot grant permissions"), "{click}");

    *page.waiting_permission.borrow_mut() = Some(PermissionNote {
        seq: 5,
        permissions: vec!["geolocation".into()],
        origin: "https://example.com".into(),
        outcome: Outcome::WaitingForUser,
    });
    let tabs = text(&driver.run("browser_tabs", json!({})));
    assert!(
        tabs.contains("a permission prompt for geolocation waits for the user"),
        "{tabs}"
    );
}

#[test]
fn a_passkey_request_is_reported_and_can_be_cancelled() {
    use crate::browser::passkeys::{PasskeyBlock, PasskeyKind, PasskeyNote};
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    let note = |seq, pending, reason| PasskeyNote {
        seq,
        kind: PasskeyKind::Get,
        origin: "https://accounts.google.com".into(),
        pending,
        reason,
    };
    page.passkey_notes.borrow_mut().push(note(2, false, None));
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let asked = Rc::downgrade(&page);
    page.script.on("Input.dispatchMouseEvent", move |p, _| {
        if p["type"] == "mouseReleased" {
            let page = asked.upgrade().unwrap();
            let waiting = note(3, true, Some(PasskeyBlock::BluetoothDenied));
            page.passkey_notes.borrow_mut().push(waiting.clone());
            *page.pending_passkey.borrow_mut() = Some(waiting);
        }
        Ok(json!({}))
    });
    let click = text(&driver.run("browser_click", json!({"ref": "@e3"})));
    assert!(
        click.contains(
            r#"passkeyRequest {"kind":"get","origin":"https://accounts.google.com","state":"pending","reason":"bluetooth_denied"}"#
        ),
        "{click}"
    );
    // Only what the action brought.
    assert!(!click.contains(r#""state":"settled""#), "{click}");

    let tabs = text(&driver.run("browser_tabs", json!({})));
    assert!(
        tabs.contains("a passkey request waits for the user's phone"),
        "{tabs}"
    );
    // Only the user finishes it; an agent can cancel it.
    let accept = driver.run("browser_dialog", json!({"action": "accept"}));
    assert!(text(&accept).contains("only the user"), "{}", text(&accept));
    let dismiss = text(&driver.run("browser_dialog", json!({"action": "dismiss"})));
    assert!(
        dismiss.starts_with("Cancelled the passkey request"),
        "{dismiss}"
    );
    assert!(page.pending_passkey.borrow().is_none());
    let again = driver.run("browser_dialog", json!({"action": "dismiss"}));
    assert!(
        text(&again).contains("has no dialog open"),
        "{}",
        text(&again)
    );
}

#[test]
fn an_untrusted_certificate_stops_an_agents_navigation() {
    use crate::browser::sites::CertBlock;
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script.reply(
        "Page.navigate",
        json!({"frameId": "F", "errorText": "net::ERR_CERT_AUTHORITY_INVALID"}),
    );
    let mut driver = Driver::new(&host);
    let out = driver.run(
        "browser_goto",
        json!({"url": "https://self-signed.badssl.com/"}),
    );
    assert_eq!(code(&out), "browser_cert_error");
    let said = text(&out);
    assert!(said.contains("self-signed.badssl.com"), "{said}");
    assert!(said.contains("ERR_CERT_AUTHORITY_INVALID"), "{said}");
    assert!(said.contains("only the user"), "{said}");

    // The page's own record names it too, in the list and on a reload.
    *page.cert_error.borrow_mut() = Some(CertBlock {
        url: "https://expired.badssl.com/".into(),
        host: "expired.badssl.com".into(),
        error: "ERR_CERT_DATE_INVALID".into(),
        seq: 1,
    });
    let tabs = text(&driver.run("browser_tabs", json!({})));
    assert!(
        tabs.contains("browser_cert_error: expired.badssl.com has no trusted certificate"),
        "{tabs}"
    );
    let reload = driver.run("browser_reload", json!({}));
    assert_eq!(code(&reload), "browser_cert_error");
    assert!(text(&reload).contains("ERR_CERT_DATE_INVALID"));
}

#[test]
fn history_lists_only_the_sessions_projects_visits() {
    use crate::browser::history::{DEFAULT_PROFILE, Transition};
    let host = Rc::new(FakeHost::default());
    let now = crate::time::now_ms() as i64;
    {
        let mut stores = host.history.borrow_mut();
        let store = stores.store(DEFAULT_PROFILE, now).unwrap();
        // The scope's project is /tmp/project.
        let visits = [
            (
                "/tmp/project",
                "http://localhost:5173/",
                "Vite \"app\"",
                Transition::Typed,
                now - 60_000,
            ),
            (
                "/tmp/project",
                "http://localhost:5173/login",
                "Log in",
                Transition::Agent,
                now - 30_000,
            ),
            (
                "/tmp/project",
                "https://old.test/",
                "Old",
                Transition::Link,
                now - 3 * 86_400_000,
            ),
            (
                "/tmp/other",
                "https://secret.test/",
                "Other project",
                Transition::Link,
                now,
            ),
        ];
        for (project, url, title, transition, at) in visits {
            store.record(project, url, title, transition, at).unwrap();
        }
    }
    let mut driver = Driver::new(&host);
    let all = text(&driver.run("browser_history", json!({})));
    assert!(all.contains("3 visits"), "{all}");
    assert!(!all.contains("secret.test"), "{all}");
    let lines: Vec<&str> = all.lines().skip(1).collect();
    assert!(
        lines[0].contains(r#""Log in" http://localhost:5173/login  (agent)"#),
        "{all}"
    );
    assert!(
        lines[1].contains(r#""Vite \"app\"" http://localhost:5173/  (typed)"#),
        "{all}"
    );

    let found = text(&driver.run("browser_history", json!({"query": "LOGIN"})));
    assert!(
        found.contains("localhost:5173/login") && !found.contains("Vite"),
        "{found}"
    );
    // Even a query naming the other project's page finds nothing of it.
    let other = text(&driver.run("browser_history", json!({"query": "secret"})));
    assert!(
        other.starts_with("No page in this project's history matches"),
        "{other}"
    );

    let recent = text(&driver.run("browser_history", json!({"since": "1d"})));
    assert!(!recent.contains("old.test"), "{recent}");
    let one = text(&driver.run("browser_history", json!({"limit": 1})));
    assert!(one.contains("There may be more"), "{one}");
    assert!(driver.run("browser_history", json!({"limit": 0})).is_error);
    assert!(
        driver
            .run("browser_history", json!({"since": "soon"}))
            .is_error
    );

    // Another project's session sees its own.
    *host.project.borrow_mut() = Some("/tmp/other/".into());
    let theirs = text(&driver.run("browser_history", json!({})));
    assert!(
        theirs.contains("secret.test") && !theirs.contains("localhost"),
        "{theirs}"
    );
}

fn credential(username: &str, password: &str) -> crate::browser::passwords::Credential {
    crate::browser::passwords::Credential {
        username: username.into(),
        password: password.into(),
    }
}

#[test]
fn saved_passwords_are_masked_in_everything_an_agent_reads() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    let secret = "Tr0ub4dor&3 x";
    *page.logins.borrow_mut() = Ok(vec![credential("alice", secret)]);
    page.script.emit(
        "Runtime.consoleAPICalled",
        json!({"type": "log", "timestamp": 0.0, "args": [{"type": "string", "value": format!("pw={secret}")}]}),
    );
    page.script.emit(
        "Network.requestWillBeSent",
        json!({"requestId": "r1", "type": "Fetch", "wallTime": 1.0,
            "request": {"url": "https://example.com/login?pw=Tr0ub4dor%263+x", "method": "GET"}}),
    );
    page.script.on("Runtime.evaluate", move |p, _| {
        Ok(match p["expression"].as_str().unwrap() {
            "read" => json!({"result": {"type": "string", "value": "Tr0ub4dor&3 x"}}),
            "throw" => {
                json!({"result": {"type": "object"}, "exceptionDetails": {"text": "Uncaught",
                "exception": {"description": "Error: bad Tr0ub4dor&3 x"}}})
            }
            _ => json!({"result": {"type": "undefined"}}),
        })
    });
    page.script.reply(
        "Accessibility.getFullAXTree",
        json!({"nodes": [
            {"nodeId": "1", "backendDOMNodeId": 1, "role": {"value": "RootWebArea"}, "name": {"value": "Sign in"}, "childIds": ["2"]},
            {"nodeId": "2", "backendDOMNodeId": 2, "role": {"value": "StaticText"}, "name": {"value": "Your password: Tr0ub4dor&3 x"}},
        ]}),
    );
    let mut driver = Driver::new(&host);
    let answers = [
        driver.run("browser_console", json!({})),
        driver.run("browser_network", json!({})),
        driver.run("browser_eval", json!({"expression": "read"})),
        driver.run("browser_eval", json!({"expression": "throw"})),
        driver.run("browser_snapshot", json!({"mode": "full"})),
    ];
    for answer in &answers {
        let said = text(answer);
        assert!(!said.contains("Tr0ub4dor"), "{said}");
    }
    assert!(text(&answers[0]).contains("pw=••••"));
    assert!(text(&answers[1]).contains("pw=••••"));
    assert_eq!(text(&answers[2]), "\"••••\"");
    assert!(text(&answers[4]).contains("Your password: ••••"));
}

/// A page whose sign-in form fills.
fn login_page(host: &Rc<FakeHost>) -> Rc<FakePage> {
    let page = host.page(1);
    page.script.reply(
        "Page.createIsolatedWorld",
        json!({"executionContextId": 30}),
    );
    page.script.on("Runtime.callFunctionOn", |p, _| {
        let function = p["functionDeclaration"].as_str().unwrap_or("");
        Ok(if function.contains("__monocodePasswords") {
            json!({"result": {"type": "object", "value": {"ok": true, "username": true, "password": true}}})
        } else if function.contains("isConnected") {
            json!({"result": {"type": "boolean", "value": true}})
        } else {
            json!({"result": {"type": "undefined"}})
        })
    });
    page
}

#[test]
fn an_agent_fills_a_saved_login_without_seeing_it() {
    let host = FakeHost::with_pages(&[1]);
    let page = login_page(&host);
    *page.logins.borrow_mut() = Ok(vec![credential("alice", "s3cret-pw")]);
    let mut driver = Driver::new(&host);
    let filled = driver.run("browser_fill_login", json!({}));
    assert!(!filled.is_error, "{}", text(&filled));
    let said = text(&filled);
    assert!(
        said.starts_with(
            "Filled the saved login \"alice\" for https://example.com (user name and password)"
        ),
        "{said}"
    );
    assert!(!said.contains("s3cret"));
    // Filled in the watcher's world, the password an argument.
    let fill = (page.script.calls("Runtime.callFunctionOn").into_iter())
        .find(|c| {
            c["functionDeclaration"]
                .as_str()
                .unwrap()
                .contains("__monocodePasswords")
        })
        .unwrap();
    assert_eq!(fill["executionContextId"], 30);
    assert_eq!(fill["arguments"][1]["value"], "s3cret-pw");
    assert_eq!(*page.logins_used.borrow(), ["alice"]);
}

#[test]
fn fill_login_says_which_logins_there_are_and_why_not() {
    let host = FakeHost::with_pages(&[1]);
    let page = login_page(&host);
    let mut driver = Driver::new(&host);
    // No vault for the page (throwaway profile, locked, off).
    let none = driver.run("browser_fill_login", json!({}));
    assert!(text(&none).starts_with("browser_no_login: no saved passwords here"));
    *page.logins.borrow_mut() = Ok(vec![]);
    let empty = driver.run("browser_fill_login", json!({}));
    assert!(text(&empty).contains("no saved login for https://example.com"));
    *page.logins.borrow_mut() = Ok(vec![
        credential("alice", "aaaa1"),
        credential("bob", "bbbb2"),
    ]);
    let which = driver.run("browser_fill_login", json!({}));
    assert!(which.is_error);
    assert_eq!(
        text(&which),
        "https://example.com has 2 saved logins: \"alice\", \"bob\"; say which with username"
    );
    let unknown = driver.run("browser_fill_login", json!({"username": "carol"}));
    assert!(text(&unknown).starts_with("browser_no_login: no saved login for \"carol\""));
    let bob = driver.run("browser_fill_login", json!({"username": "bob"}));
    assert!(!bob.is_error && !text(&bob).contains("bbbb2"));
    assert_eq!(*page.logins_used.borrow(), ["bob"]);
    // Off the web there is nothing to fill.
    page.info.borrow_mut().url = "about:blank".into();
    let blank = driver.run("browser_fill_login", json!({}));
    assert!(text(&blank).starts_with("browser_no_login: page 1 is not a web site"));
}

#[test]
fn action_effects_mask_saved_passwords_too() {
    let host = FakeHost::with_pages(&[1]);
    let page = page_with(&host, 1);
    *page.logins.borrow_mut() = Ok(vec![credential("alice", "Tr0ub4dor&3 x")]);
    let mut driver = Driver::new(&host);
    driver.run("browser_snapshot", json!({}));
    let script = Rc::downgrade(&page.script);
    page.script.on("Input.dispatchMouseEvent", move |p, _| {
        if p["type"] == "mouseReleased" {
            // The page shows the password on its button now.
            let mut tree = login_failed();
            tree["nodes"][5]["name"]["value"] = json!("Copy Tr0ub4dor&3 x");
            script
                .upgrade()
                .unwrap()
                .reply("Accessibility.getFullAXTree", tree);
        }
        Ok(json!({}))
    });
    let click = text(&driver.run("browser_click", json!({"ref": "@e3"})));
    assert!(!click.contains("Tr0ub4dor"), "{click}");
    assert!(click.contains("[@e3] button \"Copy ••••\""), "{click}");
}

#[test]
fn tabs_are_organized_through_the_host() {
    let host = FakeHost::with_pages(&[1, 2, 3]);
    let mut driver = Driver::new(&host);
    let pinned = driver.run(
        "browser_tabs_organize",
        json!({"action": "pin", "pages": [1, "2", 1]}),
    );
    assert_eq!(text(&pinned), "Organized.");
    let renamed = driver.run(
        "browser_tabs_organize",
        json!({"action": "rename", "pages": [3], "name": " Docs "}),
    );
    assert!(!renamed.is_error, "{}", text(&renamed));
    let moved = driver.run(
        "browser_tabs_organize",
        json!({"action": "move_to_folder", "pages": [2], "folder": "Work/ Docs/"}),
    );
    assert!(!moved.is_error, "{}", text(&moved));
    let split = driver.run(
        "browser_tabs_organize",
        json!({"action": "split", "pages": [1, 2, 3]}),
    );
    assert!(!split.is_error, "{}", text(&split));
    let undo = driver.run(
        "browser_tabs_organize",
        json!({"action": "undo", "pages": [1]}),
    );
    assert!(!undo.is_error, "{}", text(&undo));
    assert_eq!(
        host.organized.borrow().as_slice(),
        &[
            (TabsAction::Pin, vec![1, 2]),
            (TabsAction::Rename("Docs".into()), vec![3]),
            (TabsAction::MoveToFolder("Work/Docs".into()), vec![2]),
            (TabsAction::Split, vec![1, 2, 3]),
            (TabsAction::Undo, vec![]),
        ]
    );
}

#[test]
fn organizing_tabs_checks_its_arguments() {
    let host = FakeHost::with_pages(&[1, 2]);
    let mut driver = Driver::new(&host);
    for args in [
        json!({}),
        json!({"action": "shuffle", "pages": [1]}),
        json!({"action": "rename", "pages": [1]}),
        json!({"action": "rename", "pages": [1], "name": "  "}),
        json!({"action": "move_to_folder", "pages": [1]}),
        json!({"action": "move_to_folder", "pages": [1], "folder": "/ /"}),
        json!({"action": "split", "pages": [1]}),
        json!({"action": "split", "pages": [1, 1]}),
        json!({"action": "pin"}),
        json!({"action": "pin", "pages": []}),
        json!({"action": "pin", "pages": 1}),
        json!({"action": "pin", "pages": [true]}),
    ] {
        let answer = driver.run("browser_tabs_organize", args.clone());
        assert!(answer.is_error, "{args}: {}", text(&answer));
    }
    let missing = driver.run(
        "browser_tabs_organize",
        json!({"action": "archive", "pages": [1, 9]}),
    );
    assert_eq!(code(&missing), "browser_no_page");
    assert!(host.organized.borrow().is_empty());
}

#[test]
fn a_read_only_session_only_reads() {
    let host = FakeHost::with_pages(&[1]);
    page_with(&host, 1);
    host.read_only.set(true);
    let mut driver = Driver::new(&host);
    for (tool, args) in [
        ("browser_click", json!({"page": 1, "x": 5, "y": 5})),
        (
            "browser_tabs_organize",
            json!({"action": "pin", "pages": [1]}),
        ),
        ("browser_tab_close", json!({"page": 1})),
    ] {
        let refused = driver.run(tool, args);
        assert_eq!(code(&refused), "browser_read_only", "{tool}");
    }
    assert!(host.organized.borrow().is_empty());
    assert!(host.closed.borrow().is_empty());
    // A background tab of its own, to read, still opens.
    let opened = driver.run("browser_tab_open", json!({"url": "example.com"}));
    assert_ne!(code(&opened), "browser_read_only", "{}", text(&opened));
    assert!(!driver.run("browser_tabs", json!({})).is_error);
    let snapshot = driver.run("browser_snapshot", json!({"page": 1}));
    assert!(!snapshot.is_error, "{}", text(&snapshot));
    // Unknown tools still say so.
    assert_ne!(
        code(&driver.run("browser_fly", json!({}))),
        "browser_read_only"
    );
}

#[test]
fn tabs_say_where_pages_sit_in_the_sidebar() {
    let host = FakeHost::with_pages(&[1, 2]);
    host.page(1).info.borrow_mut().place = Some("Pinned › Work · split".into());
    let mut driver = Driver::new(&host);
    let tabs = text(&driver.run("browser_tabs", json!({})));
    assert!(
        tabs.contains("1 \"Example\" https://example.com/ (in Pinned › Work · split)"),
        "{tabs}"
    );
    assert!(
        tabs.contains("2 \"Example\" https://example.com/\n")
            || tabs.ends_with("2 \"Example\" https://example.com/"),
        "{tabs}"
    );
}

/// Answers `browser_page_read`'s reader by the selector it was given.
fn reader_page(host: &Rc<FakeHost>) -> Rc<RefCell<Vec<String>>> {
    let seen: Rc<RefCell<Vec<String>>> = Rc::default();
    let log = seen.clone();
    host.page(1).script.on("Runtime.evaluate", move |p, _| {
        let expression = p["expression"].as_str().unwrap();
        if !(expression.starts_with("(function(o)") && expression.contains("const CHROME")) {
            return Ok(json!({"result": {"type": "undefined"}}));
        }
        log.borrow_mut().push(expression.to_owned());
        let value = if expression.contains(r##""selector":"#none""##) {
            json!({"error": "no_match"})
        } else if expression.contains(r#""selector":"[""#) {
            json!({"error": "selector"})
        } else if expression.contains(r##""selector":"#boom""##) {
            json!({"error": "failed", "message": "x is null"})
        } else if expression.contains(r##""selector":"#long""##) {
            json!({"title": "Long", "url": "https://example.com/long", "markdown": format!("{}\n", "x".repeat(99)).repeat(10), "more": 0})
        } else if expression.contains(r##""selector":"#huge""##) {
            json!({"title": "Huge", "url": "https://example.com/huge", "markdown": "start", "more": 0, "partial": true})
        } else {
            json!({"title": " Docs \n Home ", "url": "https://example.com/docs", "markdown": "## Intro\n\nHello [world](https://example.com/w).\n", "more": 0})
        };
        Ok(json!({"result": {"type": "object", "value": value}}))
    });
    seen
}

#[test]
fn pages_are_read_as_markdown() {
    let host = FakeHost::with_pages(&[1]);
    let seen = reader_page(&host);
    let mut driver = Driver::new(&host);
    let read = driver.run("browser_page_read", json!({"page": 1}));
    assert!(!read.is_error, "{}", text(&read));
    assert_eq!(
        text(&read),
        "# Docs Home\nURL: https://example.com/docs\n\n## Intro\n\nHello [world](https://example.com/w)."
    );
    assert!(
        seen.borrow()[0].contains(r#""links":true"#),
        "{}",
        seen.borrow()[0]
    );

    let plain = driver.run("browser_page_read", json!({"page": 1, "links": false}));
    assert!(!plain.is_error, "{}", text(&plain));
    assert!(seen.borrow()[1].contains(r#""links":false"#));

    // max_chars is at least 500: the cut falls at the line end before it.
    let long = text(&driver.run(
        "browser_page_read",
        json!({"page": 1, "selector": "#long", "max_chars": 10}),
    ));
    assert!(
        long.starts_with("# Long\nURL: https://example.com/long\n\nxxx"),
        "{long}"
    );
    assert!(
        long.ends_with("x\n\n…(truncated: 500 more characters; read a part with selector)"),
        "{long}"
    );
    let huge = text(&driver.run("browser_page_read", json!({"page": 1, "selector": "#huge"})));
    assert!(
        huge.contains("start\n\n…(the page is too big to read whole"),
        "{huge}"
    );

    let none = driver.run("browser_page_read", json!({"page": 1, "selector": "#none"}));
    assert_eq!(code(&none), "browser_not_found");
    assert!(text(&none).contains("\"#none\""), "{}", text(&none));
    let bad = driver.run("browser_page_read", json!({"page": 1, "selector": "["}));
    assert!(bad.is_error);
    assert!(
        text(&bad).contains("is not a valid CSS selector"),
        "{}",
        text(&bad)
    );
    let boom = driver.run("browser_page_read", json!({"page": 1, "selector": "#boom"}));
    assert_eq!(code(&boom), "browser_read_failed");
    assert!(text(&boom).contains("x is null"));

    let asked = seen.borrow().len();
    for args in [
        json!({"page": 1, "max_chars": "lots"}),
        json!({"page": 1, "max_chars": 0}),
        json!({"page": 1, "links": "yes"}),
        json!({"page": 1, "selector": 5}),
    ] {
        let answer = driver.run("browser_page_read", args.clone());
        assert!(answer.is_error, "{args}: {}", text(&answer));
    }
    assert_eq!(seen.borrow().len(), asked, "bad arguments read nothing");
    assert!(!NEEDS_APPROVAL.contains(&"browser_page_read"));
}

#[test]
fn quotes_are_highlighted_for_the_user() {
    let host = FakeHost::with_pages(&[1]);
    let page = host.page(1);
    page.script.on("Runtime.evaluate", |p, _| {
        let expression = p["expression"].as_str().unwrap();
        if !expression.contains("socode-quote") {
            return Ok(json!({"result": {"type": "undefined"}}));
        }
        let value = if expression.contains(r#""clear":true"#) {
            json!({"cleared": true})
        } else if expression.contains("missing words") {
            json!({"found": false})
        } else {
            assert!(
                expression.contains(r#""text":"quick  brown""#),
                "{expression}"
            );
            json!({"found": true, "method": "highlight", "context": "The quick brown fox jumps."})
        };
        Ok(json!({"result": {"type": "object", "value": value}}))
    });
    let mut driver = Driver::new(&host);
    let found = text(&driver.run(
        "browser_highlight",
        json!({"page": 1, "text": " quick  brown "}),
    ));
    assert!(
        found.starts_with(
            "Found \"quick brown\" on page 1: scrolled to the middle of the view and highlighted."
        ),
        "{found}"
    );
    assert!(
        found.contains("In context: \"The quick brown fox jumps.\""),
        "{found}"
    );
    assert!(found.contains("browser_tab_show"), "{found}");
    page.info.borrow_mut().shown = true;
    let shown = text(&driver.run(
        "browser_highlight",
        json!({"page": 1, "text": "quick  brown"}),
    ));
    assert!(!shown.contains("browser_tab_show"), "{shown}");

    let missing = driver.run(
        "browser_highlight",
        json!({"page": 1, "text": "missing words"}),
    );
    assert_eq!(code(&missing), "browser_not_found");
    assert!(text(&missing).contains("browser_page_read"));
    let cleared = driver.run("browser_highlight", json!({"page": 1, "clear": true}));
    assert_eq!(text(&cleared), "Removed the highlight from page 1.");

    let asked = page.script.calls("Runtime.evaluate").len();
    for args in [
        json!({"page": 1}),
        json!({"page": 1, "text": "   "}),
        json!({"page": 1, "text": "a".repeat(2001)}),
    ] {
        let answer = driver.run("browser_highlight", args.clone());
        assert!(answer.is_error, "{args}: {}", text(&answer));
    }
    let after = page.script.calls("Runtime.evaluate");
    assert!(
        after[asked..].iter().all(|c| !c["expression"]
            .as_str()
            .unwrap_or("")
            .contains("socode-quote")),
        "bad arguments highlight nothing"
    );
}

fn layer(id: u64, name: &str, domain: &str, enabled: bool) -> crate::browser::LayerInfo {
    crate::browser::LayerInfo {
        id,
        name: name.into(),
        domain: domain.into(),
        enabled,
        css: String::new(),
        javascript: String::new(),
        hide: Vec::new(),
        last_error: None,
        versions: 0,
    }
}

#[test]
fn layers_show_their_earlier_versions_and_last_error() {
    let host = FakeHost::with_pages(&[1]);
    let mut broken = layer(5, "Broken", "example.com", true);
    broken.javascript = "boom()".into();
    broken.versions = 2;
    broken.last_error =
        Some("ReferenceError: boom is not defined (on https://example.com/a)".into());
    let mut once = layer(6, "Once", "example.com", true);
    once.versions = 1;
    host.layers.borrow_mut().extend([broken, once]);
    let mut driver = Driver::new(&host);
    let all = text(&driver.run("browser_layers", json!({})));
    assert!(
        all.contains(
            "5 \"Broken\" example.com on (CSS none, JavaScript 6 B, hides 0, 2 earlier versions) \
             JavaScript error: \"ReferenceError: boom is not defined (on https://example.com/a)\""
        ),
        "{all}"
    );
    assert!(
        all.ends_with(
            "6 \"Once\" example.com on (CSS none, JavaScript none, hides 0, 1 earlier version)"
        ),
        "{all}"
    );
    let full = text(&driver.run("browser_layers", json!({"id": 5})));
    assert!(
        full.contains(
            "It keeps 2 earlier versions; browser_layer_change revert brings back the previous one.\n"
        ),
        "{full}"
    );
    assert!(
        full.contains("Its JavaScript last threw: \"ReferenceError: boom is not defined"),
        "{full}"
    );
}

#[test]
fn layers_are_listed_by_site_and_shown_in_full() {
    let host = FakeHost::with_pages(&[1]);
    let mut focus = layer(3, "Focus", "www.youtube.com", true);
    focus.css = "#related{display:none}".into();
    focus.hide = vec!["#comments".into()];
    let mut dark = layer(4, "Dark", "example.com", false);
    dark.css = "x".repeat(2048);
    dark.javascript = "console.log(1)".into();
    host.layers.borrow_mut().extend([focus, dark]);
    let mut driver = Driver::new(&host);

    let all = text(&driver.run("browser_layers", json!({})));
    assert!(
        all.contains("3 \"Focus\" www.youtube.com on (CSS 22 B, JavaScript none, hides 1)"),
        "{all}"
    );
    assert!(
        all.contains("4 \"Dark\" example.com off (CSS 2.0 KB, JavaScript 14 B, hides 0)"),
        "{all}"
    );
    let site = text(&driver.run(
        "browser_layers",
        json!({"domain": "https://WWW.YouTube.com/watch?v=1"}),
    ));
    assert!(site.starts_with("Layers of www.youtube.com"), "{site}");
    assert!(!site.contains("Dark"), "{site}");
    let of_page = text(&driver.run("browser_layers", json!({"page": 1})));
    assert!(of_page.contains("\"Dark\""), "{of_page}");
    let empty = text(&driver.run("browser_layers", json!({"domain": "nothing.test"})));
    assert!(
        empty.starts_with("There are no Layers for nothing.test yet"),
        "{empty}"
    );
    assert_eq!(
        host.layer_queries.borrow().as_slice(),
        &[
            None,
            Some("www.youtube.com".to_owned()),
            Some("example.com".to_owned()),
            Some("nothing.test".to_owned()),
        ]
    );

    let full = text(&driver.run("browser_layers", json!({"id": 3})));
    assert!(
        full.starts_with("Layer 3 \"Focus\" for www.youtube.com, on.\nHides:\n- #comments\n"),
        "{full}"
    );
    assert!(
        full.contains("CSS:\n```css\n#related{display:none}\n```"),
        "{full}"
    );
    assert!(full.ends_with("JavaScript: none."), "{full}");
    assert_eq!(
        code(&driver.run("browser_layers", json!({"id": 9}))),
        "browser_no_layer"
    );
    assert_eq!(
        code(&driver.run("browser_layers", json!({"page": 99}))),
        "browser_no_page"
    );
    for args in [
        json!({"domain": "a.test", "page": 1}),
        json!({"domain": 5}),
        json!({"domain": " "}),
        json!({"id": "x"}),
    ] {
        let answer = driver.run("browser_layers", args.clone());
        assert!(answer.is_error, "{args}: {}", text(&answer));
    }
    assert!(!NEEDS_APPROVAL.contains(&"browser_layers"));
}

#[test]
fn layer_previews_check_their_draft() {
    use crate::browser::LayerDraft;
    let host = FakeHost::with_pages(&[1]);
    let mut driver = Driver::new(&host);
    let shown = driver.run(
        "browser_layer_preview",
        json!({"page": 1, "css": "body{color:red}", "hide": ["#ad", " ", "#ad", ".x"], "name": "  Red   text ", "id": "3"}),
    );
    assert_eq!(
        text(&shown),
        "Previewing the Layer on page 1 (not saved; a reload takes it away). Applied."
    );
    let cleared = driver.run("browser_layer_preview", json!({"page": 1, "clear": true}));
    assert_eq!(
        text(&cleared),
        "Took the Layer preview away from page 1. Applied."
    );
    for args in [
        json!({"page": 1}),
        json!({"page": 1, "css": " ", "javascript": ""}),
        json!({"page": 1, "hide": "#ad"}),
        json!({"page": 1, "hide": [1]}),
        json!({"page": 1, "css": 5}),
        json!({"page": 1, "css": "a", "id": "x"}),
        json!({"page": 1, "css": "a".repeat(256 * 1024 + 1)}),
    ] {
        let answer = driver.run("browser_layer_preview", args.clone());
        assert!(answer.is_error, "{args}: {}", text(&answer));
    }
    assert_eq!(
        host.previews.borrow().as_slice(),
        &[
            (
                1,
                Some(LayerDraft {
                    id: Some(3),
                    name: "Red text".into(),
                    css: "body{color:red}".into(),
                    javascript: String::new(),
                    hide: vec!["#ad".into(), ".x".into()],
                })
            ),
            (1, None),
        ]
    );
    assert!(!NEEDS_APPROVAL.contains(&"browser_layer_preview"));
}

#[test]
fn layers_are_saved_for_a_pages_site_with_approval() {
    use crate::browser::LayerDraft;
    let host = FakeHost::with_pages(&[1, 2]);
    host.page(2).info.borrow_mut().url = "file:///tmp/a.html".into();
    let mut driver = Driver::new(&host);
    let saved = text(&driver.run(
        "browser_layer_save",
        json!({"page": 1, "javascript": "document.title = 'x'", "name": "Title"}),
    ));
    assert_eq!(
        saved,
        "Saved Layer 7 \"Title\": it is on for every page of example.com from now on.\n7 \"Title\" example.com on (CSS none, JavaScript 20 B, hides 0)"
    );
    let again = text(&driver.run(
        "browser_layer_save",
        json!({"page": 1, "id": 3, "hide": ["#ad"]}),
    ));
    assert!(
        again.starts_with("Saved a new version of Layer 3 "),
        "{again}"
    );
    assert_eq!(
        host.saves.borrow().as_slice(),
        &[
            (
                1,
                LayerDraft {
                    id: None,
                    name: "Title".into(),
                    css: String::new(),
                    javascript: "document.title = 'x'".into(),
                    hide: Vec::new(),
                }
            ),
            (
                1,
                LayerDraft {
                    id: Some(3),
                    hide: vec!["#ad".into()],
                    ..LayerDraft::default()
                }
            ),
        ]
    );
    let no_page = driver.run("browser_layer_save", json!({"css": "a"}));
    assert!(no_page.is_error);
    assert!(
        text(&no_page).starts_with("page is required"),
        "{}",
        text(&no_page)
    );
    assert!(
        driver
            .run("browser_layer_save", json!({"page": 1}))
            .is_error
    );
    assert_eq!(
        code(&driver.run("browser_layer_save", json!({"page": 9, "css": "a"}))),
        "browser_no_page"
    );
    assert_eq!(
        code(&driver.run("browser_layer_save", json!({"page": 2, "css": "a"}))),
        "browser_no_site"
    );
    assert_eq!(
        code(&driver.run(
            "browser_layer_save",
            json!({"page": 1, "css": "a", "expect_url": "https://other.test/"}),
        )),
        "browser_expected_url_mismatch"
    );
    assert_eq!(host.saves.borrow().len(), 2);
    // The user sees and approves each save and each change (K76).
    assert!(NEEDS_APPROVAL.contains(&"browser_layer_save"));
    assert!(NEEDS_APPROVAL.contains(&"browser_layer_change"));
}

#[test]
fn layers_are_turned_on_off_and_removed() {
    use crate::browser::LayerChange;
    let host = FakeHost::with_pages(&[1]);
    let mut driver = Driver::new(&host);
    let off = driver.run(
        "browser_layer_change",
        json!({"id": 3, "change": "disable"}),
    );
    assert_eq!(text(&off), "Layer 3: Disable.");
    let removed = driver.run(
        "browser_layer_change",
        json!({"id": "4", "change": "remove"}),
    );
    assert!(!removed.is_error, "{}", text(&removed));
    assert!(
        !driver
            .run("browser_layer_change", json!({"id": 5, "change": "enable"}))
            .is_error
    );
    assert_eq!(
        text(&driver.run(
            "browser_layer_change",
            json!({"id": 6, "change": "revert"})
        )),
        "Layer 6: Revert."
    );
    for args in [
        json!({"id": 3}),
        json!({"change": "enable"}),
        json!({"id": 3, "change": "pause"}),
        json!({"id": -1, "change": "enable"}),
    ] {
        let answer = driver.run("browser_layer_change", args.clone());
        assert!(answer.is_error, "{args}: {}", text(&answer));
    }
    assert_eq!(
        host.layer_changes.borrow().as_slice(),
        &[
            (3, LayerChange::Disable),
            (4, LayerChange::Remove),
            (5, LayerChange::Enable),
            (6, LayerChange::Revert),
        ]
    );
}

#[test]
fn a_read_only_session_reads_and_highlights_but_changes_no_layer() {
    let host = FakeHost::with_pages(&[1]);
    reader_page(&host);
    host.read_only.set(true);
    let mut driver = Driver::new(&host);
    for (tool, args) in [
        ("browser_layer_preview", json!({"page": 1, "css": "a{}"})),
        ("browser_layer_save", json!({"page": 1, "css": "a{}"})),
        ("browser_layer_change", json!({"id": 1, "change": "remove"})),
    ] {
        assert_eq!(code(&driver.run(tool, args)), "browser_read_only", "{tool}");
    }
    assert!(host.previews.borrow().is_empty());
    assert!(host.saves.borrow().is_empty());
    assert!(host.layer_changes.borrow().is_empty());
    for (tool, args) in [
        ("browser_layers", json!({})),
        ("browser_page_read", json!({"page": 1})),
        ("browser_highlight", json!({"page": 1, "clear": true})),
    ] {
        let answer = driver.run(tool, args);
        assert!(!answer.is_error, "{tool}: {}", text(&answer));
    }
}
