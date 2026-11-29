//! Browser mode's Copilot (docs/native/browser/copilot-and-layers.md): a
//! chat beside the page, toggled by the header's button or ⌘E, whose agent
//! works the user's own tabs through the `monocode_browser` tools.
//!
//! The chat is an ordinary session of the window's project (K71), named
//! from its first message like any chat; the panel shows it narrow, with
//! its own empty state (`conversation/copilot_hero.rs`). Its agent sees
//! Browser mode's tabs (`browser_agent.rs`), may organise the sidebar
//! (`browser_tabs_organize`) and reads only, asks first or acts on its own
//! as the chat's access mode says (K77). Grabs, captures and Send to Chat
//! from Browser mode go to it while the panel is open. The panel also
//! lists the Copilot's chats and page watches, and the Layers by site.
use super::*;
use crate::conversation::copilot_hero::{CopilotAction, CopilotHeroEvent, CopilotPage};
use crate::modes::CopilotState;

actions!(
    workspace,
    [
        /// ⌘E in Browser mode: the Copilot panel opens or closes.
        ToggleBrowseCopilot
    ]
);

/// The quick actions every Copilot has: a name, an icon and the prompt it
/// puts in the composer ("this site" becomes the page's host).
const BUILT_IN_ACTIONS: [(&str, &str, &str); 5] = [
    (
        "Summarize",
        "list-bullet",
        "Summarize this page in a few bullet points, with links to the key quotes.",
    ),
    (
        "Tidy tabs",
        "folder-tree",
        "Tidy my Today tabs: put them into pinned folders by topic and archive duplicates and \
         ones I am clearly done with. Show me the plan first.",
    ),
    (
        "Compare tabs",
        "file-diff",
        "Compare the open tabs about this topic in one table: ",
    ),
    (
        "Extract data",
        "arrow-down-circle",
        "Extract the main data on this page (tables, lists, prices) into a CSV file.",
    ),
    ("New Layer", "wand", "Create a Layer for this site that "),
];

/// The developer's quick actions, for a local page (`is_local_page`).
const DEV_ACTIONS: [(&str, &str, &str); 3] = [
    (
        "Debug page",
        "bug",
        "Read this page's console errors and failed network requests (browser_console, \
         browser_network), explain the cause and fix it in the project's code, then reload \
         the page and check.",
    ),
    (
        "Responsive check",
        "smart-phone",
        "Check this page at phone, tablet and desktop sizes with browser_resize (reset it \
         afterwards) and list the layout problems you see, with screenshots of the worst.",
    ),
    (
        "Write a test",
        "test-tube",
        "Turn what this page should do into a Playwright test in the project, run it, and \
         tell me the result.",
    ),
];

/// A page of the user's own work: localhost, a private address or a file.
fn is_local_page(url: &url::Url) -> bool {
    if url.scheme() == "file" {
        return true;
    }
    match url.host() {
        Some(url::Host::Domain(host)) => host == "localhost" || host.ends_with(".localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// The splitter between the page and the panel: real space, since
/// Chromium's views would take the pointer over any part they cover.
const HANDLE_WIDTH: f32 = 5.;
const HEADER_HEIGHT: f32 = 36.;

/// The panel's size between its limits and half the window.
fn panel_width(width: f32, viewport: f32) -> f32 {
    let max = CopilotState::WIDTH_MAX.min(viewport * 0.5);
    width.clamp(CopilotState::WIDTH_MIN.min(max), max)
}

impl Shell {
    /// The Copilot's session while its panel is on screen.
    pub(super) fn browse_copilot_shown(&self) -> Option<i64> {
        let copilot = &self.workspace.browse.copilot;
        copilot
            .session
            .filter(|_| copilot.open && self.browser_mode())
    }

    /// Whether `session` is one of this window's Copilot chats, on screen
    /// or not: one running in the background keeps its tools.
    pub(super) fn is_browse_copilot(&self, session: i64) -> bool {
        self.workspace.browse.copilot.has(session)
    }

    /// ⌘E and the header's button.
    pub(super) fn toggle_browse_copilot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.browser_mode() {
            return;
        }
        let open = !self.workspace.browse.copilot.open;
        self.workspace.browse.copilot.open = open;
        if open {
            self.browse_copilot_ensure(cx);
            self.browse_live.copilot_focus = true;
        } else {
            self.browse_live.copilot_drag = None;
            self.focus_browse_page(window, cx);
        }
        self.update_chat_visibility(cx);
        self.persist(cx);
        cx.notify();
    }

    /// Opens the panel (a grab or Send to Chat for it), with the composer
    /// focused.
    pub(super) fn reveal_browse_copilot(&mut self, cx: &mut Context<Self>) {
        self.workspace.browse.copilot.open = true;
        self.browse_live.copilot_list = false;
        self.browse_live.copilot_layers = false;
        self.browse_live.copilot_focus = true;
        self.update_chat_visibility(cx);
        self.persist(cx);
        cx.notify();
    }

    /// The Copilot's chat, made a Copilot chat (its instructions, its site
    /// memory, its quick actions); a new one starts when it has none or
    /// its session is gone.
    fn browse_copilot_ensure(&mut self, cx: &mut Context<Self>) -> Option<Entity<Conversation>> {
        let copilot = self.workspace.browse.copilot.clone();
        if let Some(id) = copilot.session
            && self.session_summaries.contains_key(&id)
        {
            // A chat from before the panel kept a list, or tabs.
            if !copilot.chats.contains(&id) || !copilot.tabs.contains(&id) {
                self.workspace.browse.copilot.show(id);
            }
            let view = self.ensure_session(id, cx)?;
            if view.read(cx).browser_copilot.is_none() {
                let memory = self.copilot_site_memory();
                view.update(cx, |chat, _| chat.browser_copilot = Some(memory));
            }
            if !self.browse_live.copilot_heard.contains_key(&id) {
                let heard = cx.subscribe(&view, |this, _, event: &CopilotHeroEvent, cx| {
                    this.browse_copilot_hero_event(event, cx)
                });
                self.browse_live.copilot_heard.insert(id, heard);
            }
            // The page on screen, which a message sent now is about.
            let page = self.browse_copilot_page(cx);
            if view.read(cx).copilot_page != page {
                view.update(cx, |chat, _| chat.copilot_page = page);
            }
            let actions = self.copilot_actions(cx);
            if view.read(cx).copilot_actions != actions {
                view.update(cx, |chat, cx| {
                    chat.copilot_actions = actions;
                    cx.notify();
                });
            }
            return Some(view);
        }
        self.browse_copilot_start(cx);
        None
    }

    /// The folder of the Copilot's site memory (a Markdown file a site),
    /// shared by every project.
    fn copilot_site_memory(&self) -> String {
        let dir = (self.browser_data_dir())
            .unwrap_or_else(std::env::temp_dir)
            .join("browser-site-memory");
        let _ = std::fs::create_dir_all(&dir);
        dir.to_string_lossy().into_owned()
    }

    /// A new Copilot chat in the window's project, in the background.
    fn browse_copilot_start(&mut self, cx: &mut Context<Self>) {
        if self.browse_live.copilot_creating {
            return;
        }
        let cwd = self.workspace.project.clone();
        // The browser bridge needs a real folder (`bridge::environment`).
        if cwd.is_empty() || cwd == "~" || !std::path::Path::new(&cwd).is_absolute() {
            self.browse_live.copilot_error =
                Some("Open a project first: the Copilot's chat belongs to one.".into());
            cx.notify();
            return;
        }
        self.browse_live.copilot_creating = true;
        self.browse_live.copilot_error = None;
        let choice = self.new_chat_choice(&cwd);
        let defaults = super::session_loading::NewSessionDefaults::read(choice, &cwd, cx);
        let store = self.store.clone();
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            // Named from its first message, as every new chat.
            defaults.create(&store, &cwd, None)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.browse_live.copilot_creating = false;
                match result {
                    Ok((summary, settings)) => {
                        let id = summary.id;
                        this.add(summary, cx);
                        if let Some(view) = this.sessions.get(&id) {
                            view.update(cx, |chat, cx| chat.seed_new_settings(settings, cx));
                        }
                        this.workspace.browse.copilot.show(id);
                        this.browse_live.copilot_list = false;
                        this.browse_copilot_ensure(cx);
                        this.browse_live.copilot_focus = true;
                        this.update_chat_visibility(cx);
                        this.persist(cx);
                    }
                    Err(error) => {
                        this.browse_live.copilot_error =
                            Some(format!("The Copilot's chat could not start: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "New chat": the panel starts over with a new session; the old one
    /// stays one of the panel's, in its list.
    fn browse_copilot_new_chat(&mut self, cx: &mut Context<Self>) {
        self.workspace.browse.copilot.session = None;
        self.browse_live.copilot_list = false;
        self.browse_live.copilot_layers = false;
        self.browse_live.copilot_tray = CopilotTray::None;
        self.browse_copilot_start(cx);
        self.persist(cx);
        cx.notify();
    }

    /// The panel beside Browser mode's page, while open.
    pub(super) fn browse_copilot_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.workspace.browse.copilot.open {
            return None;
        }
        let viewport = f32::from(window.viewport_size().width);
        let width = panel_width(self.workspace.browse.copilot.width, viewport);
        let chat = (self.workspace.browse.copilot.session)
            .filter(|id| self.session_summaries.contains_key(id))
            .and_then(|_| self.browse_copilot_ensure(cx));
        if std::mem::take(&mut self.browse_live.copilot_focus)
            && let Some(view) = &chat
        {
            window.focus(&view.read(cx).input.focus_handle(cx), cx);
        }
        let listing = self.browse_live.copilot_list;
        let layering = self.browse_live.copilot_layers && !listing;
        // The open chats as tabs, and the quick actions once the chat on
        // screen has begun.
        let begun = (chat.as_ref()).is_some_and(|view| view.read(cx).summary.has_messages);
        let context = (!listing && !layering && !self.workspace.browse.copilot.tabs.is_empty())
            .then(|| self.browse_copilot_tabs(begun, cx));
        let body = match chat {
            _ if listing => self.browse_copilot_list(cx),
            _ if layering => self.browse_copilot_layers(cx),
            Some(view) => div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .flex_col()
                .child(view)
                .into_any_element(),
            None => self.browse_copilot_placeholder(cx),
        };
        let handle = div()
            .id("browse-copilot-handle")
            .debug_selector(|| "browse-copilot-handle".into())
            .role(Role::Splitter)
            .aria_label("Resize Copilot")
            .flex_shrink_0()
            .w(px(HANDLE_WIDTH))
            .h_full()
            .flex()
            .justify_center()
            .cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.browse_live.copilot_drag = Some((f32::from(event.position.x), width));
                    // A double press puts the panel back at its usual width.
                    if event.click_count == 2 {
                        this.browse_live.copilot_drag = None;
                        this.workspace.browse.copilot.width = CopilotState::WIDTH_DEFAULT;
                        this.persist(cx);
                        cx.notify();
                    }
                    cx.stop_propagation();
                }),
            );
        let panel = div()
            .id("browse-copilot")
            .debug_selector(|| "browse-copilot".into())
            .key_context("BrowserCopilot")
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(10.))
            .border_1()
            .border_color(content(0.09))
            .bg(background_base())
            .child(self.browse_copilot_header(listing, layering, cx))
            .children(context)
            .child(body);
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .h_full()
                .child(handle)
                .child(panel)
                .when(self.browse_live.copilot_drag.is_some(), |d| {
                    d.child(self.browse_copilot_drag_listener(cx))
                })
                .into_any_element(),
        )
    }

    /// The panel's header: its name, then Layers, the chats, a new chat and
    /// close.
    fn browse_copilot_header(
        &self,
        listing: bool,
        layering: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .h(px(HEADER_HEIGHT))
            .flex_shrink_0()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(6.))
            .border_b_1()
            .border_color(content(0.07))
            .child(icon("sparkles", 14.).text_color(content(0.7)))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(content(0.9))
                    .child("Copilot"),
            )
            .child(div().flex_1())
            .child(
                icon_button("browse-copilot-layers", "Layers", "wand")
                    .debug_selector(|| "browse-copilot-layers".into())
                    .when(layering, |d| d.bg(content(0.1)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.browse_live.copilot_layers = !this.browse_live.copilot_layers;
                        this.browse_live.copilot_list = false;
                        cx.notify();
                    })),
            )
            .child(
                icon_button("browse-copilot-chats", "Copilot chats", "clock")
                    .debug_selector(|| "browse-copilot-chats".into())
                    .when(listing, |d| d.bg(content(0.1)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.browse_live.copilot_list = !this.browse_live.copilot_list;
                        this.browse_live.copilot_layers = false;
                        cx.notify();
                    })),
            )
            .child(
                icon_button("browse-copilot-new", "New chat", "plus")
                    .debug_selector(|| "browse-copilot-new".into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| this.browse_copilot_new_chat(cx))),
            )
            .child(
                icon_button("browse-copilot-close", "Close Copilot", "x")
                    .debug_selector(|| "browse-copilot-close".into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.toggle_browse_copilot(window, cx)),
                    ),
            )
            .into_any_element()
    }

    /// The Copilot's quick actions: the built-in ones, the developer's on
    /// a local page, then the user's saved prompts. "this site" becomes the
    /// page on screen's host.
    fn copilot_actions(&self, cx: &App) -> Vec<CopilotAction> {
        let url = self.browse_copilot_page_url(cx);
        let parsed = url.as_deref().and_then(|url| url::Url::parse(url).ok());
        let host = (parsed.as_ref()).and_then(|url| url.host_str().map(str::to_owned));
        let local = parsed.as_ref().is_some_and(is_local_page);
        let fill = |prompt: &str| match &host {
            Some(host) => prompt.replace("this site", host),
            None => prompt.to_owned(),
        };
        let built_in = BUILT_IN_ACTIONS
            .into_iter()
            .chain(local.then_some(DEV_ACTIONS).into_iter().flatten());
        let mut actions: Vec<CopilotAction> = built_in
            .map(|(label, icon, prompt)| CopilotAction {
                label: label.into(),
                icon,
                prompt: fill(prompt),
                recipe: None,
            })
            .collect();
        actions.extend(
            (self.workspace.browse.copilot.recipes.iter().enumerate()).map(|(ix, recipe)| {
                CopilotAction {
                    label: recipe.name.clone().into(),
                    icon: "sparkles",
                    prompt: recipe.prompt.clone(),
                    recipe: Some(ix),
                }
            }),
        );
        actions
    }

    /// The chats open as tabs, under the header: a tab shows its chat;
    /// a dot marks one working or waiting on the user; ✕ closes the tab
    /// (the chat stays in the list). At the end, in a chat that has begun,
    /// the quick actions.
    fn browse_copilot_tabs(&self, begun: bool, cx: &mut Context<Self>) -> AnyElement {
        let copilot = &self.workspace.browse.copilot;
        let tray = self.browse_live.copilot_tray;
        let mut strip = div()
            .id("browse-copilot-tabs")
            .debug_selector(|| "browse-copilot-tabs".into())
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(2.))
            .overflow_x_scroll();
        for id in copilot.tabs.iter().copied() {
            let Some(summary) = self.session_summaries.get(&id) else {
                continue;
            };
            let live = self.sessions.get(&id).map(|view| view.read(cx));
            let title = chat_title(live.map_or(&summary.title, |chat| &chat.summary.title));
            let dot = if live.is_some_and(|chat| chat.needs_approval()) {
                Some(crate::theme::accent_color())
            } else if live.is_some_and(|chat| chat.busy) {
                Some(content(0.7))
            } else {
                None
            };
            let on = copilot.session == Some(id);
            let group = SharedString::from(format!("browse-copilot-tab-{id}"));
            strip = strip.child(
                div()
                    .id(("browse-copilot-tab", id as u64))
                    .group(group.clone())
                    .role(Role::Tab)
                    .aria_label(SharedString::from(title.clone()))
                    .cursor_pointer()
                    .flex_shrink_0()
                    .max_w(px(150.))
                    .h(px(26.))
                    .pl(px(8.))
                    .pr(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .rounded(px(7.))
                    .text_xs()
                    .text_color(content(if on { 1. } else { 0.6 }))
                    .when(on, |d| d.bg(content(0.1)))
                    .when(!on, |d| {
                        d.hover(|s| s.bg(content(0.05)).text_color(content(0.9)))
                    })
                    .when_some(dot, |d, color| {
                        d.child(div().size(px(5.)).flex_shrink_0().rounded_full().bg(color))
                    })
                    .child(div().min_w_0().truncate().child(title))
                    .child(
                        div()
                            .id(("browse-copilot-tab-close", id as u64))
                            .role(Role::Button)
                            .aria_label("Close tab")
                            .flex_shrink_0()
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .when(!on, |d| d.invisible().group_hover(group, |s| s.visible()))
                            .hover(|s| s.bg(content(0.1)))
                            .child(icon("x", 9.).text_color(content(0.55)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.browse_copilot_close_tab(id, cx);
                            })),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.browse_copilot_switch(id, cx)),
                    ),
            );
        }
        let bar = div()
            .flex_shrink_0()
            .h(px(36.))
            .px(px(6.))
            .flex()
            .items_center()
            .gap(px(4.))
            .border_b_1()
            .border_color(content(0.05))
            .child(strip)
            .when(begun, |d| {
                d.child(
                    icon_button("browse-copilot-actions-toggle", "Quick actions", "sparkles")
                        .debug_selector(|| "browse-copilot-actions-toggle".into())
                        .when(tray == CopilotTray::Actions, |d| d.bg(content(0.1)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let live = &mut this.browse_live;
                            live.copilot_tray = match live.copilot_tray {
                                CopilotTray::Actions => CopilotTray::None,
                                CopilotTray::None => CopilotTray::Actions,
                            };
                            cx.notify();
                        })),
                )
            });
        let tray_body =
            (begun && tray == CopilotTray::Actions).then(|| self.browse_copilot_action_tray(cx));
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(bar)
            .children(tray_body)
            .into_any_element()
    }

    /// A tab's ✕: the tab closes, the chat stays in the list; the panel
    /// shows the tab beside it.
    fn browse_copilot_close_tab(&mut self, id: i64, cx: &mut Context<Self>) {
        self.workspace.browse.copilot.close_tab(id);
        self.browse_live.copilot_tray = CopilotTray::None;
        self.browse_copilot_ensure_shown(cx);
        self.update_chat_visibility(cx);
        self.persist(cx);
        cx.notify();
    }

    /// After a tab closed: the chat now on screen made a Copilot chat.
    fn browse_copilot_ensure_shown(&mut self, cx: &mut Context<Self>) {
        if self.workspace.browse.copilot.session.is_some() {
            self.browse_copilot_ensure(cx);
        }
    }

    /// The quick actions in a chat that has begun.
    fn browse_copilot_action_tray(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut row = div()
            .id("browse-copilot-action-tray")
            .debug_selector(|| "browse-copilot-action-tray".into())
            .flex_shrink_0()
            .p(px(8.))
            .flex()
            .flex_wrap()
            .gap(px(5.))
            .border_b_1()
            .border_color(content(0.05));
        for (ix, action) in self.copilot_actions(cx).into_iter().enumerate() {
            let prompt = action.prompt.clone();
            row = row.child(
                div()
                    .id(("browse-copilot-tray-action", ix as u64))
                    .role(Role::Button)
                    .cursor_pointer()
                    .h(px(26.))
                    .px(px(9.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .rounded(px(13.))
                    .border_1()
                    .border_color(content(0.1))
                    .text_xs()
                    .text_color(content(0.8))
                    .hover(|s| s.bg(content(0.07)).text_color(content(1.)))
                    .child(icon(action.icon, 12.).text_color(content(0.55)))
                    .child(action.label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.browse_live.copilot_tray = CopilotTray::None;
                        this.browse_copilot_prefill(&prompt, window, cx);
                        cx.notify();
                    })),
            );
        }
        row.into_any_element()
    }

    /// "Save prompt" and ✕ in the Copilot's empty chat.
    fn browse_copilot_hero_event(&mut self, event: &CopilotHeroEvent, cx: &mut Context<Self>) {
        let recipes = &mut self.workspace.browse.copilot.recipes;
        match event {
            CopilotHeroEvent::Save(text) => {
                let Some(recipe) = crate::modes::CopilotRecipe::of(text) else {
                    return;
                };
                recipes.retain(|r| r.prompt != recipe.prompt);
                recipes.push(recipe);
            }
            CopilotHeroEvent::Forget(ix) => {
                if *ix < recipes.len() {
                    recipes.remove(*ix);
                }
            }
        }
        self.persist(cx);
        cx.notify();
    }

    /// `prompt` in the Copilot's composer, in place of its text, with the
    /// keyboard; "this site" names the page on screen's host.
    fn browse_copilot_prefill(
        &mut self,
        prompt: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = (self.workspace.browse.copilot.session)
            .and_then(|id| self.sessions.get(&id))
            .cloned()
        else {
            return;
        };
        let host = (self.browse_copilot_page_url(cx))
            .and_then(|url| url::Url::parse(&url).ok())
            .and_then(|url| url.host_str().map(str::to_owned));
        let text = match host {
            Some(host) => prompt.replace("this site", &host),
            None => prompt.to_owned(),
        };
        let input = view.read(cx).input.clone();
        input.update(cx, |input, cx| input.set_text(text, cx));
        window.focus(&input.focus_handle(cx), cx);
    }

    /// The address field's Layers badge: the panel opens on the Layers.
    pub(super) fn browse_open_layers(&mut self, cx: &mut Context<Self>) {
        self.workspace.browse.copilot.open = true;
        self.browse_live.copilot_layers = true;
        self.browse_live.copilot_list = false;
        // This window's Layers are the ones every page runs from now on.
        crate::browser::layers::refresh_all(cx);
        self.browse_copilot_ensure(cx);
        self.update_chat_visibility(cx);
        self.persist(cx);
        cx.notify();
    }

    /// The Browser mode page on screen, as a Copilot message names it.
    fn browse_copilot_page(&self, cx: &App) -> Option<CopilotPage> {
        let pane = self.workspace.browse.active?;
        let (page, _) = self.browser_pages.get(&pane)?;
        let page = page.read(cx);
        (!page.url.is_empty()).then(|| CopilotPage {
            id: pane,
            title: page.title.clone(),
            url: page.url.clone(),
        })
    }

    /// The page on screen's address, if it has one.
    fn browse_copilot_page_url(&self, cx: &App) -> Option<String> {
        (self.workspace.browse.active)
            .and_then(|pane| self.browser_pages.get(&pane))
            .map(|(page, _)| page.read(cx).url.clone())
            .filter(|url| !url.is_empty())
    }

    /// The Layers view: a group a site, each opening and closing like a
    /// dropdown (the page on screen's site open at first), with its Layers
    /// (a switch, Edit with the Copilot, Fix when it failed, Revert,
    /// Remove) and "Create new Layer" for the site on screen.
    fn browse_copilot_layers(&self, cx: &mut Context<Self>) -> AnyElement {
        let site = (self.browse_copilot_page_url(cx))
            .as_deref()
            .and_then(socode_browser::boosts::domain);
        let boosts = &self.workspace.browse.model.active_user_profile().boosts;
        let rows: Vec<LayerRow> = boosts
            .iter()
            .map(|boost| LayerRow {
                id: boost.id.get(),
                name: boost.name.clone(),
                domain: boost.domain().to_owned(),
                enabled: boost.enabled,
                version: boost.version(),
                has_js: !boost.javascript.trim().is_empty(),
                error: (self.layer_error(boost.id.get(), cx)).map(|error| error.summary()),
                can_revert: self.layer_can_revert(boost.id.get()),
            })
            .collect();
        let groups = layer_groups(rows, site.as_deref());
        let mut list = div()
            .id("browse-copilot-layer-list")
            .debug_selector(|| "browse-copilot-layer-list".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(8.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .px(px(4.))
                    .pb(px(2.))
                    .text_xs()
                    .line_height(px(17.))
                    .text_color(content(0.5))
                    .child(
                        "Layers change how a site looks and add features to it, on every \
                         visit. The Copilot previews one on the page before you keep it.",
                    ),
            );
        if groups.is_empty() {
            list = list.child(
                div()
                    .px(px(4.))
                    .py(px(6.))
                    .text_sm()
                    .text_color(content(0.5))
                    .child("Open a web site to make a Layer for it."),
            );
        }
        for (domain, rows) in groups {
            let here = site.as_deref() == Some(domain.as_str());
            let open = here != self.browse_live.copilot_layer_sites.contains(&domain);
            let on = rows.iter().filter(|row| row.enabled).count();
            let count = match (rows.len(), on) {
                (0, _) => "No Layers yet".to_owned(),
                (all, on) if on == all => format!("{all} on"),
                (all, on) => format!("{on} of {all} on"),
            };
            let toggled = domain.clone();
            let accent = crate::theme::accent_color();
            let mut group = div()
                .flex()
                .flex_col()
                .rounded(px(9.))
                .border_1()
                .border_color(content(if here { 0.12 } else { 0.07 }))
                .bg(content(if here { 0.035 } else { 0.015 }))
                .overflow_hidden()
                .child(
                    div()
                        .id(SharedString::from(format!("browse-layer-site-{domain}")))
                        .role(Role::Button)
                        .aria_label(SharedString::from(format!("Layers of {domain}")))
                        .cursor_pointer()
                        .h(px(36.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .hover(|s| s.bg(content(0.04)))
                        .child(
                            icon(
                                if open {
                                    "chevron-down-2"
                                } else {
                                    "chevron-right"
                                },
                                11.,
                            )
                            .text_color(content(0.5)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(content(0.9))
                                .child(domain.clone()),
                        )
                        .when(here, |d| {
                            d.child(
                                div()
                                    .px(px(6.))
                                    .h(px(17.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(5.))
                                    .bg(accent.opacity(0.16))
                                    .text_color(accent)
                                    .text_size(px(10.5))
                                    .child("This site"),
                            )
                        })
                        .child(div().text_xs().text_color(content(0.45)).child(count))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let sites = &mut this.browse_live.copilot_layer_sites;
                            if !sites.remove(&toggled) {
                                sites.insert(toggled.clone());
                            }
                            cx.notify();
                        })),
                );
            if open {
                group = group.child(div().h(px(1.)).bg(content(0.06)));
                for row in rows {
                    group = group.child(self.browse_layer_row(row, cx));
                }
                if here {
                    group = group.child(
                        div()
                            .id("browse-copilot-new-layer")
                            .debug_selector(|| "browse-copilot-new-layer".into())
                            .role(Role::Button)
                            .cursor_pointer()
                            .m(px(8.))
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(6.))
                            .rounded(px(7.))
                            .bg(content(0.07))
                            .hover(|s| s.bg(content(0.13)))
                            .text_sm()
                            .child(icon("wand", 13.).text_color(content(0.7)))
                            .child("Create new Layer")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.browse_live.copilot_layers = false;
                                this.browse_copilot_prefill(
                                    "Create a Layer for this site that ",
                                    window,
                                    cx,
                                );
                                cx.notify();
                            })),
                    );
                }
            }
            list = list.child(group);
        }
        list.into_any_element()
    }

    /// A Layer's row: a switch, its name and kind (and its last error),
    /// then Edit, Fix (when it failed), Revert (when it keeps an earlier
    /// version) and Remove.
    fn browse_layer_row(&self, row: LayerRow, cx: &mut Context<Self>) -> AnyElement {
        let id = row.id;
        let name = row.name.clone();
        let fix_name = row.name.clone();
        let error = row.error.clone();
        let detail = if row.has_js {
            format!("CSS + JavaScript · v{}", row.version)
        } else {
            format!("CSS · v{}", row.version)
        };
        let small = |id: SharedString, label: &'static str| {
            div()
                .id(id)
                .role(Role::Button)
                .cursor_pointer()
                .px(px(6.))
                .h(px(20.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .text_xs()
                .text_color(content(0.55))
                .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                .child(label)
        };
        div()
            .id(("browse-layer", id))
            .px(px(10.))
            .py(px(7.))
            .flex()
            .items_center()
            .gap(px(8.))
            .hover(|s| s.bg(content(0.03)))
            .child(
                div()
                    .id(("browse-layer-switch", id))
                    .role(Role::Switch)
                    .aria_label(if row.enabled { "Turn off" } else { "Turn on" })
                    .cursor_pointer()
                    .flex_shrink_0()
                    .w(px(26.))
                    .h(px(15.))
                    .p(px(2.))
                    .rounded_full()
                    .flex()
                    .when(row.enabled, |d| {
                        d.justify_end().bg(crate::theme::accent_color())
                    })
                    .when(!row.enabled, |d| d.bg(content(0.15)))
                    .child(div().size(px(11.)).rounded_full().bg(gpui::white()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let boosts =
                            &mut this.workspace.browse.model.active_user_profile_mut().boosts;
                        let id = socode_browser::boosts::BoostId::new(id);
                        let on = boosts.get(id).is_some_and(|b| b.enabled);
                        boosts.set_enabled(id, !on);
                        this.layers_changed(cx);
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_sm()
                            .truncate()
                            .text_color(content(if row.enabled { 0.9 } else { 0.5 }))
                            .child(row.name),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(content(0.42))
                            .truncate()
                            .child(detail),
                    )
                    .children(error.clone().map(|error| {
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(error_red())
                            .child(format!("⚠ {error}"))
                    })),
            )
            .child(
                small(format!("browse-layer-edit-{id}").into(), "Edit").on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.browse_live.copilot_layers = false;
                        let prompt = format!("Change my Layer \"{name}\" (id {id}) so that ");
                        this.browse_copilot_prefill(&prompt, window, cx);
                        cx.notify();
                    },
                )),
            )
            .when_some(error, |d, error| {
                d.child(
                    small(format!("browse-layer-fix-{id}").into(), "Fix").on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.browse_live.copilot_layers = false;
                            let prompt = format!(
                                "My Layer \"{fix_name}\" (id {id}) fails with: {error}. Fix it \
                                 and preview the fix."
                            );
                            this.browse_copilot_prefill(&prompt, window, cx);
                            cx.notify();
                        },
                    )),
                )
            })
            .when(row.can_revert, |d| {
                d.child(
                    small(format!("browse-layer-revert-{id}").into(), "Revert").on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.layer_revert(id, cx);
                        }),
                    ),
                )
            })
            .child(
                small(format!("browse-layer-remove-{id}").into(), "Remove").on_click(cx.listener(
                    move |this, _, _, cx| {
                        let boosts =
                            &mut this.workspace.browse.model.active_user_profile_mut().boosts;
                        boosts.remove(socode_browser::boosts::BoostId::new(id));
                        this.layers_changed(cx);
                    },
                )),
            )
            .into_any_element()
    }

    /// The panel's chats, as rows of the list: the one on screen, those
    /// still working (or waiting on the user), then the rest, newest first.
    fn browse_copilot_rows(&self, cx: &App) -> Vec<CopilotRow> {
        let copilot = &self.workspace.browse.copilot;
        let mut rows: Vec<CopilotRow> = (copilot.chats.iter())
            .filter_map(|id| {
                let summary = self.session_summaries.get(id)?;
                if summary.archived {
                    return None;
                }
                let live = self.sessions.get(id).map(|view| view.read(cx));
                let state = if live.is_some_and(|chat| chat.needs_approval()) {
                    ChatState::Waiting
                } else if live.is_some_and(|chat| chat.busy) {
                    ChatState::Working
                } else {
                    ChatState::Idle
                };
                Some(CopilotRow {
                    id: *id,
                    title: chat_title(live.map_or(&summary.title, |chat| &chat.summary.title)),
                    updated_at: live.map_or(summary.updated_at, |chat| chat.summary.updated_at),
                    state,
                    current: copilot.session == Some(*id),
                })
            })
            .collect();
        rows.sort_by_key(|row| (row.section(), std::cmp::Reverse(row.updated_at)));
        rows
    }

    /// The page watches of the window's project (`browse_watch.rs`).
    fn browse_copilot_watches(&self) -> Vec<monocode_core::browser::WatchInfo> {
        let Some(session) = self.workspace.browse.copilot.session else {
            return Vec::new();
        };
        let scope = monocode_core::browser::Scope {
            session,
            project: self.workspace.project.clone(),
        };
        self.project_watches(&scope).unwrap_or_default()
    }

    /// The list of the panel's chats, in place of the chat, then the
    /// project's page watches (Stop removes one).
    fn browse_copilot_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.browse_copilot_rows(cx);
        let watches = self.browse_copilot_watches();
        let now = monocode_core::time::now_ms();
        let heading = |text: SharedString| {
            div()
                .px(px(8.))
                .pt(px(8.))
                .pb(px(3.))
                .text_xs()
                .text_color(content(0.45))
                .child(text)
        };
        let mut list = div()
            .id("browse-copilot-list")
            .debug_selector(|| "browse-copilot-list".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(6.))
            .flex()
            .flex_col()
            .gap(px(1.));
        if rows.is_empty() {
            list = list.child(
                div()
                    .p(px(14.))
                    .text_sm()
                    .text_color(content(0.55))
                    .child("No Copilot chats yet."),
            );
        }
        let mut current_heading = None;
        for row in rows {
            let section = row.section_label(now);
            if current_heading != Some(section) {
                current_heading = Some(section);
                list = list.child(heading(section.into()));
            }
            let id = row.id;
            let dot = match row.state {
                ChatState::Waiting => Some(crate::theme::accent_color()),
                ChatState::Working => Some(content(0.7)),
                ChatState::Idle => None,
            };
            let status = match row.state {
                ChatState::Waiting => "Waiting for you",
                ChatState::Working => "Working…",
                ChatState::Idle => age_text(row.updated_at, now),
            };
            list = list.child(
                div()
                    .id(("browse-copilot-chat", id as u64))
                    .role(Role::Button)
                    .cursor_pointer()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(row.current, |d| d.bg(content(0.08)))
                    .hover(|s| s.bg(content(0.06)))
                    .child(
                        div()
                            .size(px(6.))
                            .flex_shrink_0()
                            .rounded_full()
                            .when_some(dot, |d, color| d.bg(color)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(content(0.9))
                                    .truncate()
                                    .child(row.title),
                            )
                            .child(div().text_xs().text_color(content(0.5)).child(status)),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.browse_copilot_switch(id, cx)),
                    ),
            );
        }
        if !watches.is_empty() {
            list = list.child(heading("Watching".into()));
            for watch in watches {
                let id = watch.id.clone();
                let site = monocode_core::browser::tools::watch::site_name(&watch.url);
                let status = match (&watch.last_error, &watch.last_status) {
                    (Some(error), _) => format!("{} · failed: {error}", watch.schedule),
                    (None, Some(status)) => format!("{} · last check {status}", watch.schedule),
                    (None, None) => watch.schedule.clone(),
                };
                list = list.child(
                    div()
                        .id(SharedString::from(format!("browse-copilot-watch-{id}")))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .hover(|s| s.bg(content(0.04)))
                        .child(icon("globe", 13.).text_color(content(0.5)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_sm()
                                        .truncate()
                                        .text_color(content(0.9))
                                        .child(format!("{site} · {}", watch.what)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .truncate()
                                        .text_color(content(0.5))
                                        .child(status),
                                ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("browse-copilot-unwatch-{id}")))
                                .role(Role::Button)
                                .cursor_pointer()
                                .px(px(6.))
                                .h(px(20.))
                                .flex()
                                .items_center()
                                .rounded(px(5.))
                                .text_xs()
                                .text_color(content(0.55))
                                .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                                .child("Stop")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(session) = this.workspace.browse.copilot.session
                                    else {
                                        return;
                                    };
                                    let scope = monocode_core::browser::Scope {
                                        session,
                                        project: this.workspace.project.clone(),
                                    };
                                    let _ = this.remove_watch(&scope, &id, cx);
                                    cx.notify();
                                })),
                        ),
                );
            }
        }
        list.into_any_element()
    }

    /// A chat of the list becomes the panel's.
    fn browse_copilot_switch(&mut self, id: i64, cx: &mut Context<Self>) {
        self.workspace.browse.copilot.show(id);
        self.browse_live.copilot_list = false;
        self.browse_live.copilot_focus = true;
        self.browse_copilot_ensure(cx);
        self.update_chat_visibility(cx);
        self.persist(cx);
        cx.notify();
    }

    /// Before the chat exists: starting, why it could not, or a way to
    /// start it.
    fn browse_copilot_placeholder(&self, cx: &mut Context<Self>) -> AnyElement {
        let live = &self.browse_live;
        let (text, retry) = if live.copilot_creating {
            ("Starting the Copilot…".to_owned(), false)
        } else if let Some(error) = &live.copilot_error {
            (error.clone(), true)
        } else if self.workspace.browse.copilot.session.is_some() {
            ("Loading the chat…".to_owned(), false)
        } else {
            (
                "Ask the Copilot about your tabs, or give it a task.".to_owned(),
                true,
            )
        };
        div()
            .flex_1()
            .min_h_0()
            .px(px(20.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .child(
                div()
                    .text_sm()
                    .text_center()
                    .text_color(content(0.6))
                    .child(text),
            )
            .when(retry, |d| {
                d.child(
                    div()
                        .id("browse-copilot-start")
                        .debug_selector(|| "browse-copilot-start".into())
                        .role(Role::Button)
                        .cursor_pointer()
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .text_sm()
                        .bg(content(0.08))
                        .hover(|s| s.bg(content(0.14)))
                        .child("Start a chat")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.workspace.browse.copilot.session = None;
                            this.browse_copilot_start(cx);
                        })),
                )
            })
            .into_any_element()
    }

    /// While the splitter drags: window-wide, since the pointer passes
    /// over Chromium's views.
    fn browse_copilot_drag_listener(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moved = shell.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let viewport = f32::from(window.viewport_size().width);
                    let _ = moved.update(cx, |this, cx| {
                        let Some((start, from)) = this.browse_live.copilot_drag else {
                            return;
                        };
                        // The panel is on the right: dragging left widens it.
                        let width =
                            panel_width(from + start - f32::from(event.position.x), viewport);
                        if width != this.workspace.browse.copilot.width {
                            this.workspace.browse.copilot.width = width;
                            cx.notify();
                        }
                    });
                });
                let released = shell.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let _ = released.update(cx, |this, cx| {
                        if this.browse_live.copilot_drag.take().is_some() {
                            this.persist(cx);
                            cx.notify();
                        }
                    });
                });
            },
        )
        .absolute()
        .size_0()
    }
}

/// The red of a Layer's error line.
fn error_red() -> gpui::Hsla {
    gpui::hsla(0., 0.72, 0.62, 1.)
}

/// What opens under the Copilot's tab strip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CopilotTray {
    #[default]
    None,
    Actions,
}

/// The Layers by site: the site on screen first (even with none yet),
/// then the others by name, each with its Layers in their order.
fn layer_groups(rows: Vec<LayerRow>, site: Option<&str>) -> Vec<(String, Vec<LayerRow>)> {
    let mut groups: Vec<(String, Vec<LayerRow>)> = Vec::new();
    for row in rows {
        match groups.iter_mut().find(|(domain, _)| *domain == row.domain) {
            Some((_, rows)) => rows.push(row),
            None => groups.push((row.domain.clone(), vec![row])),
        }
    }
    groups.sort_by(|(a, _), (b, _)| {
        (Some(a.as_str()) != site, a).cmp(&(Some(b.as_str()) != site, b))
    });
    if let Some(site) = site
        && !groups.iter().any(|(domain, _)| domain == site)
    {
        groups.insert(0, (site.to_owned(), Vec::new()));
    }
    groups
}

/// A Layer in the Layers view.
struct LayerRow {
    id: u64,
    name: String,
    domain: String,
    enabled: bool,
    version: u64,
    has_js: bool,
    /// The last error its JavaScript threw since it was saved, one line.
    error: Option<String>,
    /// It keeps an earlier version to go back to.
    can_revert: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChatState {
    /// It waits on the user: an approval or a question.
    Waiting,
    Working,
    Idle,
}

/// A chat of the panel's list.
struct CopilotRow {
    id: i64,
    title: String,
    updated_at: u64,
    state: ChatState,
    current: bool,
}

impl CopilotRow {
    /// The list's order: on screen, still going, then the rest.
    fn section(&self) -> u8 {
        if self.current {
            0
        } else if self.state != ChatState::Idle {
            1
        } else {
            2
        }
    }

    fn section_label(&self, now: u64) -> &'static str {
        match self.section() {
            0 => "Current",
            1 => "Running",
            _ => day_label(self.updated_at, now),
        }
    }
}

/// A chat's name in the list: a new one, not named yet by its first
/// message, is "New chat".
fn chat_title(title: &str) -> String {
    if title.starts_with("New ") && title.ends_with(" session") {
        "New chat".to_owned()
    } else {
        title.to_owned()
    }
}

/// The day a chat was last used, as the session list groups them.
fn day_label(updated_at: u64, now: u64) -> &'static str {
    let day = |ms: u64| {
        chrono::DateTime::from_timestamp_millis(ms.min(i64::MAX as u64) as i64)
            .map(|t| t.with_timezone(&chrono::Local).date_naive())
    };
    if updated_at == 0 {
        return "Earlier";
    }
    match day(now)
        .zip(day(updated_at))
        .map(|(a, b)| (a - b).num_days())
    {
        Some(days) if days <= 0 => "Today",
        Some(1) => "Yesterday",
        Some(2..=6) => "Last 7 days",
        _ => "Earlier",
    }
}

/// How long ago a chat was used, for its row.
fn age_text(updated_at: u64, now: u64) -> &'static str {
    if updated_at == 0 {
        return "";
    }
    match now.saturating_sub(updated_at) / 60_000 {
        0 => "Just now",
        1..=59 => "Within the hour",
        60..=1439 => "Today",
        1440..=2879 => "Yesterday",
        _ => "Earlier",
    }
}

/// The `file:` URL of `path` when the browser shows it as a page (HTML, a
/// PDF, an SVG or another image) and it exists.
pub(super) fn browsable_file_url(path: &str) -> Option<String> {
    const PAGES: [&str; 11] = [
        "html", "htm", "xhtml", "svg", "pdf", "png", "jpg", "jpeg", "gif", "webp", "avif",
    ];
    let path = std::path::Path::new(path);
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if !PAGES.contains(&extension.as_str()) || !path.is_file() {
        return None;
    }
    let path = std::fs::canonicalize(path).ok()?;
    url::Url::from_file_path(path).ok().map(String::from)
}

/// A count of tabs, for the agent: "1 tab", "3 tabs".
fn tabs_text(n: usize) -> String {
    if n == 1 {
        "1 tab".to_owned()
    } else {
        format!("{n} tabs")
    }
}

/// The folder path "A/B" in the model's own spelling ("A / B").
fn folder_key(segments: &[&str]) -> String {
    segments.join(" / ")
}

impl Shell {
    /// Where the page of `pane` sits in Browser mode's sidebar, for agents
    /// (`PageInfo::place`): "Today", "Favorites", "Pinned" or
    /// "Pinned › Work / Docs", with " · split" in a Split View.
    pub(super) fn browse_place_label(&self, pane: i64) -> Option<String> {
        let browse = &self.workspace.browse;
        let tab = browse.tab_of(pane)?;
        let mut label = match browse.section(pane)? {
            crate::modes::BrowseSection::Favorites => "Favorites".to_owned(),
            crate::modes::BrowseSection::Today => "Today".to_owned(),
            crate::modes::BrowseSection::Pinned => match browse.parent_folder(pane) {
                Some(folder) => format!(
                    "Pinned › {}",
                    browse
                        .model
                        .folder_path(socode_browser::folders::FolderId::from_raw(folder))
                ),
                None => "Pinned".to_owned(),
            },
        };
        if browse.model.split_for(tab).is_some() {
            label.push_str(" · split");
        }
        Some(label)
    }

    /// The pinned folder at `path` ("A/B"), made where missing.
    fn copilot_folder(&mut self, path: &str, cx: &mut Context<Self>) -> Result<u64, String> {
        let segments: Vec<&str> = (path.split('/'))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let mut parent: Option<u64> = None;
        for depth in 0..segments.len() {
            let key = folder_key(&segments[..=depth]);
            let found = (self.workspace.browse.folder_paths().into_iter())
                .find(|(_, path, _)| path.eq_ignore_ascii_case(&key))
                .map(|(id, _, _)| id);
            let id = match found {
                Some(id) => id,
                None => {
                    let name = segments[depth].to_owned();
                    let under = parent.map(socode_browser::folders::FolderId::from_raw);
                    self.browse_edit(cx, |model, _| {
                        let space = model.space().id;
                        model.create_folder(space, under, &name).map(|f| f.get())
                    })
                    .ok_or_else(|| format!("the folder \"{key}\" could not be made"))?
                }
            };
            parent = Some(id);
        }
        parent.ok_or_else(|| "the folder path is empty".to_owned())
    }

    /// `browser_tabs_organize` for the Copilot (K74): the change to the
    /// sidebar, as the user's own would make it, without moving the
    /// keyboard. Answers with what changed.
    pub(super) fn copilot_organize(
        &mut self,
        action: &monocode_core::browser::TabsAction,
        pages: &[i64],
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        use crate::modes::BrowseSection;
        use monocode_core::browser::TabsAction as A;
        let mut tabs = Vec::new();
        for pane in pages {
            match self.workspace.browse.tab_of(*pane) {
                Some(tab) => tabs.push((*pane, tab)),
                None => {
                    return Err(format!(
                        "page {pane} is not one of Browser mode's own tabs (a project's page \
                         stays in its project)"
                    ));
                }
            }
        }
        let undo = " Undo reverts it.";
        let done = match action {
            A::Undo | A::Redo => {
                let redo = matches!(action, A::Redo);
                let done = self.browse_edit(cx, |model, now| {
                    if redo {
                        model.redo_sidebar(now)
                    } else {
                        model.undo_sidebar(now)
                    }
                });
                return Ok(match (done, redo) {
                    (true, false) => "Undid the sidebar's last change.".to_owned(),
                    (true, true) => "Redid the sidebar's last undone change.".to_owned(),
                    (false, false) => "There was nothing to undo.".to_owned(),
                    (false, true) => "There was nothing to redo.".to_owned(),
                });
            }
            A::Close => {
                let (mut archived, mut unloaded) = (0, 0);
                for (pane, tab) in &tabs {
                    match self.browse_edit(cx, |model, now| model.close_tab(*tab, now)) {
                        Some(socode_browser::Closed::Unloaded) => {
                            unloaded += 1;
                            self.browse_unload_page(*pane);
                        }
                        Some(_) => archived += 1,
                        None => {}
                    }
                }
                if (self.workspace.browse.active).is_some_and(|a| pages.contains(&a)) {
                    let browse = &self.workspace.browse;
                    self.workspace.browse.active = (browse.model.active_tab())
                        .and_then(|t| browse.pane_of(t.id))
                        .filter(|p| !pages.contains(p));
                    self.browse_ensure_active();
                }
                let mut parts = Vec::new();
                if archived > 0 {
                    parts.push(format!("archived {} of Today", tabs_text(archived)));
                }
                if unloaded > 0 {
                    parts.push(format!(
                        "put {} back at their pinned address, unloaded",
                        tabs_text(unloaded)
                    ));
                }
                if parts.is_empty() {
                    return Err("none of the tabs could be closed".to_owned());
                }
                format!("Closed: {}.", parts.join("; "))
            }
            A::Archive => {
                let ids: Vec<_> = tabs.iter().map(|(_, tab)| *tab).collect();
                let n = self.browse_edit(cx, |model, now| model.archive_sidebar_items(&ids, now));
                if n == 0 {
                    return Err("none of the tabs could be archived".to_owned());
                }
                format!("Archived {}.", tabs_text(n))
            }
            A::Pin | A::Unpin | A::MoveToToday | A::Favorite => {
                let to = match action {
                    A::Pin => BrowseSection::Pinned,
                    A::Favorite => BrowseSection::Favorites,
                    _ => BrowseSection::Today,
                };
                let mut moved = 0;
                for (pane, _) in &tabs {
                    let from = self.workspace.browse.section(*pane);
                    if from == Some(to) && !matches!(action, A::MoveToToday) {
                        continue;
                    }
                    if matches!(action, A::Unpin) && from != Some(BrowseSection::Pinned) {
                        continue;
                    }
                    self.browse_place(*pane, to, None, cx);
                    moved += usize::from(self.workspace.browse.section(*pane) == Some(to));
                }
                let place = match to {
                    BrowseSection::Pinned => "Pinned",
                    BrowseSection::Favorites => "Favorites",
                    BrowseSection::Today => "Today",
                };
                format!("Moved {} to {place}.", tabs_text(moved))
            }
            A::Unfavorite => {
                let mut moved = 0;
                for (pane, tab) in &tabs {
                    if self.workspace.browse.model.is_favorite(*tab) {
                        self.browse_toggle_favorite(*pane, cx);
                        moved += 1;
                    }
                }
                format!("Took {} out of Favorites.", tabs_text(moved))
            }
            A::Rename(name) => {
                let mut renamed = 0;
                for (_, tab) in &tabs {
                    if self.browse_edit(cx, |model, _| model.rename_tab(*tab, name)) {
                        renamed += 1;
                    }
                }
                format!("Renamed {} to \"{name}\".", tabs_text(renamed))
            }
            A::ResetName => {
                for (_, tab) in &tabs {
                    self.browse_edit(cx, |model, _| model.reset_tab_name(*tab));
                }
                format!("{} show their page's title again.", tabs_text(tabs.len()))
            }
            A::MoveToFolder(path) => {
                let folder = self.copilot_folder(path, cx)?;
                for (pane, _) in &tabs {
                    self.browse_pin_at(*pane, super::browse_organize::PinSpot::Into(folder), cx);
                }
                let shown = (self.workspace.browse.model)
                    .folder_path(socode_browser::folders::FolderId::from_raw(folder));
                format!(
                    "Moved {} into the pinned folder \"{shown}\".",
                    tabs_text(tabs.len())
                )
            }
            A::Split => {
                let Some(((_, anchor), rest)) = tabs.split_first() else {
                    return Err("a Split View needs 2 to 4 pages".to_owned());
                };
                for (_, other) in rest {
                    self.browse_edit(cx, |model, now| {
                        model.add_split(
                            *anchor,
                            *other,
                            socode_browser::splits::Placement::Right,
                            now,
                        )
                    })
                    .map_err(|error| format!("the Split View could not be made: {error:?}"))?;
                }
                format!(
                    "Put {} side by side in one Split View.",
                    tabs_text(tabs.len())
                )
            }
            A::Unsplit => {
                for (pane, _) in &tabs {
                    self.browse_separate_all(*pane, cx);
                }
                "Their Split Views are tabs of their own again.".to_owned()
            }
        };
        self.persist(cx);
        cx.notify();
        Ok(format!("{done}{undo}"))
    }

    /// A page the Copilot opens (`browser_tab_open`): a background tab at
    /// the top of Today, marked as the agent's.
    pub(super) fn open_copilot_page(
        &mut self,
        session: i64,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<i64> {
        let pane = self.browse_new_tab(Some(url), None, false, window, cx);
        let state = self.workspace.browser_panes.get_mut(&pane)?;
        state.opened_by = Some(session);
        self.browser_page(pane, cx);
        self.persist(cx);
        cx.notify();
        Some(pane)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_folder_paths_read_as_the_sidebar_writes_them() {
        assert_eq!(tabs_text(1), "1 tab");
        assert_eq!(tabs_text(3), "3 tabs");
        assert_eq!(folder_key(&["Work", "Docs"]), "Work / Docs");
    }

    fn row(id: i64, updated_at: u64, state: ChatState, current: bool) -> CopilotRow {
        CopilotRow {
            id,
            title: format!("chat {id}"),
            updated_at,
            state,
            current,
        }
    }

    #[test]
    fn the_list_shows_the_current_chat_then_running_ones_then_the_newest() {
        let mut rows = vec![
            row(1, 100, ChatState::Idle, false),
            row(2, 300, ChatState::Idle, false),
            row(3, 50, ChatState::Working, false),
            row(4, 10, ChatState::Idle, true),
            row(5, 20, ChatState::Waiting, false),
        ];
        rows.sort_by_key(|row| (row.section(), std::cmp::Reverse(row.updated_at)));
        let order: Vec<i64> = rows.iter().map(|r| r.id).collect();
        assert_eq!(order, vec![4, 3, 5, 2, 1]);
        assert_eq!(rows[0].section_label(1000), "Current");
        assert_eq!(rows[1].section_label(1000), "Running");
        assert_eq!(age_text(1000, 1000 + 5 * 60_000), "Within the hour");
        assert_eq!(day_label(0, 1000), "Earlier");
    }

    #[test]
    fn a_chat_shown_moves_to_the_top_of_the_list_and_keeps_its_tools() {
        let mut state = CopilotState::default();
        state.show(1);
        state.show(2);
        state.show(1);
        assert_eq!(state.chats, vec![1, 2]);
        assert_eq!(state.session, Some(1));
        // The one not on screen is still the Copilot's.
        assert!(state.has(2));
        assert!(!state.has(3));
    }

    #[test]
    fn closing_a_tab_shows_the_one_beside_it_and_keeps_the_chat() {
        let mut state = CopilotState::default();
        for id in [1, 2, 3] {
            state.show(id);
        }
        assert_eq!(state.tabs, vec![1, 2, 3]);
        state.show(2);
        state.close_tab(2);
        assert_eq!((state.tabs.clone(), state.session), (vec![1, 3], Some(3)));
        state.close_tab(3);
        assert_eq!(state.session, Some(1));
        state.close_tab(1);
        assert_eq!(state.session, None);
        // Closed tabs stay in the list, and the Copilot's.
        assert!(state.has(2) && state.chats.contains(&3));
    }

    #[test]
    fn a_chat_not_named_yet_is_a_new_chat() {
        assert_eq!(chat_title("New Claude session"), "New chat");
        assert_eq!(chat_title("YouTube Shorts gizle"), "YouTube Shorts gizle");
    }

    #[test]
    fn pages_open_as_tabs_and_other_files_do_not() {
        let dir = std::env::temp_dir().join(format!("copilot-pages-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("my page.HTML");
        let code = dir.join("main.rs");
        std::fs::write(&page, "<p>hi</p>").unwrap();
        std::fs::write(&code, "fn main() {}").unwrap();
        let url = browsable_file_url(page.to_str().unwrap()).unwrap();
        assert!(
            url.starts_with("file://") && url.ends_with("my%20page.HTML"),
            "{url}"
        );
        assert_eq!(browsable_file_url(code.to_str().unwrap()), None);
        assert_eq!(
            browsable_file_url(dir.join("gone.html").to_str().unwrap()),
            None
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_saved_prompt_is_named_after_its_first_words() {
        use crate::modes::CopilotRecipe;
        assert_eq!(CopilotRecipe::of("  "), None);
        let short = CopilotRecipe::of("Summarize this").unwrap();
        assert_eq!(short.name, "Summarize this");
        let long = CopilotRecipe::of("Find flights from Barcelona to Istanbul next week").unwrap();
        assert_eq!(long.name, "Find flights from Barcelona…");
        assert_eq!(
            long.prompt,
            "Find flights from Barcelona to Istanbul next week"
        );
    }

    #[test]
    fn local_pages_get_the_developer_actions() {
        let local = |url: &str| is_local_page(&url::Url::parse(url).unwrap());
        assert!(local("http://localhost:3000/"));
        assert!(local("http://127.0.0.1:8080/a"));
        assert!(local("http://192.168.1.4/"));
        assert!(local("file:///Users/me/report.html"));
        assert!(local("http://app.localhost/"));
        assert!(!local("https://www.youtube.com/"));
    }

    fn layer(id: u64, domain: &str) -> LayerRow {
        LayerRow {
            id,
            name: format!("L{id}"),
            domain: domain.into(),
            enabled: true,
            version: 1,
            has_js: false,
            error: None,
            can_revert: false,
        }
    }

    #[test]
    fn layers_group_by_site_with_the_site_on_screen_first() {
        let rows = vec![
            layer(1, "www.youtube.com"),
            layer(2, "news.ycombinator.com"),
            layer(3, "www.youtube.com"),
        ];
        let groups = layer_groups(rows, Some("www.google.com"));
        let sites: Vec<&str> = groups.iter().map(|(d, _)| d.as_str()).collect();
        assert_eq!(
            sites,
            ["www.google.com", "news.ycombinator.com", "www.youtube.com"]
        );
        assert!(groups[0].1.is_empty());
        let ids: Vec<u64> = groups[2].1.iter().map(|r| r.id).collect();
        assert_eq!(ids, [1, 3]);
        let groups = layer_groups(vec![layer(1, "a.com"), layer(2, "b.com")], Some("b.com"));
        assert_eq!(groups[0].0, "b.com");
    }

    #[test]
    fn the_width_stays_between_its_limits_and_half_the_window() {
        assert_eq!(panel_width(380., 1600.), 380.);
        assert_eq!(panel_width(100., 1600.), CopilotState::WIDTH_MIN);
        assert_eq!(panel_width(2000., 1600.), CopilotState::WIDTH_MAX);
        // A narrow window: half of it, even under the usual minimum.
        assert_eq!(panel_width(380., 500.), 250.);
    }

    #[test]
    fn the_saved_state_reads_back_and_defaults_closed() {
        let state = CopilotState {
            open: true,
            width: 420.,
            session: Some(7),
            chats: vec![7, 3],
            tabs: vec![7],
            recipes: vec![crate::modes::CopilotRecipe::of("Summarize this").unwrap()],
        };
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<CopilotState>(&json).unwrap(), state);
        let old: crate::modes::BrowseState = serde_json::from_str("{}").unwrap();
        assert_eq!(old.copilot, CopilotState::default());
        assert!(!old.copilot.open);
    }
}
