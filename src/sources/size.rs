//! What size and shape of wallpaper Browse is asked for: a desktop's minimum
//! resolution, or one shaped for a phone or a tablet held upright.

use crate::model::Item;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Device {
    /// any shape
    #[default]
    Desktop,
    Phone,
    Tablet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Size {
    pub device: Device,
    /// width × height
    pub min: Option<(u32, u32)>,
}

const fn size(device: Device, min: Option<(u32, u32)>) -> Size {
    Size { device, min }
}

/// The resolution list in Filters, in order.
pub const SIZES: [(&str, Size); 10] = [
    ("Any resolution", size(Device::Desktop, None)),
    ("≥ 1920×1080", size(Device::Desktop, Some((1920, 1080)))),
    ("≥ 2560×1440", size(Device::Desktop, Some((2560, 1440)))),
    ("≥ 3840×2160", size(Device::Desktop, Some((3840, 2160)))),
    ("Phone, any size", size(Device::Phone, None)),
    ("Phone ≥ 1080×1920", size(Device::Phone, Some((1080, 1920)))),
    ("Phone ≥ 1440×2560", size(Device::Phone, Some((1440, 2560)))),
    ("Tablet, any size", size(Device::Tablet, None)),
    ("Tablet ≥ 1536×2048", size(Device::Tablet, Some((1536, 2048)))),
    ("Tablet ≥ 2048×2732", size(Device::Tablet, Some((2048, 2732)))),
];

impl Size {
    pub fn from_index(i: i32) -> Self {
        usize::try_from(i).ok().and_then(|i| SIZES.get(i)).map(|(_, s)| *s).unwrap_or_default()
    }

    /// Asks for upright wallpapers of one device's shape.
    pub fn tall(self) -> bool {
        self.device != Device::Desktop
    }

    /// "1920x1080", as sites write it.
    pub fn min_text(self) -> Option<String> {
        self.min.map(|(w, h)| format!("{w}x{h}"))
    }

    /// Whether a picture this shape (height ÷ width) suits the device. Phones are
    /// 9:16 up to about 9:22, tablets 3:4 to 10:16; a little either side passes.
    pub fn shape_fits(self, ratio: f32) -> bool {
        match self.device {
            Device::Desktop => true,
            Device::Phone => (1.65..=2.6).contains(&ratio),
            Device::Tablet => (1.28..1.65).contains(&ratio),
        }
    }

    /// Whether a wallpaper belongs in the results, as far as its size is known.
    /// One of unknown shape passes; its thumbnail settles it later.
    pub fn fits(self, item: &Item) -> bool {
        if item.width == 0 || item.height == 0 {
            return item.shape <= 0.0 || self.shape_fits(item.shape);
        }
        self.min.is_none_or(|(w, h)| item.width >= w && item.height >= h)
            && self.shape_fits(item.height as f32 / item.width as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sized(width: u32, height: u32) -> Item {
        Item { width, height, ..Item::default() }
    }

    fn named(label: &str) -> Size {
        SIZES.iter().find(|(l, _)| *l == label).expect("listed").1
    }

    #[test]
    fn desktop_sizes_only_ask_for_pixels() {
        assert_eq!(Size::from_index(0), Size::default());
        assert!(Size::default().fits(&sized(800, 1200)));
        let hd = named("≥ 1920×1080");
        assert!(hd.fits(&sized(1920, 1080)) && hd.fits(&sized(2160, 3840)));
        assert!(!hd.fits(&sized(1919, 1080)));
        assert!(hd.fits(&Item { shape: 1.5, ..Item::default() })); // size unknown
        assert_eq!(Size::from_index(99), Size::default());
        assert_eq!(Size::from_index(-1), Size::default());
    }

    #[test]
    fn phones_and_tablets_ask_for_a_shape() {
        let (phone, tablet) = (named("Phone, any size"), named("Tablet, any size"));
        for (w, h) in [(1080, 1920), (1080, 2400), (1290, 2796), (900, 1600)] {
            assert!(phone.fits(&sized(w, h)) && !tablet.fits(&sized(w, h)), "{w}x{h}");
        }
        for (w, h) in [(1536, 2048), (2048, 2732), (1600, 2560), (2000, 3000)] {
            assert!(tablet.fits(&sized(w, h)) && !phone.fits(&sized(w, h)), "{w}x{h}");
        }
        for (w, h) in [(1920, 1080), (2000, 2000), (2700, 3300), (500, 5000)] {
            assert!(!tablet.fits(&sized(w, h)) && !phone.fits(&sized(w, h)), "{w}x{h}");
        }
        assert!(!named("Phone ≥ 1440×2560").fits(&sized(1080, 1920)));
    }

    #[test]
    fn unknown_shapes_wait_for_the_thumbnail() {
        let phone = named("Phone ≥ 1080×1920");
        assert!(phone.fits(&Item::default()));
        assert!(phone.fits(&Item { shape: 1.8, ..Item::default() }));
        assert!(!phone.fits(&Item { shape: 0.56, ..Item::default() }));
    }
}
