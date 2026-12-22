//! Preview → "Save for phone or tablet…": a copy of a wallpaper cut to that
//! device's screen, kept in its own folder beside the wallpapers, ready to be
//! copied over. The pop-up is the crop pop-up (`crop-save`).

use std::rc::Rc;

use crate::sources::{Device, SourceKind};
use crate::{App, autochange, open_url, packs_view, plasma, spawn_local, upscale};

pub struct Target {
    pub label: &'static str,
    /// folder inside the wallpapers folder; "Phone" or "Tablet"
    folder: &'static str,
    width: u32,
    height: u32,
}

const fn target(label: &'static str, folder: &'static str, width: u32, height: u32) -> Target {
    Target { label, folder, width, height }
}

const PHONE: &str = "Phone";
const TABLET: &str = "Tablet";

pub const TARGETS: [Target; 7] = [
    target("Phone — 1080×2400 (most Android phones)", PHONE, 1080, 2400),
    target("Phone — 1440×3200 (sharper Android phones)", PHONE, 1440, 3200),
    target("Phone — 1290×2796 (recent iPhones)", PHONE, 1290, 2796),
    target("Phone — 1080×1920 (older phones)", PHONE, 1080, 1920),
    target("Tablet — 1600×2560 (most Android tablets)", TABLET, 1600, 2560),
    target("Tablet — 1536×2048 (older iPads)", TABLET, 1536, 2048),
    target("Tablet — 2048×2732 (large iPads)", TABLET, 2048, 2732),
];

/// The file's name says everything that was chosen, so another cut of the same
/// wallpaper never replaces this one. `id` is unique and safe in a file name.
fn copy_name(id: &str, t: &Target, at: f32, turn: u8, enlarge: bool, ai: Option<u8>) -> String {
    let mut name = format!("{id}-{}x{}-p{:03}", t.width, t.height, (at.clamp(0.0, 1.0) * 100.0).round() as u32);
    if turn != 0 {
        name.push_str(&format!("-t{turn}"));
    }
    if enlarge {
        name.push_str("-big");
    }
    if let Some(by) = ai {
        name.push_str(&format!("-ai{by}"));
    }
    name
}

impl App {
    /// Open the pop-up for the wallpaper in the Preview.
    pub(crate) fn device_ask(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (item, looking_for) = {
            let st = self.state.borrow();
            if st.view >= packs_view::VIEW {
                return;
            }
            let Some(item) = st.preview.clone() else { return };
            (item, st.query.as_ref().map(|q| q.size.device).unwrap_or_default())
        };
        let seen = ui.get_preview_thumb().size();
        let Some(shape) =
            self.shape_of_item(&item).or_else(|| (seen.width > 0).then(|| seen.height as f32 / seen.width as f32))
        else {
            ui.set_device_status("The picture is still loading — try again in a moment.".into());
            return;
        };
        self.state.borrow_mut().crop_shape = shape;
        // the size used last, unless Browse is looking for the other device's
        let folder = |i: i32| TARGETS.get(i as usize).map(|t| t.folder);
        let wanted = match looking_for {
            Device::Desktop => folder(ui.get_device_index()),
            Device::Phone => Some(PHONE),
            Device::Tablet => Some(TABLET),
        };
        if folder(ui.get_device_index()) != wanted {
            ui.set_device_index(TARGETS.iter().position(|t| Some(t.folder) == wanted).unwrap_or(0) as i32);
        }
        ui.set_crop_save(true);
        ui.set_crop_shape(shape);
        ui.set_crop_width(item.width as i32);
        ui.set_crop_height(item.height as i32);
        ui.set_crop_at(0.5);
        ui.set_crop_turn(0);
        ui.set_crop_upscale(false);
        ui.set_crop_whole(false);
        ui.set_crop_tab(0);
        ui.set_ai_on(false);
        ui.set_ai_status("".into());
        ui.set_ai_installed(upscale::find(&self.data_dir()).is_some());
        self.device_chosen(ui.get_device_index());
        ui.set_crop_open(true);
    }

    pub(crate) fn device_chosen(&self, index: i32) {
        let (Some(ui), Some(t)) = (self.ui.upgrade(), TARGETS.get(index as usize)) else { return };
        ui.set_crop_screen(t.height as f32 / t.width as f32);
        ui.set_device_width(t.width as i32);
        ui.set_device_height(t.height as i32);
        ui.set_device_tablet(t.folder == TABLET);
    }

    /// The pop-up was answered: make the copy.
    pub(crate) fn device_save(self: &Rc<Self>, at: f32, turn: i32, enlarge: bool, ai: bool, four: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let Some(t) = TARGETS.get(ui.get_device_index() as usize) else { return };
        let (item, key) = {
            let st = self.state.borrow();
            let Some(item) = st.preview.clone() else { return };
            (item, st.config.key(SourceKind::Unsplash))
        };
        if ui.get_device_saving() {
            return;
        }
        let size = (t.width, t.height);
        let turn = turn.rem_euclid(4) as u8;
        let ai = ai
            .then(|| upscale::find(&self.data_dir()))
            .flatten()
            .map(|engine| plasma::Ai { engine, by: if four { 4 } else { 2 }, screen: Some(size) });
        let name = copy_name(&item.id, t, at, turn, enlarge, ai.as_ref().map(|a| a.by));
        let shown = plasma::Shown {
            framing: plasma::Framing::Crop { at, screen: t.height as f32 / t.width as f32 },
            turn,
            upscale: enlarge.then_some(size),
            ai,
            exact: Some(size),
        };
        ui.set_device_saving(true);
        ui.set_device_saved(false);
        ui.set_device_status(if item.is_animated() { "Remaking a video takes a moment…" } else { "" }.into());

        let (io, id) = (self.io.clone(), item.id.clone());
        let fut = self.spawn_io(async move {
            let made = autochange::save_copy(&io.http, &io.paths, &item, key, shown, t.folder, &name).await?;
            // a small wallpaper gives a smaller copy; say what it is
            let real = image::image_dimensions(&made).ok();
            Ok((made, real))
        });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            let Some(ui) = app.ui.upgrade() else { return };
            ui.set_device_saving(false);
            if let Ok((path, _)) = &result {
                app.state.borrow_mut().copy_folder = path.parent().map(Into::into);
            }
            let said = match &result {
                Ok((path, real)) => {
                    let size = real.map(|(w, h)| format!(" ({w}×{h})")).unwrap_or_default();
                    format!("Saved for your {}{size} ✓  {}", t.folder.to_lowercase(), path.display())
                }
                Err(e) => format!("Couldn't save the copy: {e:#}"),
            };
            app.set_status(said.clone());
            // another wallpaper may be open by now
            if app.state.borrow().preview.as_ref().is_some_and(|p| p.id == id) {
                ui.set_device_status(said.into());
                ui.set_device_saved(result.is_ok());
            }
        });
    }

    pub(crate) fn device_open_folder(&self) {
        let Some(folder) = self.state.borrow().copy_folder.clone() else { return };
        if let Err(e) = open_url(&folder.to_string_lossy()) {
            self.set_status(format!("Couldn't open the folder: {e:#}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_target_is_upright_and_the_shape_browse_looks_for() {
        for t in &TARGETS {
            let ratio = t.height as f32 / t.width as f32;
            let device = if t.folder == PHONE { Device::Phone } else { Device::Tablet };
            assert!(crate::sources::Size { device, min: None }.shape_fits(ratio), "{}", t.label);
            assert!(t.label.contains(&format!("{}×{}", t.width, t.height)) && t.label.starts_with(t.folder));
        }
    }

    #[test]
    fn different_cuts_get_different_names() {
        let t = &TARGETS[0];
        assert_eq!(copy_name("wallhaven-ab12", t, 0.5, 0, false, None), "wallhaven-ab12-1080x2400-p050");
        assert_eq!(copy_name("wallhaven-ab12", t, 0.0, 1, true, Some(2)), "wallhaven-ab12-1080x2400-p000-t1-big-ai2");
    }
}
