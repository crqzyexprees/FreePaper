# Phone and tablet wallpapers — plan

**Spec:** ../specs/2026-12-21-phone-tablet-sizes-design.md

- [x] **1. Sizes** — `src/sources/size.rs`: `Device`, `Size {device, min}`, `SIZES` (labels + sizes, pushed to the UI), `Size::shape_fits(ratio)`, `Size::fits(&Item)` (unknown shape passes). `Query::size` replaces `min_resolution`; `on_page` filters with `fits`.
- [x] **2. Sources** — Wallhaven `ratios`, Pexels/Unsplash/Pixabay orientation, WallpapersCraft and Bing phone files (nothing for tablets), WallHere `direction=vertical`, WallpaperSafari portrait only, Wallpaper Cave filtered before its limit of 8, Safebooru/Konachan/yande.re/DeviantArt keep tall art.
- [x] **3. Thumbnail check** — `place_thumb` drops a tile whose learned shape doesn't fit; the grid refills a limited number of times.
- [x] **4. Saving** — `plasma::save_shaped`, sharing the cutting code with `shaped_file` but never its folder; exact device size when the part is big enough or enlarging is on.
- [x] **5. Pop-up** — "Save for phone…" in the Preview; `src/device.rs` controller.
- [x] **6. Docs** — CLAUDE.md, README.md.

**Review focus:** the desktop's cut-out survives a save; a small part isn't silently stretched; files of the same name from different folders don't collide; wide-only sources don't page forever; items of unknown size.
