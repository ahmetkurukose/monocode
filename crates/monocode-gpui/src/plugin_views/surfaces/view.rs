//! A plugin view as placed in a surface: the view inside its key context
//! (`plugin:<key>/<contribution>`, ui.md §9), with a focus of its own so
//! the plugin's `view:<id>` keybindings work only while it has the
//! keyboard.

use gpui::prelude::*;
use gpui::{Context, Entity, FocusHandle, KeyContext, MouseButton, MouseDownEvent, Window, div};

use super::DRAWN;
use super::keys::{RunViewCommand, invoke_in_view};
use crate::plugin_views::PluginView;

pub(crate) struct SurfaceView {
    pub view: Entity<PluginView>,
    pub focus: FocusHandle,
    /// `plugin:<key>/<contribution>`: the surface and its key context.
    pub surface: &'static str,
    context: KeyContext,
}

impl SurfaceView {
    pub(crate) fn new(
        view: Entity<PluginView>,
        surface: &'static str,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut context = KeyContext::default();
        context.add(surface);
        Self {
            view,
            focus: cx.focus_handle(),
            surface,
            context,
        }
    }

    /// A key bound to one of the plugin's commands in this view. A command
    /// the view turned off (`view.setFlags`) lets the key through to the
    /// view's own handling.
    fn run(&mut self, action: &RunViewCommand, cx: &mut Context<Self>) {
        let (key, id, off) = {
            let view = self.view.read(cx);
            (
                view.key.clone(),
                view.id.clone(),
                view.disabled.iter().any(|c| *c == action.command),
            )
        };
        if key != action.key || off {
            cx.propagate();
            return;
        }
        invoke_in_view(key, action.command.clone(), id, cx);
    }
}

impl Render for SurfaceView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.view.read(cx).id.clone();
        DRAWN.with(|drawn| drawn.borrow_mut().insert(id));
        let surface = self.surface;
        div()
            .debug_selector(move || format!("plugin-surface-{surface}"))
            .key_context(self.context.clone())
            .track_focus(&self.focus)
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            // A press anywhere in the view gives it the keyboard, unless a
            // control inside took it already.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    if !this.focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, action: &RunViewCommand, _, cx| this.run(action, cx)))
            .child(self.view.clone())
    }
}
