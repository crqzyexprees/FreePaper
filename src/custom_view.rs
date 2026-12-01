//! Settings → Advanced → "My sources": add a website, an API, or both.

use std::rc::Rc;

use slint::{ModelRc, VecModel};

use crate::sources::SourceKind;
use crate::sources::custom::{self, CustomSource};
use crate::{App, AppWindow, CustomRow, spawn_local};

fn with_scheme(address: &str) -> String {
    let a = address.trim();
    if a.is_empty() || a.contains("://") { a.to_string() } else { format!("https://{a}") }
}

fn count_label(stills: usize, animated: usize) -> String {
    let plural = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    match (stills, animated) {
        (s, 0) => plural(s, "picture", "pictures"),
        (0, a) => plural(a, "video or GIF", "videos and GIFs"),
        (s, a) => format!("{}, {}", plural(s, "picture", "pictures"), plural(a, "video or GIF", "videos and GIFs")),
    }
}

impl App {
    pub(crate) fn sync_custom_rows(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        // kept by name, so a newly added one lands in its place
        self.state.borrow_mut().config.custom_sources.sort_by_key(|s| s.name.to_lowercase());
        let rows: Vec<CustomRow> = self
            .state
            .borrow()
            .config
            .custom_sources
            .iter()
            .map(|s| CustomRow {
                name: s.name.as_str().into(),
                url: s.url.as_str().into(),
                kind: if s.api { "API" } else { "Website" }.into(),
            })
            .collect();
        ui.set_custom_sources(ModelRc::from(Rc::new(VecModel::from(rows))));
    }

    /// The sources list changed: save it and bring every view of it up to date.
    pub(crate) fn custom_changed(&self) {
        self.sync_custom_rows();
        self.save_config();
        self.refresh_source_choices();
        let row = self.state.borrow().settings_rows.iter().position(|&k| k == SourceKind::Custom);
        if let Some(i) = row {
            self.update_settings_row(i);
        }
    }

    /// Try the addresses in the form and, if they give wallpapers, keep them.
    fn custom_add(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (website, api) = (with_scheme(&ui.get_custom_website()), with_scheme(&ui.get_custom_api()));
        let (name, key) = (ui.get_custom_name().trim().to_string(), ui.get_custom_key().trim().to_string());
        if website.is_empty() && api.is_empty() {
            ui.set_custom_status("Enter a website address, an API address, or both.".into());
            return;
        }
        let name = if name.is_empty() { custom::default_name(if website.is_empty() { &api } else { &website }) } else { name };
        let both = !website.is_empty() && !api.is_empty();
        let mut wanted = Vec::new();
        if !website.is_empty() {
            wanted.push(CustomSource { name: name.clone(), url: website, key: String::new(), api: false });
        }
        if !api.is_empty() {
            let name = if both { format!("{name} API") } else { name };
            wanted.push(CustomSource { name, url: api, key, api: true });
        }
        if let Some(dup) = wanted.iter().find(|w| self.state.borrow().config.custom_sources.iter().any(|s| s.url == w.url)) {
            ui.set_custom_status(format!("{} is already in your sources.", dup.url).into());
            return;
        }
        ui.set_custom_busy(true);
        ui.set_custom_status("Trying it…".into());

        let io = self.io.clone();
        let job = wanted.clone();
        let fut = self.spawn_io(async move {
            let mut found = Vec::new();
            for src in &job {
                let what = if src.api { "API" } else { "Website" };
                let text = if src.url.contains("{query}") { "nature" } else { "" };
                let (items, _) =
                    custom::fetch(&io.http, src, text, 1).await.map_err(|e| anyhow::anyhow!("{what}: {e:#}"))?;
                if items.is_empty() {
                    anyhow::bail!("{what}: the address answered, but no pictures, GIFs or videos were found there");
                }
                let animated = items.iter().filter(|i| i.is_animated()).count();
                found.push(format!("{what}: {}", count_label(items.len() - animated, animated)));
            }
            Ok(found.join("  ·  "))
        });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            let Some(ui) = app.ui.upgrade() else { return };
            ui.set_custom_busy(false);
            match result {
                Ok(summary) => {
                    {
                        let mut st = app.state.borrow_mut();
                        st.config.custom_sources.extend(wanted);
                        st.config.enabled.insert(SourceKind::Custom.id().into(), true);
                    }
                    app.custom_changed();
                    for clear in [AppWindow::set_custom_name, AppWindow::set_custom_website, AppWindow::set_custom_api, AppWindow::set_custom_key] {
                        clear(&ui, "".into());
                    }
                    ui.set_custom_status(format!("Added ✓  {summary}. Find it under Filters → Source → My sources.").into());
                }
                Err(e) => ui.set_custom_status(format!("Not added — {e:#}").into()),
            }
        });
    }

    fn custom_remove(&self, index: usize) {
        {
            let mut st = self.state.borrow_mut();
            if index >= st.config.custom_sources.len() {
                return;
            }
            st.config.custom_sources.remove(index);
        }
        self.custom_changed();
    }
}

pub fn wire(ui: &AppWindow, app: &Rc<App>) {
    let a = app.clone();
    ui.on_custom_add(move || a.custom_add());
    let a = app.clone();
    ui.on_custom_remove(move |i| a.custom_remove(i.max(0) as usize));
    app.sync_custom_rows();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_helpers() {
        assert_eq!(with_scheme(" example.com/walls "), "https://example.com/walls");
        assert_eq!(with_scheme("http://a.b"), "http://a.b");
        assert_eq!(with_scheme("  "), "");
        assert_eq!(count_label(1, 0), "1 picture");
        assert_eq!(count_label(0, 2), "2 videos and GIFs");
        assert_eq!(count_label(24, 1), "24 pictures, 1 video or GIF");
    }
}
