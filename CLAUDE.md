# FreePaper

A Wallpaper Engine–style app for Linux that browses wallpaper websites, downloads, and applies them — including animated ones.

## Target system
- Fedora, KDE Plasma 6 on Wayland, HiDPI laptop (1.6× scale, 120 Hz)
- Apply wallpapers via Plasma scripting over D-Bus (`org.kde.plasmashell /PlasmaShell org.kde.PlasmaShell.evaluateScript`). Done from Rust with `zbus`; for manual testing the CLI is **`qdbus-qt6`** on Fedora (plain `qdbus` doesn't exist).

## Stack
Rust + Slint (chosen over Python for responsiveness).
- UI: Slint 1.19, `fluent` style, winit backend + **Skia** renderer (benchmarked: femtovg dropped to ~80 fps while scrolling, Skia holds ~110–120) — `ui/app.slint`
- Async: tokio runtime for network, disk, decoding (`spawn_blocking`) and D-Bus; the UI thread awaits results via `slint::spawn_local`. **Never do I/O or image decoding on the UI thread.**
- Browse kinds (Filters, `media-index`): 0 Pictures, 1 Videos & GIFs, 2 Everything. `source_asks` turns the kind into one `Cursor` per (source, `videos`) — Everything asks a source with both kinds twice and the person's own sources once (`Query::everything`), and keeps ≤ `MIXED_ANIMATED_MAX` (10) animated items per page per source so pictures stay the bulk. `FREEPAPER_KIND=1|2` starts on a kind (dev aid)
- Source lists (Filters dropdown, Settings) come from `SourceKind::listed()`: by name, then "On this computer", then "My sources"; the person's own sources are kept sorted by name (`sync_custom_rows`)
- Browse results are mixed: pages from different sources are held up to `MIX_WINDOW` (0.9 s) and merged with `mix_evenly`, so the grid isn't one block per site
- Duplicates in Browse: each thumbnail gets a 64-bit difference hash in the decode thread (`imaging::fingerprint`); `apply_thumb` keeps one tile per picture (`same_picture`: ≤3 differing bits, flat pictures never match), the one with more pixels, and the status line says how many were hidden. Animated items and the other lists are left alone
- The grid is column-packed, not rows: every tile keeps its picture's shape (`tile_ratio`: height ÷ width from `Item` size, else `Item::shape`, else learned from the decoded thumbnail, else 16:9; clamped 0.42–2.0) and goes under the shortest column (`pack_columns`). Rust owns the positions — `Tile {ratio, col, above, top}` — and `App::sync_layout` must run after tiles are added/removed or the column count changes (`grid-cols-changed`); it also sets `grid-count`/`grid-top` for the scroll height. Sources that crop thumbnails are asked for a tall one for tall pictures (Wallhaven `thumbs.original`, `sources::thumb_box` for Pexels/Unsplash)
- Preview and the hover Peek play GIFs and videos: the still shows first, then `imaging::motion_frames` (ffmpeg → PPM pipe; first 5 s, 12 fps, ≤720 px wide; reads a remote file directly so only those seconds are fetched, or the local/downloaded file) and `App::play_motion` loops the frames with `motion_timer`; one set of frames at a time (`motion_in_peek` says where they play); `stop_motion` on close/replace/hover end. Grid tiles stay still pictures
- GIF thumbnails: only the first `GIF_START` (384 KB) is fetched (`net::download_start`, cached as `<id>.start.gif`) since a tile shows the first frame; the whole file is fetched only if that doesn't decode
- Thumbnails reach the grid via a drip queue (a few per frame) — avoids texture-upload bursts. Tile overlays use `visible: opacity > 0.01` so transparent overlays aren't drawn.
- `reqwest` 0.13 (no `query`/`form` features — build URLs with `Url::parse_with_params`), `zbus` 5 (v6 changed runtime model), `rusqlite` (bundled), `image`, `regex`

## Layout
- `src/main.rs` — `App` controller: UI state, callbacks, per-source paging cursors, generation counters that drop stale results; `--next` runs headless
- `src/sources/` — one adapter per site → normalised `model::Item`s; `SourceKind` enum lists them (add a variant + adapter to add a site)
  - keyless: `wallhaven`, `wallpaperscraft` (scraped tag pages; robots.txt disallows /search; 1 s crawl delay), `bing`
  - `local.rs` — `SourceKind::Local` ("On this computer"): installed wallpapers in `~/.local/share/wallpapers`, `/usr{,/local}/share/{wallpapers,backgrounds}` (package folders with `metadata.json` + `contents/images{,_dark}`, and loose pictures; symlinked duplicates dropped). No network. Stills (640 px grid, ≤1920 px peek) are made once with ffmpeg into the thumbs cache because the files are 5K PNG or JPEG XL; the preview shows the peek still for `.jxl`/`.avif` (the `image` crate can't decode them); applied in place, never copied
  - `sites.rs` — keyless, scraped, 1 request/s per site: `wallhere` (search pages; full = the `!d` display image, ≤1600 px — the original is behind the site's captcha download, don't work around it), `wallpapersafari` (robots.txt disallows /search and /download: `/{slug}-wallpaper/` tag page, which the site redirects to its closest page; full file on `cdn.`, medium on `mcdn.`), `wallpapercave` (disallows /search, /w/, /download: `/{slug}-wallpapers` album page; the page's own `/wp/*.jpg` is both thumb and full, ~1 MB each; the site answers 429 after ~12–20 pictures a minute, so `CAVE_MAX` = 8 per search and `image_turn` spaces their thumbnails 4 s apart)
  - `fandom.rs` — fan art by series/character, keyless: `safebooru` (Gelbooru JSON API; SFW site), `konachan` + `yandere` (Moebooru `post.json`; `rating:safe` unless NSFW is on; full = `jpeg_url`), `deviantart` (public RSS search feed on `backend.deviantart.com`; ~1200 px `media:content` only — don't rewrite the image URL for a bigger size), `moewalls` (animated-only, scraped `?s=` listing; robots.txt disallows `/download*`, so full = the 720p `preview/{year}/{name}-preview.webm`). Search words become one underscore tag for the boorus. To keep them from crowding out the general sites they answer only non-empty searches (not MoeWalls) and return ≤16 per page
  - `live.rs` — animated-only, scraped, keyless: `motionbgs` (robots.txt allows all but /ajax, /admin, /a2; `/search?q=` forwards to a tag page whose address is kept in `Page::cursor` for paging; full = the site's own `/dl/{hd|4k}/{id}/` link, written with a `#.mp4` fragment because it has no file name — `url_ext` reads that), `desktophut` (/download/ disallowed → full = the page's 540p `previews/{slug}-player.mp4`), `wallpaperwaifu` (same software as MoeWalls → 720p `preview/{year}/{name}-preview.webm`)
  - API key: `unsplash` (must ping `download_location` on download), `pexels`, `pixabay` (free API max 1280px)
  - `gifs.rs` — animated-only sources, answered only when `Query::videos`: `giphy`, `tenor` (API keys; mp4 preferred over gif), `wallsflow` (scraped category listings, search word = category slug; robots.txt disallows search and the download endpoint; 1 s crawl delay; unknown category redirects home → empty)
  - `custom.rs` — `SourceKind::Custom` ("My sources") fans out over `config.custom_sources` (`CustomSource {name, url, key, api}`; placeholders `{query}` `{page}` `{key}`; key without `{key}` → `Authorization` header). JSON replies: `from_json` finds the list with the most media and picks full/thumb by field names. Web pages: `from_html` (linked images, `<video poster>`, `<img>`/srcset), read only if robots.txt allows; items from listing pages carry `Item::resolve_full` and `with_full` looks up the big picture on the detail page (marked main image, else og:image) when opened/downloaded — for a GIF/video item `find_moving` takes the page's `og:video`, else its GIF, never a still. A page that is mostly GIFs/videos shows them in both Browse kinds (`for_mode`); pages built by scripts (Gifer, Imgur) give nothing. `FREEPAPER_PROBE=<address> cargo test live_probe -- --ignored --nocapture` prints what an address would show. Form + list: `src/custom_view.rs`
  - `reddit` — per-user OAuth "installed app" flow, redirect `http://127.0.0.1:65010/callback`, refresh token in config
- UI themes: `src/theme.rs` table of `Look` structs pushed into the Slint `Theme` global (colors, fonts, radius, texture index 0–4 → `ui/{paper,metal,stars,grunge,grid}`); Fluent `Palette.color-scheme` follows `Theme.dark`. Generic art-style names only — no franchise names/assets. Custom `PaperButton`/`PaperSwitch`/`PaperCheck`. Hover peek = medium image (`Item::preview_url`) revealed with a circular "water drop" clip
- NSFW: opt-in `show_nsfw` in config → `Query::nsfw`; Wallhaven purity 110 without key / 111 with key, Reddit `over_18` posts, Pixabay `safesearch=false`, Unsplash search `content_filter` high → low, WallHere `NSFW=on` (it must be sent `NSFW=off` otherwise — the site's default includes NSFW), Giphy rating r / Tenor contentfilter low
- `src/config.rs` — `~/.config/FreePaper/config.json` (0600): enabled sources, API keys, Reddit login, Rotation (key `auto`), theme, start-in-tray
- `src/autochange.rs` — the Rotation (see `docs/adr/0001`): `pick_next` (Collections in order, Favorites/Downloads random without repeats, progress in the store's `state` table), download + apply; systemd user timer `FreePaper-autochange.timer` running `FreePaper --next` only while Rotation is on and not paused; self-installed `.desktop` entry + icon (taskbar logo) and the autostart entry
- `src/library.rs` — Library logic (the Library is a dropdown under its top-bar button; its "On this computer" row = Browse filtered to `SourceKind::Local`, not a side panel; the logo is the home button → Browse, top): Collections (incl. files from disk via kdialog/zenity, ffmpeg stills), Rotation pop-ups and rules, tray actions, first-launch theme chooser
- `src/sources/videos.rs` — Pexels/Pixabay video wallpapers (`Query::videos`); `src/plasma.rs` applies videos/GIFs through the Smart Video Wallpaper Reborn plugin (`VideoUrls` JSON; also writes `MuteMode` 5 = always muted on every apply), GIF → mp4 via ffmpeg
- Packs (view 5, Library → Desktop packs): `src/packs.rs` — OCS catalogue (`api.kde-look.org`), kinds per desktop (`XDG_CURRENT_DESKTOP`: KDE → colours/Plasma style/icons/cursors; GNOME → GTK/Shell/icons/cursors, untested), archive checks (`check_entries`, `scrub`), install under the home dir only, apply via `plasma-apply-*` / `gsettings`, previous value kept in the store's `state` table (`pack.prev.<kind>`) for Undo. Global Themes (KDE only, category 722, `PackKind::GlobalTheme`, `runs_code()`) can carry code nobody checks: the Preview shows a red warning and Install stays off until the person ticks "I understand" (`pack-risky` / `pack-risk-ok`, enforced again in `pack_install`); applied with `plasma-apply-lookandfeel -a` and never `--resetLayout`. Widgets stay excluded. `src/packs_view.rs` — the view's controller. `FREEPAPER_DRY_RUN` also stops pack applies
- Tray: Slint `SystemTrayIcon` (`Tray` in `ui/app.slint`), only when `org.kde.StatusNotifierWatcher` exists; single instance via `$XDG_RUNTIME_DIR/FreePaper.sock` (`FREEPAPER_SECOND_INSTANCE=1` bypasses it for dev)
- Vocabulary is in `GLOSSARY.md` (Source, Browse, Library, Collection, Rotation, Peek, Preview…) — use those words in UI text
- **Testing caution:** sandboxing with `XDG_*_HOME` does NOT isolate Plasma — `--next` or Apply in a sandbox still changes the real desktop wallpaper. Always set `FREEPAPER_DRY_RUN=1` when testing anything that applies (it prints the Plasma script instead of sending it)
- `src/plasma.rs` — apply wallpaper via D-Bus; `src/store.rs` — SQLite favorites/history/downloads (`~/.local/share/FreePaper/FreePaper.db`)
- Files put into the wallpapers folder by hand are adopted into Downloads (`library::new_folder_files`; on startup, when Downloads opens, and before a Downloads Rotation step)
- Disk: thumbs/previews cache in `~/.cache/FreePaper/`, downloaded/applied wallpapers in `~/Pictures/FreePaper/`

## Sites deliberately not added
- 4kwallpapers.com — Cloudflare bot challenge (don't bypass)
- Backdrops — mobile app, no public API (private app API only)
- Alpha Coders / Wallpaper Abyss — Cloudflare bot challenge on every page; its old API is gone
- MyLiveWallpapers — bot-check redirect
- Zerochan — its JSON feed requires the person's Zerochan username in the User-Agent and a 10 s crawl delay; not wired up
- Klipy — its integration rules forbid keeping copies of its media, mixing it with other providers in one grid, and reordering results; FreePaper does all three
- Mixkit — terms forbid collecting its items into another library and using scripts on the site
- LiveWallpapers4Free — pages only play a 480p clip; the real files sit behind its download flow
- Videvo — security filter blocks programs
- Zedge — wallpaper pages are empty shells filled by its private app API; much of the content is paid
- Reddit without login — JSON/RSS return 403/429 to unauthenticated clients

## Commands
- `cargo run --release` (use release to judge smoothness)
- `cargo test` — unit tests; `cargo test -- --ignored --nocapture` also hits live sites + a read-only plasmashell D-Bus call
- Scroll benchmark (`FREEPAPER_BENCH=<words>` benchmarks a search for those words; failed thumbnails print as `thumbnail <id>: …`): `FREEPAPER_BENCH=1 SLINT_DEBUG_PERFORMANCE=refresh_full_speed,console ./target/release/FreePaper` (auto-scrolls; prints FPS)
- `FreePaper --apply <file>` — set a picture, GIF or video file as the wallpaper and exit
- `FreePaper --next` — apply the next Rotation wallpaper headless; `FreePaper --tray` — start hidden in the tray

## Next
- Animated: the plugin (v2.17.0) is installed on the dev machine and plays an mp4 set by our script; applying from inside the app by clicking is still untried. GIFs slower than 30 fps get blended in-between frames up to 60 fps (`plasma::gif_filters`, ffmpeg `minterpolate` blend mode; motion-estimation mode was tried and takes ~20 min per GIF). GIFs are converted with libx264 → libopenh264 → libvpx-vp9 (asked for by name; ffmpeg's default for .mp4 here is mpeg4, which VAAPI can't decode). Battery-aware pause is left to the plugin's own setting
- Own sources: a link ending in an image extension is trusted to be the file (MediaWiki `File:x.jpg` pages break this); no per-source on/off switch, only Remove
- Packs: a Global Theme only names its colours/icons/cursors — pieces not installed are not fetched (KDE falls back); GNOME side untested; no list of installed packs or variant chooser yet
- Wallpaper Engine files: import from a folder the person chooses (never Steam lookups); parked until such files exist
- Sync between devices (parked)
- Fullscreen detection (KWin script on Wayland)
- Store secrets in KWallet/Secret Service instead of the config file
