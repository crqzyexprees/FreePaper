//! Export and import (Settings → Advanced, a Collection's header, a Setup's
//! Preview): the controller around `transfer`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use crate::model::{Item, url_ext};
use crate::sources::SourceKind;
use crate::transfer::{self, CollectionFile, Imported, LibraryIn, LibraryOut, Places};
use crate::{App, AppWindow, kept_key, setups, setups_view, spawn_local};

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

impl App {
    /// Say how an export or import went, in the status line and in Settings.
    fn transfer_note(&self, text: String) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_transfer_status(text.as_str().into());
        }
        self.set_status(text);
    }

    /// One export or import at a time. False = one is already running.
    fn transfer_begin(&self) -> bool {
        let Some(ui) = self.ui.upgrade() else { return false };
        if ui.get_transfer_busy() {
            return false;
        }
        ui.set_transfer_busy(true);
        true
    }

    fn transfer_end(&self) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_transfer_busy(false);
        }
    }

    fn scratch(&self) -> PathBuf {
        self.io.paths.previews.parent().unwrap_or(&self.io.paths.previews).join("transfer")
    }

    /// Ask where to save, then run `write` there (both off the UI thread) and
    /// report what it says.
    fn export_to<W>(self: &Rc<Self>, title: &'static str, name: String, write: W)
    where
        W: FnOnce(&std::path::Path) -> anyhow::Result<String> + Send + 'static,
    {
        if !self.transfer_begin() {
            return;
        }
        let fut = self.spawn_io(async move {
            tokio::task::spawn_blocking(move || {
                let Some(out) = transfer::ask_save(title, &name)? else { return Ok(None) };
                write(&out).map(|said| Some(format!("{said} → {}", out.display())))
            })
            .await?
        });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            app.transfer_end();
            match result {
                Ok(Some(said)) => app.transfer_note(said),
                Ok(None) => {}
                Err(e) => app.transfer_note(format!("Couldn't export: {e:#}")),
            }
        });
    }

    /// The person's own sources as a file; their keys only if asked.
    fn export_sources(self: &Rc<Self>, with_keys: bool) {
        let sources = self.state.borrow().config.custom_sources.clone();
        if sources.is_empty() {
            return self.transfer_note("You have no sources of your own to export yet.".to_string());
        }
        self.export_to("Export my sources", "FreePaper sources.json".to_string(), move |out| {
            std::fs::write(out, transfer::sources_json(&sources, with_keys)?)?;
            if with_keys {
                // it holds keys: for the person's eyes only
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(out, std::fs::Permissions::from_mode(0o600));
            }
            let keys = if with_keys { ", API keys included — keep this file to yourself" } else { ", without API keys" };
            Ok(format!("Exported {}{keys}", plural(sources.len(), "source", "sources")))
        });
    }

    /// Where a wallpaper's file is on this computer, if it has one.
    fn file_of(&self, item: &Item) -> Option<PathBuf> {
        let path = match item.local_path() {
            Some(own) => own.to_path_buf(),
            None => self
                .store
                .download_path(&item.id)
                .unwrap_or_else(|| self.io.paths.wallpapers.join(format!("{}.{}", item.id, url_ext(&item.full_url)))),
        };
        path.is_file().then_some(path)
    }

    /// Favorites (`collection` < 0, with every Collection if asked) or one
    /// Collection, as a list or as an archive with the files in it.
    fn export_library(self: &Rc<Self>, collection: i32, with_files: bool, with_collections: bool) {
        let all = self.store.collections().unwrap_or_default();
        let pack = |c: &crate::store::Collection| CollectionFile {
            name: c.name.clone(),
            items: self.store.collection_items(c.id).unwrap_or_default(),
        };
        let (what, favorites, collections) = if collection >= 0 {
            let Some(one) = all.iter().find(|c| c.id == collection as i64) else { return };
            (one.name.clone(), Vec::new(), vec![pack(one)])
        } else {
            let favorites = self.store.favorites().unwrap_or_default();
            ("FreePaper Favorites".to_string(), favorites, if with_collections { all.iter().map(pack).collect() } else { Vec::new() })
        };
        if favorites.is_empty() && collections.iter().all(|c| c.items.is_empty()) {
            return self.transfer_note("There is nothing in it to export yet.".to_string());
        }
        let files = with_files.then(|| {
            let mut seen = HashSet::new();
            favorites
                .iter()
                .chain(collections.iter().flat_map(|c| &c.items))
                .filter(|i| seen.insert(i.id.clone()))
                .filter_map(|i| self.file_of(i).map(|p| (i.id.clone(), p)))
                .collect::<Vec<_>>()
        });
        let name = format!("{}.freepaper.{}", transfer::file_stem(&what), if with_files { "tar" } else { "json" });
        let groups = collections.len();
        let lib = LibraryOut { favorites, collections, files };
        let scratch = self.scratch();
        self.set_status(if with_files { "Exporting — packing the files can take a moment…" } else { "Exporting…" });
        self.export_to("Export from FreePaper", name, move |out| {
            let (listed, packed) = transfer::write_library(out, lib, &scratch)?;
            let mut said = format!("Exported {}", plural(listed, "wallpaper", "wallpapers"));
            if collection < 0 && groups > 0 {
                said.push_str(&format!(" and {}", plural(groups, "collection", "collections")));
            }
            if with_files {
                said.push_str(&format!(", {packed} with their files"));
                if packed < listed {
                    said.push_str(&format!(" ({} had no saved file and are listed only)", listed - packed));
                }
            } else {
                said.push_str(" as a list");
            }
            Ok(said)
        });
    }

    /// The Setup in the Preview, as one file.
    fn setup_export(self: &Rc<Self>) {
        let Some(setup) = self.preview_setup() else { return };
        let (root, scratch) = (self.setups_root(), self.scratch());
        let name = format!("{}.freepaper-setup.tar", transfer::file_stem(&setup.name));
        self.export_to("Export this setup", name, move |out| {
            setups::export(&root, &setup, out, &scratch)?;
            Ok(format!("Exported the setup “{}”", setup.name))
        });
    }

    /// Ask for a file FreePaper exported and take in whatever it holds.
    fn import_file(self: &Rc<Self>) {
        if !self.transfer_begin() {
            return;
        }
        let places = Places {
            wallpapers: self.io.paths.wallpapers.clone(),
            thumbs: self.io.paths.thumbs.clone(),
            scratch: self.scratch(),
            setups: self.setups_root(),
        };
        let fut = self.spawn_io(async move {
            tokio::task::spawn_blocking(move || {
                let Some(file) = transfer::ask_open()? else { return Ok(None) };
                transfer::read(&file, &places).map(Some)
            })
            .await?
        });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            app.transfer_end();
            let said = match result {
                Ok(None) => return,
                Ok(Some(Imported::Sources(theirs))) => app.take_sources(theirs),
                Ok(Some(Imported::Library(lib))) => app.take_library(lib),
                Ok(Some(Imported::Setup(setup))) => {
                    if app.state.borrow().view == setups_view::VIEW {
                        app.setups_reload();
                    }
                    format!("Imported the setup “{}” — find it under Library → My setups.", setup.name)
                }
                Err(e) => format!("Couldn't import: {e:#}"),
            };
            app.transfer_note(said);
        });
    }

    fn take_sources(&self, theirs: Vec<crate::sources::custom::CustomSource>) -> String {
        let (added, skipped) = {
            let mut st = self.state.borrow_mut();
            let counts = transfer::merge_sources(&mut st.config.custom_sources, theirs);
            if counts.0 > 0 {
                st.config.enabled.insert(SourceKind::Custom.id().into(), true);
            }
            counts
        };
        if added > 0 {
            self.custom_changed();
        }
        let mut said = format!("Imported {}", plural(added, "source", "sources"));
        if skipped > 0 {
            said.push_str(&format!("; {skipped} skipped (already yours, or not a web address)"));
        }
        said
    }

    fn take_library(self: &Rc<Self>, lib: LibraryIn) -> String {
        let favorite_ids: HashSet<&str> = lib.favorites.iter().map(|i| i.id.as_str()).collect();
        for (item, path) in &lib.saved {
            let had = self.state.borrow().downloaded.contains(&item.id);
            self.mark_downloaded(item, path);
            // like a file saved by favoriting: removing the Favorite may take it along
            if !had && favorite_ids.contains(item.id.as_str()) {
                let _ = self.store.set_state(&kept_key(&item.id), "1");
            }
        }
        // oldest first, so the list ends up in the order it was exported in
        let mut new_favorites = 0;
        for item in lib.favorites.iter().rev() {
            if self.state.borrow().favorites.contains(&item.id) {
                continue;
            }
            match self.store.set_favorite(item, true) {
                Ok(()) => {
                    self.state.borrow_mut().favorites.insert(item.id.clone());
                    new_favorites += 1;
                }
                Err(e) => eprintln!("importing favorite {}: {e:#}", item.id),
            }
        }
        let mut in_collections = 0;
        for group in &lib.collections {
            let Ok(id) = self.store.create_collection(&group.name) else { continue };
            for item in &group.items {
                if self.store.add_to_collection(id, item).is_ok() {
                    in_collections += 1;
                }
            }
        }
        self.refresh_library();
        // fetch the files of Favorites that came as a list
        self.keep_all_favorites();
        let view = self.state.borrow().view;
        if (1..=4).contains(&view) {
            self.show_view(view);
        }
        let mut parts = Vec::new();
        if !lib.favorites.is_empty() {
            parts.push(format!("{} ({} new)", plural(lib.favorites.len(), "favorite", "favorites"), new_favorites));
        }
        if !lib.collections.is_empty() {
            parts.push(format!(
                "{} with {}",
                plural(lib.collections.len(), "collection", "collections"),
                plural(in_collections, "wallpaper", "wallpapers")
            ));
        }
        let mut said = if parts.is_empty() { "Nothing in that file could be imported".to_string() } else { format!("Imported {}", parts.join(" and ")) };
        if !lib.saved.is_empty() {
            said.push_str(&format!("; {} came with it", plural(lib.saved.len(), "file", "files")));
        }
        if lib.skipped > 0 {
            said.push_str(&format!("; {} left out (files that are not on this computer)", lib.skipped));
        }
        said
    }
}

pub fn wire(ui: &AppWindow, app: &Rc<App>) {
    let a = app.clone();
    ui.on_export_sources(move |keys| a.export_sources(keys));
    let a = app.clone();
    ui.on_export_library(move |collection, files, collections| a.export_library(collection, files, collections));
    let a = app.clone();
    ui.on_setup_export(move || a.setup_export());
    let a = app.clone();
    ui.on_import_file(move || a.import_file());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_read_naturally() {
        assert_eq!(plural(1, "source", "sources"), "1 source");
        assert_eq!(plural(0, "file", "files"), "0 files");
    }
}
