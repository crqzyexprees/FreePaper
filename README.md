<p align="center"><img src="ui/logo.png" width="140" alt="FreePaper logo"></p>

# FreePaper

Browse wallpaper sources, download wallpapers, and apply them to your KDE Plasma desktop in one click, or let FreePaper change them automatically.

Written in Rust with [Slint](https://slint.dev) (GPU-rendered via Skia). Network, disk and image decoding all run off the UI thread, so scrolling stays smooth (~110–120 fps on a 120 Hz display while new pages stream in).

## Features

- **One search across many sources:**

  | Source | Needs |
  |---|---|
  | Wallhaven | nothing (optional API key unlocks NSFW) |
  | WallpapersCraft | nothing (pre-sized to your resolution; single-tag search) |
  | Bing daily | nothing (photo of the day, last ~2 weeks) |
  | On this computer | nothing — the wallpapers your system already has (Fedora's, KDE's, ones you installed); works offline |
  | Safebooru, Konachan, yande.re | nothing — anime and game fan art; search by a series or character name |
  | DeviantArt | nothing — fan art for any fandom, about 1200 px wide |
  | MoeWalls | nothing — animated anime and game wallpapers (720p previews) |
  | MotionBGs | nothing — live wallpapers in full HD and 4K |
  | DesktopHut, WallpaperWaifu | nothing — animated wallpapers (540p / 720p clips) |
  | WallHere | nothing (pictures up to 1600 px wide) |
  | WallpaperSafari | nothing (search words pick the closest themed page) |
  | Wallpaper Cave | nothing (search by album name) |
  | Unsplash | free API key |
  | Pexels | free API key |
  | Pixabay | free API key (free tier: max 1280 px) |
  | Wallsflow | nothing (live wallpapers; search by one category; personal use only) |
  | Giphy | free API key (GIFs) |
  | Tenor | free Google Cloud API key (GIFs) |

- Pick which sources to use, and add API keys, in **⚙ Settings → Advanced**. Keys are stored only on your device.
- Hover over or open a GIF or video and it plays its first seconds, so you see it move before setting it.
- Browse **Pictures**, **Animated**, or **Everything** mixed in one grid (animated ones carry a ▶).
- A thumbnail grid with infinite scroll where every tile keeps its picture's shape, so phone wallpapers show whole as tall tiles. Sorting, source, resolution and Wallhaven categories sit behind one **Filters** button; choose 2–6 wallpapers per row (or auto) in Settings.
- **Phone and tablet wallpapers**: the resolution list in Filters also has Phone and Tablet sizes, which show only wallpapers of that shape. **Save for phone or tablet…** in the Preview cuts any wallpaper to a device's screen (drag the frame to choose the part) and puts the copy in `Phone` or `Tablet` inside your FreePaper pictures folder, ready to copy over.
- **Themes:** on first launch you choose a look: Simple (light or dark), Rustic Paper / Rustic Night, or an art-style theme: Steel Titan (mecha), Amber Void (deep space), Crimson Gothic (demon hunter), Neon Night (cyberpunk), Machine Wilds (primal frontier). Change it any time in ⚙ Settings; themes with both forms get a Dark mode switch.
- **Videos & GIFs:** choose *Videos & GIFs* under Filters to search Wallsflow, Pexels, Pixabay, Giphy and Tenor. Playing one as the wallpaper needs the free [Smart Video Wallpaper Reborn](https://github.com/luisbocanegra/plasma-smart-video-wallpaper-reborn#installing) Plasma plugin; Settings shows whether it is installed.
- **Desktop packs** (Library → Desktop packs): browse the KDE Store for colour schemes, Plasma styles, icons and cursors on KDE, or GTK themes, Shell themes, icons and cursors on GNOME. *Install & apply* puts the pack in your own folders and switches to it; *Undo last* goes back. **Global themes** (KDE) are offered too, behind a warning: they can contain code written by strangers that FreePaper does not check, so you have to tick a box before one is installed. Widgets are not offered.
- **My sources** (⚙ Settings → Advanced): add any site yourself, with separate fields for a **Website** address (FreePaper reads the pictures, GIFs and videos shown on the page, and looks on each wallpaper's own page for the full-size file) and an **API** address (any API that answers with JSON; optional key). Use `{query}`, `{page}` and `{key}` in the address where the search words, page number and key belong. A page of GIFs shows under Animated and Everything. Pages are only read where the site's robots.txt allows it, and sites that only let browsers in can't be added.
- **Your own files:** anything you put into `~/Pictures/FreePaper/` yourself shows up under Downloads.
- **Hover peek:** rest the pointer on a wallpaper to see it bigger. The sharp image spreads in from the centre like a water drop once it has loaded.
- **⟳ Refresh** reloads the results. Favorites, Downloads and History can be sorted by New, Old, Hot (most often applied), Best (highest resolution), Random, or By source.
- **Preview:** shows the thumbnail instantly, then cross-fades to the full image. Press Enter to set it as the wallpaper, F to favorite it, D to download it, Esc to close.
- **NSFW is off by default.** Turn it on in ⚙ Settings → Advanced. It affects Wallhaven (with your own API key) and Pixabay (turns its safe search off), and loosens the content filter on Giphy and Tenor; the other sources are always safe-for-work.
- **My setups** (KDE Plasma): save your whole desktop as it is — colours, icons, cursors, panels, widgets and wallpaper — under a name, see it with a screenshot, and bring it back later. Applying one first saves what you have as “Previous desktop”. FreePaper only saves your own working desktop; it never installs anyone else's dotfiles.
- **Export and import** (Settings → Advanced): save your own sources, your Favorites and Collections (as a small list, or with the wallpaper files), one Collection, or a setup as a file, and import it into FreePaper on another computer. Importing only adds. API keys stay out of a sources file unless you ask for them. A setup that came from a file shows a warning and has to be confirmed before it is applied.
- **Keys stay hidden:** once an API key is saved, Settings only shows that there is one (Replace / Remove) — the key itself is never displayed.
- **Cache limit:** thumbnails and previews stay under a size you pick in Settings (500 MB by default); the ones you looked at longest ago go first.
- **Favorites are kept:** favoriting a wallpaper also saves its file, once, so it never has to be fetched again. Removing the Favorite deletes that file again, unless you downloaded it yourself, have set it as wallpaper, or keep it in a Collection.
- **Download** wallpapers to `~/Pictures/FreePaper/`, with Favorites, Downloads and History tabs.
- **Library:** one button drops down your Favorites, Downloads, History and **Collections** (named groups you hand-pick with “＋ Collection”, or fill with pictures, GIFs and videos from your own disk).
- **Rotation (off by default):** your wallpaper stays exactly as you set it. Switch Rotation on in the Library and choose what to cycle through (Favorites, Downloads or one Collection) and how often (15 minutes to 24 hours). It runs as a systemd user timer (`FreePaper --next`), so it keeps working when FreePaper is closed. Applying a wallpaper from outside the set switches it off.
- **Tray icon:** closing the window keeps FreePaper in the tray, with Next wallpaper and Pause while Rotation is on. Optional “start in the tray at login”.
- **Animated wallpapers:** video wallpapers from Pexels and Pixabay (Filters → Videos), plus your own GIFs and videos. Plasma needs the free [Smart Video Wallpaper Reborn](https://github.com/luisbocanegra/plasma-smart-video-wallpaper-reborn) plugin to show them; FreePaper tells you if it is missing.
- Sets the wallpaper on every monitor through Plasma's D-Bus scripting API, which works on Wayland.

## Install

Download `FreePaper-x86_64.AppImage` from [Releases](../../releases), then:

```sh
chmod +x FreePaper-x86_64.AppImage
./FreePaper-x86_64.AppImage
```

Requires KDE Plasma 6.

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
| Settings, API keys (mode 0600) | `~/.config/FreePaper/config.json` |
| Favorites, history, downloads index | `~/.local/share/FreePaper/FreePaper.db` |
| Thumbnail and preview cache (safe to delete) | `~/.cache/FreePaper/` |
| Downloaded / applied wallpapers | `~/Pictures/FreePaper/` |

## License

[MIT](LICENSE)
