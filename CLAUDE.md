# FreePaper

A Wallpaper Engine–style app for Linux that browses wallpaper websites, downloads, and applies them — including animated ones.

## Target system
- Fedora, KDE Plasma 6 on Wayland, HiDPI laptop (1.6× scale, 120 Hz)
- Apply wallpapers via Plasma scripting over D-Bus (`org.kde.plasmashell /PlasmaShell org.kde.PlasmaShell.evaluateScript`). Done from Rust with `zbus`; for manual testing the CLI is **`qdbus-qt6`** on Fedora (plain `qdbus` doesn't exist).

## Stack
Rust + Slint (chosen over Python for responsiveness).
- UI: Slint 1.19, `fluent` style, winit backend + **Skia** renderer (benchmarked: femtovg dropped to ~80 fps while scrolling, Skia holds ~110–120) — `ui/app.slint`
- Async: tokio runtime for network, disk, decoding (`spawn_blocking`) and D-Bus; the UI thread awaits results via `slint::spawn_local`. **Never do I/O or image decoding on the UI thread.**
- Thumbnails reach the grid via a drip queue (a few per frame) — avoids texture-upload bursts. Tile overlays use `visible: opacity > 0.01` so transparent overlays aren't drawn.
- `reqwest` 0.13 (no `query`/`form` features — build URLs with `Url::parse_with_params`), `zbus` 5 (v6 changed runtime model), `rusqlite` (bundled), `image`, `regex`

## Layout
- `src/main.rs` — `App` controller: UI state, callbacks, per-source paging cursors, generation counters that drop stale results; `--next` runs headless
- `src/sources/` — one adapter per site → normalised `model::Item`s; `SourceKind` enum lists them (add a variant + adapter to add a site)
  - keyless: `wallhaven`, `wallpaperscraft` (scraped tag pages; robots.txt disallows /search; 1 s crawl delay), `bing`
  - API key: `unsplash` (must ping `download_location` on download), `pexels`, `pixabay` (free API max 1280px)
  - `reddit` — per-user OAuth "installed app" flow, redirect `http://127.0.0.1:65010/callback`, refresh token in config
- UI themes: `src/theme.rs` table of `Look` structs pushed into the Slint `Theme` global (colors, fonts, radius, texture index 0–4 → `ui/{paper,metal,stars,grunge,grid}`); Fluent `Palette.color-scheme` follows `Theme.dark`. Generic art-style names only — no franchise names/assets. Custom `PaperButton`/`PaperSwitch`/`PaperCheck`. Hover peek = medium image (`Item::preview_url`) revealed with a circular "water drop" clip
- NSFW: opt-in `show_nsfw` in config → `Query::nsfw`; Wallhaven purity 110 without key / 111 with key, Reddit `over_18` posts; auto-change always SFW
- `src/config.rs` — `~/.config/FreePaper/config.json` (0600): enabled sites, API keys, Reddit login, auto-change
- `src/autochange.rs` — pick + download + apply; installs/removes systemd user timer `FreePaper-autochange.timer` running `FreePaper --next`
- `src/plasma.rs` — apply wallpaper via D-Bus; `src/store.rs` — SQLite favorites/history/downloads (`~/.local/share/FreePaper/FreePaper.db`)
- Disk: thumbs/previews cache in `~/.cache/FreePaper/`, downloaded/applied wallpapers in `~/Pictures/FreePaper/`

## Sites deliberately not added
- 4kwallpapers.com — Cloudflare bot challenge (don't bypass)
- Backdrops — mobile app, no public API (private app API only)
- Reddit without login — JSON/RSS return 403/429 to unauthenticated clients

## Commands
- `cargo run --release` (use release to judge smoothness)
- `cargo test` — unit tests; `cargo test -- --ignored --nocapture` also hits live sites + a read-only plasmashell D-Bus call
- Scroll benchmark: `FREEPAPER_BENCH=1 SLINT_DEBUG_PERFORMANCE=refresh_full_speed,console ./target/release/FreePaper` (auto-scrolls; prints FPS)
- `FreePaper --next` — apply the next auto-change wallpaper headless

## Next
- Animated wallpapers: needs a video wallpaper plugin (none installed yet — e.g. Smart Video Wallpaper Reborn); GIF → mp4/webm via ffmpeg (system ffmpeg has libx264/libvpx-vp9/libsvtav1/VAAPI); Pexels/Pixabay have video APIs
- Battery-aware pause (UPower; battery is `BAT1`), fullscreen detection (KWin script on Wayland)
- System tray (Slint `system-tray` feature), `.desktop` file for a proper app icon/id
- Store secrets in KWallet/Secret Service instead of the config file
