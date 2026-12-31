# Keepsake

A save backup engine for games, written in Rust.

Keepsake finds where a game keeps its saves, backs them up, and restores them. It
reads the [Ludusavi manifest](https://github.com/mtkennerly/ludusavi-manifest)
(tracking save paths for thousands of games) and can also read old Ludusavi
backups; Wine/Proton prefixes and their registry files are handled directly on
Linux, and the Windows registry through a host-provided backend.

## Repository layout

| Path | Crate | What it is |
| --- | --- | --- |
| `crates/saves` | `keepsake-saves` | The save backup engine: manifest resolver, scanning, backup/restore, retention, gzip compression, legacy Ludusavi reading, session learning, watch and periodic helpers. |

The engine does not read settings, paths, metadata or UI strings by itself:
those come in through the `SavesHost` trait (`crates/saves/src/host.rs`), so a
front end supplies the host implementation and the engine stays synchronous and
UI-agnostic.

## Build and test

```bash
cargo test -p keepsake-saves
```

Optional manual tests (skipped when the environment variable is not set):

```bash
# Full Ludusavi manifest (https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/data/data/manifest.yaml)
KEEPSAKE_LUDUSAVI_MANIFEST=/path/to/manifest.yaml \
  cargo test -p keepsake-saves --features manual-tests --test real_manifest -- --nocapture

# Real Wine installation
KEEPSAKE_WINE_BIN=/path/to/wine \
  cargo test -p keepsake-saves --features manual-tests --test real_wine -- --nocapture
```

## License

Keepsake is licensed under the **MIT + STRICT NO CLAUDE License
(MITNC-2.0-STRICT)**, see [`LICENSE`](LICENSE). In short: use, copy, modify,
merge, publish, distribute, sublicense and sell are permitted, the copyright
notice and license must stay attached, and Anthropic PBC (Claude and its
affiliates, tools and models) is excluded from every permission.

The license text is the `MITNC` template from
[`Taku0org/no-claude-licenses`](https://github.com/Taku0org/no-claude-licenses)
(with the copyright holder filled in). It is a source-available license, not an
OSI-approved open-source license.

Third-party notices are in [`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md).
