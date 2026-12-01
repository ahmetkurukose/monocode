//! One open plugin view: its model, what is on screen, and the way back to
//! the worker (`ui.event`).

use std::any::Any;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{Context, IntoElement, Render, Window};
use serde_json::{Value, json};
use socode_plugins::ui::tree::Node;
use socode_plugins::ui::view::ViewModel;

use super::Area;

pub(crate) struct PluginView {
    pub key: String,
    pub id: String,
    pub contribution: String,
    pub area: Area,
    pub visible: bool,
    pub model: ViewModel,
    /// The tree on screen, shared with the render pass.
    pub root: Option<Rc<Node>>,
    /// Why the view cannot draw (the worker failed or stopped), shown as a
    /// band over the last good tree.
    pub error: Option<String>,
    /// The plugin's commands that are off in this view (`view.setFlags`).
    pub disabled: Vec<String>,
    /// Per-node state the components keep between frames (an input's
    /// entity, a list's scroll handle, a tree's expansion), by node path.
    pub state: HashMap<String, Box<dyn Any>>,
    /// The worker start this view was last opened in.
    pub started: Option<u64>,
}

impl PluginView {
    pub(crate) fn new(key: &str, id: &str, contribution: &str, area: Area) -> Self {
        Self {
            key: key.to_owned(),
            id: id.to_owned(),
            contribution: contribution.to_owned(),
            area,
            visible: true,
            model: ViewModel::new(id),
            root: None,
            error: None,
            disabled: Vec::new(),
            state: HashMap::new(),
            started: None,
        }
    }

    /// A render or patch was accepted: draw the new tree.
    pub(crate) fn applied(&mut self, cx: &mut Context<Self>) {
        self.root = self.model.root.clone().map(Rc::new);
        self.error = None;
        cx.notify();
    }

    pub(crate) fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    pub(crate) fn stopped(&mut self, cx: &mut Context<Self>) {
        self.error = Some("The plugin stopped; it starts again when you use it.".into());
        cx.notify();
    }

    /// The state kept for the node at `path`, made with `make` the first
    /// time (or when it was of another type).
    pub(crate) fn node_state<T: 'static>(
        &mut self,
        path: &str,
        make: impl FnOnce() -> T,
    ) -> &mut T {
        let fresh = self.state.get(path).is_none_or(|s| !s.is::<T>());
        if fresh {
            self.state.insert(path.to_owned(), Box::new(make()));
        }
        self.state
            .get_mut(path)
            .and_then(|s| s.downcast_mut::<T>())
            .expect("just inserted")
    }

    /// Runs the plugin callback `cb` of the revision on screen with `args`
    /// (`ui.event`); `edit` is the control's edit id for value changes.
    pub(crate) fn fire(
        &mut self,
        cb: &str,
        args: Value,
        edit: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let params = json!({
            "view": self.id,
            "rev": self.model.rev,
            "cb": cb,
            "args": args,
            "edit": edit,
        });
        let key = self.key.clone();
        crate::plugin_workers::ensure(key.clone(), cx, move |worker, cx| {
            let Ok(worker) = worker else {
                return;
            };
            let run = cx.background_executor().spawn(async move {
                worker.request("ui.event", params, std::time::Duration::from_secs(30))
            });
            cx.spawn(async move |cx| {
                if let Err(error) = run.await {
                    cx.update(|cx| {
                        super::note(
                            &key,
                            &format!("socode: ui.event failed: {}", error.message),
                            cx,
                        )
                    });
                }
            })
            .detach();
        });
    }
}

impl Render for PluginView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::render::view(self, window, cx)
    }
}
