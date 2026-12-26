# TizenForge Root

Persistent root access for TizenForge apps on Samsung TVs.

![Root shows that the service is responding, when it last updated and how long it has been running. Check status and Remove access are on the left.](docs/app.jpg)

*The screen shows example data.*

The package replaces `/opt/etc/parseinfo.sh` with a boot hook. The hook starts a root
service that loader uses to start apps with a non-owner context. The package has the
visible app `<prefix>.root.ui`, the hidden owner app `<prefix>.root.bootstrap`, and the
hidden service entry `<prefix>.root.service`.

## Build

```sh
nix build
```

The package is `io.github.tizenforge.root.tpk`.

## Documentation

- [Root service protocol](docs/service-protocol.md): the Unix socket protocol and status file.
- [Root service lifecycle](docs/lifecycle.md): the boot hook, installation, removal and recovery.
- [Archive route](docs/archive-root.md): the SDB staging route and its limits.
- [Tizen 10 `vddebugmenu`](docs/vddebugmenu.md): the debug menu backend.
- [TV root session](docs/session.md): the session daemon and its protocol.
- [Agent protocol](docs/agent-protocol.md): protocol edge cases.
- [Vetro protocols](docs/vetro.md): the upstream TV session and SDB protocols.
- [`samsung-tv-root`](docs/samsung-tv-root.md): the upstream project overview.
- [Comparison](docs/comparison.md): differences from upstream.
- [SDB sync race](docs/sdb-sync-race.md): the boot hook install over the SDB sync write.
- [Self-signed platform packages](docs/platform-signing.md): package privilege levels.

## Screens

```sh
preview/run /tmp/root-preview
```

`preview/run` renders the screens in `preview/scenes.txt` as PNG files in the given folder.

## License

Copyright (C) 2026 TizenForge contributors.

Each crate is under the [GNU General Public License v3.0](https://www.gnu.org/licenses/gpl-3.0.html) (GPL-3.0-only), with its `LICENSE` file and its own README.

Some crates translate or adapt upstream projects and keep their notices. `tizenforge-root-core`, `tizenforge-root-agent`, `tizenforge-root-archive` and `tizenforge-root-shell` adapt `samsung-tv-root`, released into the public domain under the Unlicense. `tizenforge-root-core`, `tizenforge-root-physmap` and `tizenforge-root-shell` adapt `vetro`, under the MIT License. `tizenforge-root-shell` also follows `geckods/samsung-tizen-root`, under the MIT License, for the `vddebugmenu` route. `tizenforge-root-session` adapts `samsung-tv-tools`, under the MIT License. `tizenforge-root-tizen3` adapts `tizen3-root`, under the MIT License. Each crate has the `LICENSE-*` file of its upstream.

TizenForge is an independent project. Samsung, Google and The Linux Foundation do not make, approve or support it. Samsung is a trademark of Samsung Electronics Co., Ltd. Tizen is a trademark of The Linux Foundation. Android and Google Play are trademarks of Google LLC. Other names are trademarks of their owners.
