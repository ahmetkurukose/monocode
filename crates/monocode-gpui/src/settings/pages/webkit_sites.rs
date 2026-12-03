//! Settings → Browser → Protected media: the sites that open with WebKit
//! instead of Chromium, for media Chromium here cannot play
//! (`browser/webkit.rs`). Well-known ones are offered for a click; any other
//! site is typed in the row at the end.
use crate::{
    browser::webkit::{PROTECTED_MEDIA_SITES, add_site, normalize_site, site_name},
    input::{self, Input},
    settings::{
        SettingsView,
        widgets::{icon_action, secondary_button},
    },
    theme::*,
};
use gpui::{AnyElement, Context, Entity, SharedString, div, prelude::*, px};

const FIELD: &str = "webkit-site-value";

/// A `&'static str` id for a site's control: the settings widgets key their
/// state by static ids. Each site's ids are made once.
fn site_id(what: &'static str, site: &str) -> &'static str {
    use std::{cell::RefCell, collections::HashMap};
    thread_local! {
        static IDS: RefCell<HashMap<(&'static str, String), &'static str>> = RefCell::default();
    }
    IDS.with(|ids| {
        *(ids.borrow_mut().entry((what, site.to_owned())))
            .or_insert_with(|| Box::leak(format!("{what}-{site}").into_boxed_str()))
    })
}

impl SettingsView {
    /// The Protected media group of the Browser page.
    pub(super) fn webkit_sites_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let sites = self.prefs.browser_webkit_sites.clone();
        let declined = !self.prefs.browser_webkit_declined.is_empty();
        let mut rows: Vec<AnyElement> = (sites.iter().enumerate())
            .map(|(ix, site)| self.webkit_site_row(ix == 0, site, cx))
            .collect();
        rows.push(self.webkit_site_draft_row(sites.is_empty(), cx));
        if let Some(row) = self.webkit_suggestions_row(cx) {
            rows.push(row);
        }
        let reset = declined.then(|| {
            secondary_button("webkit-sites-reset", "Ask again", false, false)
                .debug_selector(|| "webkit-sites-reset".into())
                .child("Ask again")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.update(cx, |p| p.browser_webkit_declined.clear())
                }))
                .into_any_element()
        });
        self.group(
            Some("browser-webkit-sites"),
            false,
            "Protected media",
            Some(
                "Sites that open with WebKit, Safari's engine, instead of Chromium. Chromium here stops protected (DRM) music and video after a few seconds; WebKit plays them. WebKit pages have their own sign-ins, and no DevTools, extensions, Layers, saved passwords or agent tools. Ask again brings back the offers you turned down."
                    .into(),
            ),
            reset,
            rows,
        )
    }

    fn webkit_site_row(&mut self, first: bool, site: &str, cx: &mut Context<Self>) -> AnyElement {
        let owned = site.to_owned();
        let name = site_name(site);
        let what = if name == site {
            "The site and its subdomains".to_owned()
        } else {
            format!("{name}, with its subdomains")
        };
        let remove = icon_action(
            SharedString::from(site_id("webkit-site-remove", site)),
            "Remove site",
            "trash",
            24.,
            13.,
            0.5,
            false,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.update(cx, |p| p.browser_webkit_sites.retain(|s| *s != owned))
        }))
        .into_any_element();
        self.row(
            None,
            first,
            div().child(site.to_owned()),
            Some(what.into()),
            vec![remove],
        )
    }

    fn webkit_site_field(&mut self, cx: &mut Context<Self>) -> Entity<Input> {
        if let Some(input) = self.fields.get(FIELD) {
            return input.clone();
        }
        let input = cx.new(|cx| {
            let mut input = Input::field("Site", "spotify.com", content(0.35), cx);
            input.set_font_size(12.);
            input
        });
        self._subscriptions
            .push(cx.subscribe(&input, |_, _, _: &input::Changed, cx| cx.notify()));
        self._subscriptions
            .push(cx.subscribe(&input, |this, _, _: &input::Submitted, cx| {
                this.add_webkit_site(cx)
            }));
        self.fields.insert(FIELD, input.clone());
        input
    }

    /// The typed site joins the list.
    pub(in crate::settings) fn add_webkit_site(&mut self, cx: &mut Context<Self>) {
        let input = self.webkit_site_field(cx);
        let Some(site) = normalize_site(&input.read(cx).content) else {
            return;
        };
        self.update(cx, |p| {
            p.browser_webkit_declined.retain(|s| *s != site);
            add_site(&mut p.browser_webkit_sites, &site);
        });
        input.update(cx, |input, cx| input.set_text(String::new(), cx));
    }

    fn webkit_site_draft_row(&mut self, first: bool, cx: &mut Context<Self>) -> AnyElement {
        let input = self.webkit_site_field(cx);
        let valid = normalize_site(&input.read(cx).content).is_some();
        let field = div()
            .debug_selector(|| "webkit-site-field".into())
            .h(px(28.))
            .w(px(180.))
            .rounded_md()
            .border_1()
            .border_color(content(0.12))
            .bg(content(0.03))
            .px_2()
            .flex()
            .items_center()
            .child(input)
            .into_any_element();
        let add = secondary_button("webkit-site-add", "Add Site", false, !valid)
            .debug_selector(|| "webkit-site-add".into())
            .child("Add Site")
            .when(valid, |d| {
                d.on_click(cx.listener(|this, _, _, cx| this.add_webkit_site(cx)))
            })
            .into_any_element();
        self.row(
            Some("browser-webkit-sites-new"),
            first,
            "New site",
            Some("A site such as spotify.com, with its subdomains.".into()),
            vec![field, add],
        )
    }

    /// The well-known protected media sites not on the list yet, a click
    /// each.
    fn webkit_suggestions_row(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let listed = &self.prefs.browser_webkit_sites;
        let suggested: Vec<(&'static str, &'static str)> = (PROTECTED_MEDIA_SITES.iter())
            .filter(|(site, _)| !listed.iter().any(|s| s == site))
            .copied()
            .collect();
        if suggested.is_empty() {
            return None;
        }
        let chips = div()
            .flex()
            .flex_wrap()
            .gap_1p5()
            .mt_2()
            .children(suggested.into_iter().map(|(site, name)| {
                secondary_button(site_id("webkit-suggested", site), name, false, false)
                    .debug_selector(move || format!("webkit-suggested-{site}"))
                    .child(format!("+ {name}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update(cx, |p| {
                            p.browser_webkit_declined.retain(|s| s != site);
                            add_site(&mut p.browser_webkit_sites, site);
                        })
                    }))
                    .into_any_element()
            }));
        Some(
            self.row(
                Some("browser-webkit-suggested"),
                false,
                div()
                    .child("Suggested: popular sites with protected media")
                    .child(chips),
                None,
                Vec::new(),
            ),
        )
    }
}
