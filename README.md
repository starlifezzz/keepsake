```text
+--------------------------------------------------------------------------+
|                                                                          |
|   K E E P S A K E   //   SAVE BACKUP TERMINAL   //   [ MODEL KS-01 ]     |
|                                                                          |
|   a game save backup engine written in Rust, with a CRT-flavoured        |
|   desktop terminal                                                       |
|                                                                          |
+--------------------------------------------------------------------------+

[ OK ] save manifest ......... online
[ OK ] wine / proton check ... ready
[ OK ] backup vault .......... mounted
[ >> ] awaiting input _
```

## // DEMO.TAPE

![Keepsake demo — game list, backup cards and the terminal settings screen](docs/media/demo.gif)

Full-quality MP4: [`docs/media/demo.mp4`](docs/media/demo.mp4)

## // WHAT IS THIS

Keepsake finds where a game keeps its saves, backs them up into a vault you
control, and restores them with a preview first. Save paths come from the
[Ludusavi manifest](https://github.com/mtkennerly/ludusavi-manifest) (thousands
of games tracked upstream), plus Steam libraries, Wine/Proton prefixes and
manual game entries. Old Ludusavi backups can still be read.

The UI is a retro plum/rose CRT terminal in Simplified Chinese: scanlines,
soft vignette, cream keycap buttons, rose highlights and a terminal-style
settings screen.

## // FEATURES

```text
[ OK ] scan Steam libraries, Wine/Proton prefixes and manual game entries
[ OK ] back up on demand, with gzip compression and retention limits
[ OK ] restore with a file preview, undo the last restore in one step
[ OK ] rename, lock / unlock and delete backups
[ OK ] choose the vault folder, extra read-only restore folders, backup on/off
[ OK ] refresh and cache the save manifest from upstream
[ OK ] read legacy Ludusavi backup layouts
[ OK ] Simplified Chinese desktop UI (eframe / egui)
[ -- ] automatic backup triggers and game launching (not wired yet)
[ -- ] Epic / Legendary and Windows registry backends (stubbed)
```

## // ARCHITECTURE

| Path | Crate | Role |
| --- | --- | --- |
| `crates/saves` | `keepsake-saves` | Save backup engine: manifest resolver, scanning, backup/restore, undo, retention, gzip, legacy Ludusavi reading. Synchronous and UI-agnostic. |
| `crates/host` | `keepsake-host` | Desktop host services for the engine: environment paths, settings, manual game library, Steam scan, manifest cache/refresh, game detail queries. |
| `crates/app` | `keepsake` | eframe / egui desktop UI in Simplified Chinese. |

The engine does not read settings, paths, metadata or UI strings by itself:
they arrive through the `SavesHost` trait (`crates/saves/src/host.rs`), keeping
`saves` free of host and UI dependencies.

## // RUN IT

```bash
# build & launch the desktop app
cargo run -p keepsake

# release binary
cargo build --release -p keepsake

# tests
cargo test --workspace
```

Linux builds need the usual X11/Wayland/GL development libraries; the exact
package list lives in [`.github/workflows/build-appimage.yml`](.github/workflows/build-appimage.yml).
To pack a release binary into `dist/Keepsake-x86_64.AppImage`:

```bash
scripts/appimage.sh   # needs appimagetool and zsyncmake
```

The CI workflow publishes the AppImage as a build artifact on pushes to `main`.

## // DATA BANK

| What | Where |
| --- | --- |
| data folder | `KEEPSAKE_DATA_DIR`, else the platform data dir + `keepsake` (e.g. `~/.local/share/keepsake`) |
| settings / manual games | `settings.json`, `games.json` inside the data folder |
| backups | the vault folder from settings, else a legacy Ludusavi `backup.path` if present, else `<data folder>/saves` |
| manifest cache / undo copies | inside the data folder |
| Steam install override | `STEAM_DIR` when auto-detection is not enough |

## // HIDDEN COMMANDS (manual tests)

Skipped unless the listed variable is set:

```bash
# Full Ludusavi manifest
KEEPSAKE_LUDUSAVI_MANIFEST=/path/to/manifest.yaml \
  cargo test -p keepsake-saves --features manual-tests --test real_manifest -- --nocapture

# Real Wine installation
KEEPSAKE_WINE_BIN=/path/to/wine \
  cargo test -p keepsake-saves --features manual-tests --test real_wine -- --nocapture
```

```text
> END OF TRANSMISSION
[ EOF ]
```
