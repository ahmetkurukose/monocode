//! The Browser Copilot's empty chat (`shell/browse_copilot.rs`): instead of
//! the project's question, "What should we do in the browser?" over the
//! quick actions, centred, then the composer. A click puts an action's
//! prompt in the composer; the shell keeps the user's saved prompts and
//! hears "Save prompt" and ✕ through [`CopilotHeroEvent`].
use super::*;

/// A quick action of the Copilot's empty chat.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CopilotAction {
    pub label: SharedString,
    pub icon: &'static str,
    pub prompt: String,
    /// The user's saved prompt at this place, which ✕ forgets.
    pub recipe: Option<usize>,
}

/// The Browser mode page on screen when a Copilot message is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CopilotPage {
    /// Its page id for the browser tools (the pane's id).
    pub id: i64,
    pub title: String,
    pub url: String,
}

/// What a Copilot message carries to the agent (not shown in the chat): the
/// tab the user was looking at while writing it.
pub(crate) fn page_context(page: &CopilotPage, prompt: &str) -> String {
    let title = page.title.replace(['\n', '"'], " ");
    format!(
        "<browser-context>\nWhile writing this message the user was looking at tab {id}: \
         \"{title}\" {url}. \"This page\", \"this tab\" and \"here\" mean tab {id}: pass \
         page {id} to the browser tools, even if another tab is on screen later.\n\
         </browser-context>\n\n{prompt}",
        id = page.id,
        url = page.url,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_names_the_tab_it_was_written_on() {
        let page = CopilotPage {
            id: 42,
            title: "Flats \"Barcelona\"".into(),
            url: "https://www.idealista.com/x".into(),
        };
        let sent = page_context(&page, "summarize this page");
        assert!(sent.starts_with("<browser-context>\n"), "{sent}");
        assert!(sent.contains("tab 42: \"Flats  Barcelona \" https://www.idealista.com/x"));
        assert!(sent.contains("pass page 42"));
        assert!(
            sent.ends_with("</browser-context>\n\nsummarize this page"),
            "{sent}"
        );
    }
}

/// What the empty chat asks of the shell.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CopilotHeroEvent {
    /// Keep this text as a quick action.
    Save(String),
    /// Forget the saved prompt at this place.
    Forget(usize),
}

impl EventEmitter<CopilotHeroEvent> for Conversation {}

impl Conversation {
    /// The heading, the actions and room for the composer under them.
    pub(super) fn copilot_hero(&self, cx: &mut Context<Self>) -> AnyElement {
        let chip = |id: SharedString, icon_path: &'static str, label: SharedString| {
            div()
                .id(id)
                .role(Role::Button)
                .cursor_pointer()
                .h(px(30.))
                .pl(px(10.))
                .pr(px(12.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(15.))
                .border_1()
                .border_color(content(0.1))
                .bg(content(0.03))
                .text_size(px(12.5))
                .text_color(content(0.8))
                .hover(|s| {
                    s.bg(content(0.08))
                        .border_color(content(0.18))
                        .text_color(content(1.))
                })
                .child(icon(icon_path, 13.).text_color(content(0.55)))
                .child(label)
        };
        let mut chips = div()
            .id("copilot-hero-actions")
            .debug_selector(|| "copilot-hero-actions".into())
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(px(6.));
        for (ix, action) in self.copilot_actions.iter().cloned().enumerate() {
            let prompt = action.prompt.clone();
            let mut each = chip(
                format!("copilot-hero-action-{ix}").into(),
                action.icon,
                action.label.clone(),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.input
                    .update(cx, |input, cx| input.set_text(prompt.clone(), cx));
                window.focus(&this.input.focus_handle(cx), cx);
            }));
            if let Some(recipe) = action.recipe {
                each = each.child(
                    div()
                        .id(("copilot-hero-forget", recipe as u64))
                        .role(Role::Button)
                        .aria_label("Forget this prompt")
                        .ml(px(2.))
                        .text_color(content(0.35))
                        .hover(|s| s.text_color(content(1.)))
                        .child(icon("x", 10.))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(CopilotHeroEvent::Forget(recipe));
                        })),
                );
            }
            chips = chips.child(each);
        }
        chips = chips.child(
            chip("copilot-hero-save".into(), "plus", "Save prompt".into())
                .text_color(content(0.5))
                .border_color(content(0.06))
                .bg(gpui::transparent_black())
                .on_click(cx.listener(|this, _, _, cx| {
                    let text = this.input.read(cx).content.to_string();
                    if !text.trim().is_empty() {
                        cx.emit(CopilotHeroEvent::Save(text));
                    }
                })),
        );
        div()
            .id("copilot-hero")
            .debug_selector(|| "copilot-hero".into())
            .flex_shrink_0()
            .mb(px(18.))
            .px(px(6.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .id("copilot-hero-title")
                            .role(Role::Heading)
                            .text_size(px(19.))
                            .line_height(px(26.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(content(1.))
                            .text_center()
                            .child("What should we do in the browser?"),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(content(0.55))
                            .text_center()
                            .child(
                                "Ask about your tabs, give the Copilot a task, \
                                 or start with one of these.",
                            ),
                    ),
            )
            .child(chips)
            .into_any_element()
    }
}
