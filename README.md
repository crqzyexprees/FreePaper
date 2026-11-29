# FreePaper

Browse wallpaper sites, download wallpapers, and apply them to your KDE Plasma desktop in one click, or let FreePaper change them automatically.

Written in Rust with [Slint](https://slint.dev) (GPU-rendered via Skia). Network, disk and image decoding all run off the UI thread, so scrolling stays smooth (~110–120 fps on a 120 Hz display while new pages stream in).

## Features

- **One search across many sites:**

  | Site | Needs |
  |---|---|
  | Wallhaven | nothing |
  | WallpapersCraft | nothing (pre-sized to your resolution; single-tag search) |
  | Bing daily | nothing (photo of the day, last ~2 weeks) |
  | Unsplash | free API key |
  | Pexels | free API key |
  | Pixabay | free API key (free tier: max 1280 px) |
  | Reddit | your own Reddit login (see below) |

- Pick which sites to use, and add API keys in **⚙ Settings**. Keys are stored only on your device.
- A thumbnail grid with infinite scroll, sorting, a minimum-resolution filter, and Wallhaven categories.
- **Preview:** shows the thumbnail instantly, then cross-fades to the full image. Press Enter to set it as the wallpaper, F to favorite it, D to download it, Esc to close.
- **Download** wallpapers to `~/Pictures/FreePaper/`, with Favorites, Downloads and History tabs.
- **Auto-change:** changes the wallpaper every 15 minutes to once a day, picking from your favorites, your downloads, or new wallpapers from your selected sites. It runs as a systemd user timer (`FreePaper --next`), so it keeps working when FreePaper is closed.
- Sets the wallpaper on every monitor through Plasma's D-Bus scripting API, which works on Wayland.

## Install

Download `FreePaper-x86_64.AppImage` from [Releases](../../releases), then:

```sh
chmod +x FreePaper-x86_64.AppImage
./FreePaper-x86_64.AppImage
```

Requires KDE Plasma 6.

## Reddit setup (per person, per device)

FreePaper uses your own Reddit account through OAuth. It never sees your password, and it does not need Reddit Premium.

1. At <https://www.reddit.com/prefs/apps>, create an app of type **installed app**. Set its redirect URI to `http://127.0.0.1:65010/callback`.
2. In FreePaper, open **⚙ Settings → Reddit**, paste the app's client ID, and choose your subreddits.
3. Click **Log in with Reddit** and approve in your browser.

Note: Reddit may manually review new app registrations, so step 1 can take a few days.

## Build from source

```sh
# Fedora: sudo dnf install fontconfig-devel freetype-devel libxkbcommon-devel
cargo run --release
cargo test                          # unit tests
cargo test -- --ignored --nocapture # also hits live sites + plasmashell (read-only)
```

Build an AppImage (needs [appimagetool](https://github.com/AppImage/appimagetool)):

```sh
APPIMAGETOOL=/path/to/appimagetool packaging/build-appimage.sh   # → dist/FreePaper-x86_64.AppImage
```

The AppImage runs on distros with the same or newer glibc as the build machine. The **AppImage** GitHub workflow builds on Ubuntu 22.04 for wide compatibility. Start it from the Actions tab, or push a tag like `v0.1.0` to attach the AppImage to a release.

## Where things live

| What | Where |
|---|---|
| Settings, API keys, Reddit token (mode 0600) | `~/.config/FreePaper/config.json` |
| Favorites, history, downloads index | `~/.local/share/FreePaper/FreePaper.db` |
| Thumbnail and preview cache (safe to delete) | `~/.cache/FreePaper/` |
| Downloaded / applied wallpapers | `~/Pictures/FreePaper/` |
