//! The Packs view (view 5): browse the store's desktop styling for the running
//! desktop, install and apply one, and put the previous look back.

use std::rc::Rc;

use slint::{ModelRc, SharedString, VecModel};

use crate::packs::{self, Desktop, PackKind};
use crate::{App, AppWindow, ListKind, spawn_local, tile_for};

pub const VIEW: i32 = 5;

/// Paging for the Packs view.
#[derive(Default)]
pub struct PacksState {
    pub kind_index: usize,
    pub page: u32,
    pub has_more: bool,
    pub busy: bool,
    pub query: String,
}

fn undo_key(kind: PackKind) -> String {
    format!("pack.prev.{}", kind.id())
}

impl App {
    fn pack_kind(&self) -> Option<(Desktop, PackKind)> {
        let desktop = packs::desktop()?;
        let kinds = PackKind::for_desktop(desktop);
        let i = self.state.borrow().packs.kind_index.min(kinds.len() - 1);
        Some((desktop, kinds[i]))
    }

    fn sync_pack_undo(&self) {
        let can = self.pack_kind().and_then(|(_, k)| self.store.state(&undo_key(k))).is_some_and(|v| !v.is_empty());
        if let Some(ui) = self.ui.upgrade() {
            ui.set_pack_can_undo(can);
        }
    }

    /// Start the Packs listing again (view opened, kind changed, or a new search).
    pub(crate) fn packs_reload(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let text = ui.get_query_text().trim().to_string();
        {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            st.packs.kind_index = ui.get_pack_kind_index().max(0) as usize;
            st.packs.page = 0;
            st.packs.has_more = true;
            st.packs.busy = false;
            st.packs.query = text;
            st.other.fill(Vec::new(), &st.favorites);
            ui.set_tiles(ModelRc::from(st.other.model.clone()));
        }
        ui.set_view_title("Desktop packs".into());
        ui.set_pack_risky(self.pack_kind().is_some_and(|(_, k)| k.runs_code()));
        ui.set_pack_risk_ok(false);
        ui.set_current_collection(-1);
        ui.set_empty_text("No packs found — try another word, or another kind.".into());
        self.sync_layout();
        ui.set_scroll_y(0.0);
        self.sync_pack_undo();
        self.packs_more();
    }

    /// Fetch the next page of packs.
    pub(crate) fn packs_more(self: &Rc<Self>) {
        let Some((_, kind)) = self.pack_kind() else { return };
        let (page, query, generation) = {
            let mut st = self.state.borrow_mut();
            if st.view != VIEW || st.packs.busy || !st.packs.has_more {
                return;
            }
            st.packs.busy = true;
            (st.packs.page, st.packs.query.clone(), st.other.generation)
        };
        self.sync_busy();
        self.set_status(format!("Looking for {} packs…", kind.label().to_lowercase()));

        let io = self.io.clone();
        let fut = self.spawn_io(async move { packs::search(&io.http, kind, &query, page).await });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            let (model, items, tiles, total) = {
                let mut guard = app.state.borrow_mut();
                let st = &mut *guard;
                if st.view != VIEW || st.other.generation != generation {
                    return; // left the view or started another listing
                }
                st.packs.busy = false;
                let (items, total) = match result {
                    Ok(p) => {
                        st.packs.page += 1;
                        st.packs.has_more = p.has_more;
                        (p.items, p.total)
                    }
                    Err(e) => {
                        st.packs.has_more = false;
                        drop(guard);
                        app.set_status(format!("Couldn't reach the store: {e:#}"));
                        app.sync_busy();
                        return;
                    }
                };
                let seen: std::collections::HashSet<String> = st.other.items.iter().map(|i| i.id.clone()).collect();
                let items: Vec<_> = items.into_iter().filter(|i| !seen.contains(&i.id)).collect();
                st.other.items.extend(items.iter().cloned());
                let tiles: Vec<_> = items.iter().map(|i| tile_for(i, false)).collect();
                (st.other.model.clone(), items, tiles, total)
            };
            for t in tiles {
                model.push(t);
            }
            app.sync_layout();
            let shown = app.state.borrow().other.items.len();
            app.set_status(match total {
                Some(t) => format!("{shown} of {t} {} packs, most downloaded first", kind.label().to_lowercase()),
                None => format!("{shown} packs"),
            });
            app.sync_busy();
            app.load_thumbs(ListKind::Other, items, generation);
        });
    }

    /// Install the pack in the Preview and make it the current look.
    pub(crate) fn pack_install(self: &Rc<Self>) {
        let Some((desktop, kind)) = self.pack_kind() else { return };
        // packs that can run code are installed only after the person ticks the box
        if kind.runs_code() && !self.ui.upgrade().is_some_and(|ui| ui.get_pack_risk_ok()) {
            return self.set_status("Tick the box under the warning first.".to_string());
        }
        let item = {
            let mut st = self.state.borrow_mut();
            if st.applying {
                return;
            }
            let Some(item) = st.preview.clone() else { return };
            st.applying = true;
            item
        };
        if let Some(ui) = self.ui.upgrade() {
            ui.set_applying(true);
        }
        self.set_status(format!("Installing “{}”…", item.category));

        let io = self.io.clone();
        let id = item.id.clone();
        let fut = self.spawn_io(async move {
            let cache = io.paths.previews.parent().unwrap_or(&io.paths.previews).to_path_buf();
            let names = packs::install(&io.http, &cache, kind, &id).await?;
            let previous = packs::apply(desktop, kind, &names[0]).await?;
            Ok((names, previous))
        });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            app.state.borrow_mut().applying = false;
            if let Some(ui) = app.ui.upgrade() {
                ui.set_pack_risk_ok(false);
                ui.set_applying(false);
            }
            match result {
                Ok((names, previous)) => {
                    if let Some(previous) = previous {
                        let _ = app.store.set_state(&undo_key(kind), &previous);
                    }
                    let more = match names.len() {
                        1 => String::new(),
                        n => format!(" It came with {} more variant{} — pick those in System Settings.", n - 1, if n == 2 { "" } else { "s" }),
                    };
                    app.set_status(format!("Installed and applied “{}” ✓{more}", names[0]));
                    app.sync_pack_undo();
                }
                Err(e) => app.set_status(format!("Couldn't install the pack: {e:#}")),
            }
        });
    }

    /// Put back what was in use before the last pack of this kind was applied.
    fn pack_undo(self: &Rc<Self>) {
        let Some((desktop, kind)) = self.pack_kind() else { return };
        let Some(previous) = self.store.state(&undo_key(kind)).filter(|v| !v.is_empty()) else { return };
        let name = previous.clone();
        let fut = self.spawn_io(async move { packs::apply(desktop, kind, &name).await });
        let app = self.clone();
        spawn_local(async move {
            match fut.await {
                Ok(_) => {
                    let _ = app.store.set_state(&undo_key(kind), "");
                    app.set_status(format!("Back to “{previous}” ✓"));
                }
                Err(e) => app.set_status(format!("Couldn't go back to “{previous}”: {e:#}")),
            }
            app.sync_pack_undo();
        });
    }
}

pub fn wire(ui: &AppWindow, app: &Rc<App>) {
    let kinds: Vec<SharedString> =
        packs::desktop().map(PackKind::for_desktop).unwrap_or_default().iter().map(|k| k.label().into()).collect();
    ui.set_packs_available(!kinds.is_empty());
    ui.set_pack_kinds(ModelRc::from(Rc::new(VecModel::from(kinds))));
    let a = app.clone();
    ui.on_pack_kind_changed(move || a.packs_reload());
    let a = app.clone();
    ui.on_pack_undo(move || a.pack_undo());
}
