<img src="icon.svg" alt="" width="96" height="96">

# TizenForge Root

Persistent root access for TizenForge apps on Samsung TVs.

![Root shows that the service is responding, when it last updated and how long it has been running. Check status and Remove access are on the left.](docs/app.jpg)

*The screen shows example data.*

The package replaces `/opt/etc/parseinfo.sh` with a boot hook. The hook starts a root
service that loader uses to start apps with a non-owner context. The package has the
visible app `<prefix>.root.ui`, the hidden root-context app `<prefix>.root.install`,
and the hidden service entry `<prefix>.root.service`.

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
- [Self-signed platform packages](docs/platform-signing.md): package privilege levels.

## Screens

```sh
preview/run /tmp/root-preview
```

`preview/run` renders the screens in `preview/scenes.txt` as PNG files in the given folder.
