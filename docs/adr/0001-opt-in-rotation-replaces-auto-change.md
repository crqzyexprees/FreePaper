# Opt-in Rotation replaces auto-change

FreePaper used to offer "auto-change", which could pull brand-new wallpapers from the sources on a timer. The person the app is built for sets a wallpaper by hand and expects it to stay until they say otherwise, so auto-change was replaced by the **Rotation**: off by default, with no background timer while it is off, and only ever cycling through a set the person chose (all Favorites, all Downloads, or one Collection).

## Consequences

- The "new from selected sources" pool is gone; Refresh in Browse covers finding new wallpapers. A saved config that still names it loads with the Rotation switched off rather than guessing another set.
- Applying a wallpaper from outside the Rotation set switches the Rotation off (with a notice), because that is a clear "I want this one". Applying a member asks whether to keep it on.
- The Rotation never depends on the window or the tray being open: it is a systemd user timer running `FreePaper --next`. The tray only controls it.
- The config key and timer unit keep their old names (`auto`, `FreePaper-autochange`) so existing installs keep working.
