//! Carries what the provider tells of Claude Code's Remote Control to the
//! conversation it is about. The provider has one listener for the whole app
//! and calls it from worker threads; every window hears it and answers for
//! the conversations it holds.
use super::*;
use monocode_core::provider::RemoteEvent;
use std::sync::{Mutex, OnceLock};

fn windows() -> &'static Mutex<Vec<async_channel::Sender<RemoteEvent>>> {
    static WINDOWS: OnceLock<Mutex<Vec<async_channel::Sender<RemoteEvent>>>> = OnceLock::new();
    WINDOWS.get_or_init(|| {
        monocode_core::provider::listen_remote_control(|event| {
            let mut windows = windows().lock().unwrap_or_else(|e| e.into_inner());
            windows.retain(|window| !window.is_closed());
            for window in windows.iter() {
                let _ = window.try_send(event.clone());
            }
        });
        Default::default()
    })
}

impl Shell {
    pub(super) fn init_remote_control(&mut self, cx: &mut Context<Self>) {
        if cx.is_test() {
            return;
        }
        let (tx, rx) = async_channel::unbounded();
        windows().lock().unwrap_or_else(|e| e.into_inner()).push(tx);
        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this
                    .update(cx, |this, cx| this.remote_control_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn remote_control_event(&mut self, event: RemoteEvent, cx: &mut Context<Self>) {
        let (owner, turn) = match &event {
            RemoteEvent::Opened { owner, .. }
            | RemoteEvent::Off { owner }
            | RemoteEvent::Failed { owner, .. }
            | RemoteEvent::Ended { owner } => (*owner, false),
            RemoteEvent::Turn { owner, .. } => (*owner, true),
        };
        // A turn started from the phone is followed even when its
        // conversation is not open here; the rest only matters to an open one.
        let view = if turn {
            self.ensure_session(owner, cx)
        } else {
            self.sessions.get(&owner).cloned()
        };
        if let Some(view) = view {
            view.update(cx, |view, cx| view.remote_control_event(event, cx));
        }
    }
}
