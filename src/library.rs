//! The Library panel: Collections, the Rotation switch and its pop-ups, the
//! first-launch theme chooser, and the tray's remote-control actions.

use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context, Result, bail};
use slint::{ModelRc, SharedString, VecModel};

use crate::config::{MAX_INTERVAL_MIN, MIN_INTERVAL_MIN, Pool};
use crate::model::{Item, VIDEO_EXTS, is_animated_ext};
use crate::sources::SourceKind;
use crate::{App, AppWindow, CollectionRow, ThemeSwatch, autochange, plasma, spawn_local, theme};

const PICTURE_EXTS: [&str; 4] = ["jpg", "jpeg", "png", "webp"];

/// "30 minutes", "1 hour", "90 minutes".
pub fn interval_label(minutes: u32) -> String {
    match minutes {
        m if m % 60 == 0 && m >= 60 => format!("{} hour{}", m / 60, if m == 60 { "" } else { "s" }),
        m => format!("{m} minutes"),
    }
}

/// The interval typed into the Rotation pop-up, in minutes.
pub fn parse_interval(text: &str, hours: bool) -> Result<u32> {
    let n: f64 = text.trim().replace(',', ".").parse().ok().context("type a number, like 30")?;
    let minutes = (n * if hours { 60.0 } else { 1.0 }).round();
    if !(MIN_INTERVAL_MIN as f64..=MAX_INTERVAL_MIN as f64).contains(&minutes) {
        bail!("choose something between 15 minutes and 24 hours");
    }
    Ok(minutes as u32)
}

/// A stable id for a file the person added from disk.
fn file_id(path: &Path) -> String {
    // fixed keys: the id must be the same every run
    
    
    format!("file-{:016x}", std::hash::BuildHasherDefault::<std::collections::hash_map::DefaultHasher>::default().hash_one(path))
}

fn ext_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

/// Turn a picture/GIF/video on disk into an `Item`. Animated files get a still
/// frame (via ffmpeg) for the grid. Blocking: call off the UI thread.
/// Pictures, GIFs and videos someone put into the wallpapers folder by hand:
/// files there that the Downloads list (`known` paths) doesn't have yet.
pub fn new_folder_files(folder: &Path, thumbs: &Path, known: &std::collections::HashSet<String>) -> Vec<(Item, std::path::PathBuf)> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut paths: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && !known.contains(p.to_string_lossy().as_ref()))
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_lowercase();
            // not hidden files, and not the video copies FreePaper makes of GIFs
            !name.starts_with('.') && !name.ends_with(".gif.mp4") && !name.ends_with(".tmp.mp4")
        })
        .collect();
    paths.sort();
    paths.into_iter().filter_map(|p| item_from_file(&p, thumbs).ok().map(|item| (item, p))).collect()
}

/// Add those files to the Downloads list. Returns how many were new.
pub fn adopt_folder_files(store: &crate::store::Store, folder: &Path, thumbs: &Path) -> usize {
    let known = store.download_paths().unwrap_or_default();
    let found = new_folder_files(folder, thumbs, &known);
    found.iter().filter(|(item, path)| store.add_download(item, path).is_ok()).count()
}

pub fn item_from_file(path: &Path, thumbs: &Path) -> Result<Item> {
    let ext = ext_of(path);
    let animated = is_animated_ext(&ext);
    if !animated && !PICTURE_EXTS.contains(&ext.as_str()) {
        bail!("{} isn't a picture, GIF or video FreePaper can use", path.display());
    }
    let id = file_id(path);
    let url = format!("file://{}", path.display());
    let (thumb_url, width, height) = if animated {
        let still = thumbs.join(format!("{id}.jpg"));
        if !still.exists() {
            let out = std::process::Command::new("ffmpeg")
                .args(["-y", "-loglevel", "error", "-i"])
                .arg(path)
                .args(["-frames:v", "1", "-vf", "scale=640:-2"])
                .arg(&still)
                .output()
                .context("running ffmpeg (needed to show videos and GIFs)")?;
            if !out.status.success() {
                bail!("couldn't read {}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim());
            }
        }
        (format!("file://{}", still.display()), 0, 0)
    } else {
        let (w, h) = image::image_dimensions(path).with_context(|| format!("reading {}", path.display()))?;
        (url.clone(), w, h)
    };
    Ok(Item {
        id,
        source: "file".into(),
        page_url: path.parent().map(|p| format!("file://{}", p.display())).unwrap_or_default(),
        full_url: url,
        preview_url: thumb_url.clone(),
        thumb_url,
        width,
        height,
        file_size: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        category: path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string(),
        ..Item::default()
    })
}

/// Ask the desktop for files (KDE's dialog, falling back to GNOME's). Blocking.
fn pick_files() -> Result<Vec<PathBuf>> {
    let patterns: Vec<String> =
        PICTURE_EXTS.iter().chain(["gif"].iter()).chain(VIDEO_EXTS.iter()).map(|e| format!("*.{e}")).collect();
    let start = dirs::picture_dir().or_else(dirs::home_dir).unwrap_or_default();
    let kdialog = std::process::Command::new("kdialog")
        .args(["--title", "Add wallpapers to the collection", "--multiple", "--separate-output", "--getopenfilename"])
        .arg(&start)
        .arg(format!("Wallpapers ({})", patterns.join(" ")))
        .output();
    let out = match kdialog {
        Ok(out) => out,
        Err(_) => std::process::Command::new("zenity")
            .args(["--file-selection", "--multiple", "--separator=\n", "--title=Add wallpapers to the collection"])
            .output()
            .context("no file dialog found (install kdialog or zenity)")?,
    };
    // a cancelled dialog exits non-zero with no output: that's just "nothing chosen"
    Ok(String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.trim().is_empty()).map(PathBuf::from).collect())
}

impl App {
    // ---- library panel ----

    /// Refresh everything the Library panel and the tray show.
    pub fn refresh_library(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let collections = self.store.collections().unwrap_or_else(|e| {
            eprintln!("loading collections: {e:#}");
            Vec::new()
        });
        self.collections_model.set_vec(
            collections
                .iter()
                .map(|c| CollectionRow { id: c.id as i32, name: c.name.as_str().into(), count: c.count as i32 })
                .collect::<Vec<_>>(),
        );
        let auto = self.state.borrow().config.auto.clone();
        let set = match auto.pool {
            Pool::Downloads => "Downloads".to_string(),
            Pool::Collection => collections
                .iter()
                .find(|c| Some(c.id) == auto.collection_id)
                .map(|c| format!("“{}”", c.name))
                .unwrap_or_else(|| "a collection".into()),
            _ => "Favorites".to_string(),
        };
        ui.set_rotation_on(auto.enabled);
        ui.set_rotation_paused(auto.paused);
        ui.set_rotation_summary(
            if !auto.enabled {
                "Off — your wallpaper stays exactly as you set it.".to_string()
            } else {
                format!(
                    "{set}, every {}{}",
                    interval_label(auto.interval_minutes),
                    if auto.paused { " · paused" } else { "" }
                )
            }
            .into(),
        );
        if let Some(tray) = self.tray.borrow().as_ref() {
            tray.set_rotation_on(auto.enabled);
            tray.set_paused(auto.paused);
        }
    }

    fn open_library(&self) {
        self.refresh_library();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_library_open(true);
        }
    }

    /// Look for files added to the wallpapers folder from outside FreePaper and
    /// list them under Downloads.
    pub(crate) fn adopt_downloads(self: &Rc<Self>) {
        let known = self.store.download_paths().unwrap_or_default();
        let io = self.io.clone();
        let fut = self.spawn_io(async move {
            Ok(tokio::task::spawn_blocking(move || new_folder_files(&io.paths.wallpapers, &io.paths.thumbs, &known)).await?)
        });
        let app = self.clone();
        crate::spawn_local(async move {
            let Ok(found) = fut.await else { return };
            if found.is_empty() {
                return;
            }
            for (item, path) in &found {
                if app.store.add_download(item, path).is_ok() {
                    app.state.borrow_mut().downloaded.insert(item.id.clone());
                }
            }
            let showing = app.state.borrow().view == 2;
            if showing {
                app.show_view(2);
            }
        });
    }

    fn library_pick(self: &Rc<Self>, view: i32, collection: i32) {
        if view == 4 {
            self.state.borrow_mut().collection = Some(collection as i64);
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.set_library_open(false);
        }
        self.show_view(view);
    }

    /// Library → "On this computer": Browse, showing only the installed wallpapers.
    fn show_local(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        ui.set_library_open(false);
        let at = self.state.borrow().source_choices.iter().position(|c| *c == Some(crate::sources::SourceKind::Local));
        let Some(at) = at else {
            return self.set_status("“On this computer” is switched off — turn it on in Settings.".to_string());
        };
        if self.state.borrow().view != 0 {
            self.show_view(0);
        }
        ui.set_query_text("".into());
        ui.set_source_index(at as i32);
        self.search();
    }

    /// Re-show the current view if it is the given collection (its contents changed).
    fn reload_collection(self: &Rc<Self>, id: i64) {
        self.refresh_library();
        let showing = {
            let st = self.state.borrow();
            st.view == 4 && st.collection == Some(id)
        };
        if showing {
            self.show_view(4);
        }
    }

    fn collection_create(&self, name: &str) -> Option<i64> {
        let id = match self.store.create_collection(name) {
            Ok(id) => Some(id),
            Err(e) => {
                self.set_status(format!("Couldn't create the collection: {e:#}"));
                None
            }
        };
        self.refresh_library();
        id
    }

    fn collection_rename(self: &Rc<Self>, id: i64, name: &str) {
        if let Err(e) = self.store.rename_collection(id, name) {
            self.set_status(format!("Couldn't rename: {e:#}"));
        }
        self.reload_collection(id);
    }

    fn collection_delete(self: &Rc<Self>, id: i64) {
        if let Err(e) = self.store.delete_collection(id) {
            self.set_status(format!("Couldn't delete: {e:#}"));
            return;
        }
        let (was_rotating, was_showing) = {
            let st = self.state.borrow();
            let auto = &st.config.auto;
            (
                auto.enabled && auto.pool == Pool::Collection && auto.collection_id == Some(id),
                st.view == 4 && st.collection == Some(id),
            )
        };
        if was_rotating {
            self.set_rotation(false, "Rotation switched off — its collection was deleted.");
        }
        self.refresh_library();
        if was_showing {
            self.state.borrow_mut().collection = None;
            self.show_view(1);
        }
    }

    /// "＋ Add files": pictures, GIFs and videos from the person's own disk.
    fn collection_add_files(self: &Rc<Self>) {
        let Some(id) = self.state.borrow().collection else { return };
        let thumbs = self.io.paths.thumbs.clone();
        let fut = self.spawn_io(async move {
            tokio::task::spawn_blocking(move || -> Result<(Vec<Item>, Vec<String>)> {
                let (mut items, mut problems) = (Vec::new(), Vec::new());
                for path in pick_files()? {
                    match item_from_file(&path, &thumbs) {
                        Ok(item) => items.push(item),
                        Err(e) => problems.push(format!("{e:#}")),
                    }
                }
                Ok((items, problems))
            })
            .await?
        });
        let app = self.clone();
        spawn_local(async move {
            match fut.await {
                Ok((items, problems)) => {
                    for item in &items {
                        if let Err(e) = app.store.add_to_collection(id, item) {
                            eprintln!("adding to collection: {e:#}");
                        }
                    }
                    app.reload_collection(id);
                    if let Some(first) = problems.first() {
                        app.set_status(format!("Added {}, skipped {}: {first}", items.len(), problems.len()));
                    } else if !items.is_empty() {
                        app.set_status(format!("Added {} file{}", items.len(), if items.len() == 1 { "" } else { "s" }));
                    }
                }
                Err(e) => app.set_status(format!("Couldn't add files: {e:#}")),
            }
        });
    }

    fn collection_remove_current(self: &Rc<Self>) {
        let (Some(id), Some(item)) = ({
            let st = self.state.borrow();
            (st.collection, st.preview.clone())
        }) else {
            return;
        };
        if let Err(e) = self.store.remove_from_collection(id, &item.id) {
            self.set_status(format!("Couldn't remove: {e:#}"));
        }
        self.close_preview();
        self.reload_collection(id);
    }

    fn collection_move_current(self: &Rc<Self>, delta: i32) {
        let (Some(id), Some(item)) = ({
            let st = self.state.borrow();
            (st.collection, st.preview.clone())
        }) else {
            return;
        };
        if let Err(e) = self.store.move_in_collection(id, &item.id, delta) {
            self.set_status(format!("Couldn't move: {e:#}"));
            return;
        }
        let pos = self.store.collection_items(id).ok().and_then(|v| v.iter().position(|i| i.id == item.id).map(|p| (p + 1, v.len())));
        self.reload_collection(id);
        if let Some((n, of)) = pos {
            self.set_status(format!("Now number {n} of {of} in this collection"));
        }
    }

    // ---- "＋ Collection" pop-up in the preview ----

    fn open_picker(&self) {
        self.refresh_library();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_picker_open(true);
        }
    }

    fn picker_add(self: &Rc<Self>, id: i64) {
        let Some(item) = self.state.borrow().preview.clone() else { return };
        let name = self.store.collections().ok().and_then(|v| v.into_iter().find(|c| c.id == id)).map(|c| c.name);
        match self.store.add_to_collection(id, &item) {
            Ok(()) => self.set_status(format!("Added to “{}”", name.unwrap_or_default())),
            Err(e) => self.set_status(format!("Couldn't add: {e:#}")),
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.set_picker_open(false);
        }
        self.reload_collection(id);
    }

    // ---- rotation ----

    /// The switch in the Library panel. Turning it on always asks which set.
    fn rotation_toggled(self: &Rc<Self>, on: bool) {
        if !on {
            self.set_rotation(false, "Rotation switched off.");
            return;
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let collections = self.store.collections().unwrap_or_default();
        let mut choices = vec![(Pool::Favorites, None), (Pool::Downloads, None)];
        let mut labels: Vec<SharedString> = vec!["Favorites".into(), "Downloads".into()];
        for c in &collections {
            choices.push((Pool::Collection, Some(c.id)));
            labels.push(format!("Collection: {} ({})", c.name, c.count).into());
        }
        let auto = self.state.borrow().config.auto.clone();
        // previous choice preselected
        let idx = choices.iter().position(|&(p, c)| p == auto.pool && (p != Pool::Collection || c == auto.collection_id));
        ui.set_rotation_set_labels(ModelRc::new(VecModel::from(labels)));
        ui.set_rotation_set_index(idx.unwrap_or(0) as i32);
        let hours = auto.interval_minutes.is_multiple_of(60);
        ui.set_rotation_unit_index(hours as i32);
        ui.set_rotation_interval_text(
            (if hours { auto.interval_minutes / 60 } else { auto.interval_minutes }).to_string().into(),
        );
        ui.set_rotation_dialog_error("".into());
        self.state.borrow_mut().rotation_choices = choices;
        ui.set_rotation_dialog_open(true);
    }

    fn rotation_start(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let choice = self.state.borrow().rotation_choices.get(ui.get_rotation_set_index() as usize).copied();
        let Some((pool, collection_id)) = choice else { return };
        let minutes = match parse_interval(&ui.get_rotation_interval_text(), ui.get_rotation_unit_index() == 1) {
            Ok(m) => m,
            Err(e) => {
                ui.set_rotation_dialog_error(format!("{e}").into());
                return;
            }
        };
        let mut auto = self.state.borrow().config.auto.clone();
        auto.pool = pool;
        auto.collection_id = collection_id;
        auto.interval_minutes = minutes;
        match autochange::rotation_set(&self.store, &auto) {
            Ok(set) if set.is_empty() => {
                ui.set_rotation_dialog_error("That set is empty — add some wallpapers to it first.".into());
                return;
            }
            Err(e) => {
                ui.set_rotation_dialog_error(format!("{e:#}").into());
                return;
            }
            Ok(_) => {}
        }
        auto.enabled = true;
        auto.paused = false;
        self.state.borrow_mut().config.auto = auto;
        if let Err(e) = autochange::reset_progress(&self.store) {
            eprintln!("resetting rotation: {e:#}");
        }
        ui.set_rotation_dialog_open(false);
        self.rotation_changed(format!("Rotation on — the first change comes in {}.", interval_label(minutes)));
    }

    /// Switch the Rotation on/off (keeping its set and interval) and say so.
    fn set_rotation(self: &Rc<Self>, on: bool, notice: &str) {
        {
            let mut st = self.state.borrow_mut();
            st.config.auto.enabled = on;
            st.config.auto.paused = false;
            st.pending_keep = None;
        }
        self.rotation_changed(notice.to_string());
    }

    /// Save, bring the background timer in line, refresh the panel and tray.
    fn rotation_changed(self: &Rc<Self>, notice: String) {
        self.save_config();
        self.refresh_library();
        if !notice.is_empty() {
            self.set_status(notice);
        }
        let config = self.state.borrow().config.clone();
        let fut = self.spawn_io(async move {
            tokio::task::spawn_blocking(move || autochange::sync_timer(&config)).await??;
            Ok(())
        });
        let app = self.clone();
        spawn_local(async move {
            if let Err(e) = fut.await {
                app.set_status(format!("Couldn't set up the Rotation timer: {e:#}"));
            }
        });
    }

    /// A wallpaper was applied from the window while the Rotation is on:
    /// a member asks "keep on or switch off"; an outsider switches it off.
    pub fn applied_by_hand(self: &Rc<Self>, item: &Item) {
        let auto = self.state.borrow().config.auto.clone();
        if !auto.enabled {
            return;
        }
        let member = autochange::rotation_set(&self.store, &auto)
            .map(|set| set.iter().any(|i| i.id == item.id))
            .unwrap_or(false);
        if member {
            self.state.borrow_mut().pending_keep = Some(item.id.clone());
            if let Some(ui) = self.ui.upgrade() {
                ui.set_keep_dialog_open(true);
            }
        } else {
            self.set_rotation(false, "Wallpaper set ✓ — Rotation switched off, so this one stays.");
        }
    }

    fn rotation_keep(self: &Rc<Self>, keep: bool) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_keep_dialog_open(false);
        }
        let Some(id) = self.state.borrow_mut().pending_keep.take() else { return };
        if keep {
            if let Err(e) = autochange::mark_shown(&self.store, &id) {
                eprintln!("saving rotation position: {e:#}");
            }
            // restart the timer so this wallpaper gets a full turn
            self.rotation_changed("Rotation stays on and carries on from this wallpaper.".into());
        } else {
            self.set_rotation(false, "Rotation switched off — this wallpaper stays.");
        }
    }

    /// Tray → "Next wallpaper".
    pub fn rotation_next(self: &Rc<Self>) {
        let auto = self.state.borrow().config.auto.clone();
        if !auto.enabled {
            return;
        }
        let item = match autochange::pick_next(&self.store, &auto, plasma::video_plugin_installed()) {
            Ok(item) => item,
            Err(e) => {
                self.set_status(format!("Rotation: {e:#}"));
                return;
            }
        };
        let io = self.io.clone();
        let key = self.state.borrow().config.key(SourceKind::Unsplash);
        let job = item.clone();
        let fut = self.spawn_io(async move { autochange::download_and_apply(&io.http, &io.paths, &job, key, plasma::Shown::default()).await });
        let app = self.clone();
        spawn_local(async move {
            match fut.await {
                Ok(dest) => {
                    let _ = app.store.add_history(&item);
                    if item.local_path().is_none() {
                        app.mark_downloaded(&item, &dest);
                    }
                    app.set_status("Next wallpaper set ✓");
                }
                Err(e) => app.set_status(format!("Couldn't set the next wallpaper: {e:#}")),
            }
        });
    }

    /// Tray → "Pause / Resume Rotation". Survives restarts (it's in the config).
    pub fn rotation_toggle_pause(self: &Rc<Self>) {
        let paused = {
            let mut st = self.state.borrow_mut();
            if !st.config.auto.enabled {
                return;
            }
            st.config.auto.paused = !st.config.auto.paused;
            st.config.auto.paused
        };
        self.rotation_changed(if paused { "Rotation paused." } else { "Rotation resumed." }.to_string());
    }

    // ---- first launch ----

    /// Nothing chosen yet: show every look and let the person pick.
    pub fn offer_theme_choice(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let swatches: Vec<ThemeSwatch> = theme::THEMES
            .iter()
            .map(|t| {
                let l = (t.look)();
                ThemeSwatch {
                    name: t.name.into(),
                    bg: l.bg,
                    surface: l.surface,
                    line: l.line,
                    text: l.text,
                    primary: l.primary,
                    accent: l.accent,
                }
            })
            .collect();
        ui.set_swatches(ModelRc::new(VecModel::from(swatches)));
        ui.set_chooser_open(true);
    }

    fn theme_chosen(&self, index: i32) {
        let Some(ui) = self.ui.upgrade() else { return };
        // closed without choosing → Simple, matching the system's light/dark
        let id = theme::THEMES
            .get(index.max(-1) as usize)
            .filter(|_| index >= 0)
            .map_or(theme::simple_for(ui.get_system_dark()), |t| t.id);
        ui.set_chooser_open(false);
        self.set_theme(id);
    }

    fn start_in_tray_toggled(&self, on: bool) {
        self.state.borrow_mut().config.start_in_tray = on;
        if let Some(ui) = self.ui.upgrade() {
            ui.set_start_in_tray(on);
        }
        self.save_config();
        if let Err(e) = autochange::sync_autostart(on) {
            self.set_status(format!("Couldn't change the login entry: {e:#}"));
        }
    }
}

pub fn wire(ui: &AppWindow, app: &Rc<App>) {
    macro_rules! on {
        ($setter:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
            let $app = app.clone();
            ui.$setter(move |$($arg),*| $body);
        }};
    }
    on!(on_open_library, |a| a.open_library());
    on!(on_library_pick, |a, view, collection| a.library_pick(view, collection));
    on!(on_show_local, |a| a.show_local());
    on!(on_collection_create, |a, name| {
        a.collection_create(&name);
    });
    on!(on_collection_rename, |a, id, name| a.collection_rename(id as i64, &name));
    on!(on_collection_delete, |a, id| a.collection_delete(id as i64));
    on!(on_collection_add_files, |a| a.collection_add_files());
    on!(on_collection_remove_current, |a| a.collection_remove_current());
    on!(on_collection_move_current, |a, delta| a.collection_move_current(delta));
    on!(on_open_picker, |a| a.open_picker());
    on!(on_close_picker, |a| {
        if let Some(ui) = a.ui.upgrade() {
            ui.set_picker_open(false);
        }
    });
    on!(on_picker_add, |a, id| a.picker_add(id as i64));
    on!(on_picker_new, |a, name| {
        if let Some(id) = a.collection_create(&name) {
            a.picker_add(id);
        }
    });
    on!(on_rotation_toggled, |a, on| a.rotation_toggled(on));
    on!(on_rotation_start, |a| a.rotation_start());
    on!(on_rotation_cancel, |a| {
        if let Some(ui) = a.ui.upgrade() {
            ui.set_rotation_dialog_open(false);
        }
    });
    on!(on_rotation_keep, |a, keep| a.rotation_keep(keep));
    on!(on_theme_chosen, |a, index| a.theme_chosen(index));
    on!(on_open_plugin_page, |a| {
        if let Err(e) = crate::open_url(plasma::VIDEO_PLUGIN_URL) {
            a.set_status(format!("Couldn't open browser: {e}"));
        }
    });
    on!(on_start_in_tray_toggled, |a, on| a.start_in_tray_toggled(on));

    ui.set_collections(ModelRc::from(app.collections_model.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_files_become_downloads_once() {
        let dir = std::env::temp_dir().join(format!("freepaper-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        image::RgbImage::new(4, 3).save(dir.join("mine.png")).unwrap();
        image::RgbImage::new(2, 2).save(dir.join("known.png")).unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        std::fs::write(dir.join(".hidden.png"), "x").unwrap();
        std::fs::write(dir.join("clip.gif.mp4"), "x").unwrap();

        let store = crate::store::Store::open(&dir.join("t.db")).unwrap();
        let known = item_from_file(&dir.join("known.png"), &dir).unwrap();
        store.add_download(&known, &dir.join("known.png")).unwrap();

        assert_eq!(adopt_folder_files(&store, &dir, &dir), 1);
        let names: Vec<String> = store.downloads().unwrap().into_iter().map(|i| i.category).collect();
        assert!(names.contains(&"mine.png".to_string()) && names.len() == 2, "{names:?}");
        assert_eq!(adopt_folder_files(&store, &dir, &dir), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn intervals() {
        assert_eq!(parse_interval(" 30 ", false).unwrap(), 30);
        assert_eq!(parse_interval("1.5", true).unwrap(), 90);
        assert_eq!(parse_interval("24", true).unwrap(), 1440);
        assert!(parse_interval("14", false).is_err());
        assert!(parse_interval("25", true).is_err());
        assert!(parse_interval("soon", false).is_err());
        assert_eq!(interval_label(30), "30 minutes");
        assert_eq!(interval_label(60), "1 hour");
        assert_eq!(interval_label(180), "3 hours");
        assert_eq!(interval_label(90), "90 minutes");
    }

    #[test]
    fn files_become_items() {
        let dir = std::env::temp_dir().join(format!("FreePaper-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("a b.png");
        image::RgbImage::new(4, 2).save(&png).unwrap();
        let item = item_from_file(&png, &dir).unwrap();
        assert_eq!((item.width, item.height, item.source.as_str()), (4, 2, "file"));
        assert_eq!(item.local_path(), Some(png.as_path()));
        assert_eq!(item.id, item_from_file(&png, &dir).unwrap().id); // stable across runs
        assert!(!item.is_animated());
        assert!(item_from_file(&dir.join("notes.txt"), &dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
