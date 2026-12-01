//! The "My setups" view (view 6): save the desktop as it is, look at saved
//! Setups, bring one back, delete one.

use std::path::PathBuf;
use std::rc::Rc;

use slint::ModelRc;

use crate::setups::{self, Setup};
use crate::{App, AppWindow, ListKind, spawn_local};

pub const VIEW: i32 = 6;

impl App {
    pub(crate) fn setups_root(&self) -> PathBuf {
        self.io.paths.db.parent().unwrap_or(&self.io.paths.previews).join("setups")
    }

    /// The Setup shown in the open Preview.
    pub(crate) fn preview_setup(&self) -> Option<Setup> {
        let id = self.state.borrow().preview.as_ref()?.id.strip_prefix("setup-")?.to_string();
        setups::list(&self.setups_root()).into_iter().find(|s| s.id == id)
    }

    /// Show the saved Setups.
    pub(crate) fn setups_reload(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let root = self.setups_root();
        let items: Vec<_> = setups::list(&root).iter().map(|s| s.item(&root)).collect();
        let count = items.len();
        let generation = {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            let generation = st.other.fill(items.clone(), &st.favorites);
            ui.set_tiles(ModelRc::from(st.other.model.clone()));
            generation
        };
        ui.set_view_title("My setups".into());
        ui.set_current_collection(-1);
        ui.set_empty_text(
            "No setups saved yet — get your desktop the way you like it, give it a name above and press “Save my setup”.".into(),
        );
        self.sync_layout();
        ui.set_scroll_y(0.0);
        self.set_status(match count {
            0 => String::new(),
            1 => "1 setup".to_string(),
            n => format!("{n} setups"),
        });
        self.sync_busy();
        self.load_thumbs(ListKind::Other, items, generation);
    }

    /// Record the desktop as it is now under the name typed in.
    fn setup_save(self: &Rc<Self>, name: &str) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return self.set_status("Give the setup a name first.".to_string());
        }
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.get_setup_busy() {
            return;
        }
        ui.set_setup_busy(true);
        self.set_status("Saving your setup — the desktop is shown for a moment to take its picture…".to_string());
        let root = self.setups_root();
        // a dry run leaves the windows where they are
        let clear = std::env::var_os(crate::plasma::DRY_RUN_ENV).is_none();
        let job_name = name.clone();
        let fut = self.spawn_io(async move { setups::capture(&root, &setups::new_id(), &job_name, clear).await });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            let Some(ui) = app.ui.upgrade() else { return };
            ui.set_setup_busy(false);
            match result {
                Ok(setup) => {
                    ui.set_setup_name("".into());
                    if app.state.borrow().view == VIEW {
                        app.setups_reload();
                    }
                    app.set_status(format!("Saved “{}” ✓  {}", setup.name, setup.summary()));
                }
                Err(e) => app.set_status(format!("Couldn't save the setup: {e:#}")),
            }
        });
    }

    /// Bring back the Setup in the Preview. The desktop as it is now is saved
    /// first as “Previous desktop”, so there is always a way back.
    pub(crate) fn setup_apply(self: &Rc<Self>) {
        let Some(setup) = self.preview_setup() else { return };
        // a Setup from a file was laid out by someone else: the person has to say yes
        if setup.imported && !self.ui.upgrade().is_some_and(|ui| ui.get_pack_risk_ok()) {
            return self.set_status("Tick “I understand” first — this setup came from a file.".to_string());
        }
        {
            let mut st = self.state.borrow_mut();
            if st.applying {
                return;
            }
            st.applying = true;
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.set_applying(true);
        }
        self.set_status(format!("Applying “{}” — panels come back in a few seconds…", setup.name));
        let root = self.setups_root();
        let target = setup.clone();
        let fut = self.spawn_io(async move {
            // keep what is on screen now; replaces the last such copy once it is safely written
            let keep = format!("{}-new", setups::PREVIOUS);
            let _ = tokio::fs::remove_dir_all(root.join(&keep)).await;
            setups::capture(&root, &keep, "Previous desktop", false).await?;
            let problems = setups::apply(&root, &target).await?;
            if target.id != setups::PREVIOUS {
                let _ = tokio::fs::remove_dir_all(root.join(setups::PREVIOUS)).await;
                tokio::fs::rename(root.join(&keep), root.join(setups::PREVIOUS)).await?;
                // the folder name is its id
                let file = root.join(setups::PREVIOUS).join("setup.json");
                if let Ok(mut saved) = serde_json::from_slice::<Setup>(&tokio::fs::read(&file).await?) {
                    saved.id = setups::PREVIOUS.to_string();
                    tokio::fs::write(&file, serde_json::to_vec_pretty(&saved)?).await?;
                }
            } else {
                // went back to the previous desktop: that copy has done its job
                let _ = tokio::fs::remove_dir_all(root.join(&keep)).await;
            }
            Ok(problems)
        });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            app.state.borrow_mut().applying = false;
            if let Some(ui) = app.ui.upgrade() {
                ui.set_applying(false);
            }
            match result {
                Ok(problems) if problems.is_empty() => {
                    app.set_status(format!("“{}” is back ✓  What you had is saved as “Previous desktop”.", setup.name))
                }
                Ok(problems) => app.set_status(format!("“{}” applied, except: {}", setup.name, problems.join("; "))),
                Err(e) => app.set_status(format!("Couldn't apply the setup: {e:#}")),
            }
            if app.state.borrow().view == VIEW {
                app.close_preview();
                app.setups_reload();
            }
        });
    }

    /// Delete the Setup in the Preview (its saved files only, never the desktop).
    fn setup_delete(self: &Rc<Self>) {
        let Some(setup) = self.preview_setup() else { return };
        match setups::delete(&self.setups_root(), &setup.id) {
            Ok(()) => {
                self.close_preview();
                self.setups_reload();
                self.set_status(format!("Deleted the setup “{}”.", setup.name));
            }
            Err(e) => self.set_status(format!("Couldn't delete it: {e:#}")),
        }
    }
}

pub fn wire(ui: &AppWindow, app: &Rc<App>) {
    ui.set_setups_available(crate::packs::desktop() == Some(crate::packs::Desktop::Kde));
    let a = app.clone();
    ui.on_setup_save(move |name| a.setup_save(&name));
    let a = app.clone();
    ui.on_setup_delete(move || a.setup_delete());
}
