# tizenforge-root-shell

The crate `tizenforge-root-shell` holds the TV-side root shell routes and the on-demand root session of TizenForge Root. `RootShell` starts an authenticated root agent through the SDK appinstall archive route or the Tizen 10 debug menu route and keeps a loopback connection to it. The crate also holds the client of the persistent root service and the persistent TSR1 root session.

The loader's `tizenforge-root` crate does not use this crate. It only talks to the persistent root service and assumes that the service is active. This crate keeps the methods that establish root for the TizenForge Root tools and the CLI.

The crate does not depend on the `tizenforge` platform crate. It uses the shared crates `tizenforge-root-bootstrap`, `tizenforge-root-client`, `tizenforge-root-core`, `tizenforge-root-physmap`, `tizenforge-sdb` and `tizenforge-sdb-loopback`. The service client in `shell::service` uses `tizenforge-root-client`. The root routes install the boot hook and save the vendor hook backup when the TizenForge Root package has its service files. `TIZENFORGE_ROOT_PAYLOAD_DIR` must name the folder with `TizenForge.Loader.dll`, `libtfloader.so`, `libtizenforge_root_archive.so`, `libtizenforge_root_agent.so` and `libtizenforge_root_session.so` at build time.

## License

Copyright (C) 2026 TizenForge contributors.

The crate is under the GNU General Public License v3.0 (GPL-3.0-only), see `LICENSE`.

The `shell` module adapts `vetro`, under the MIT License (see `LICENSE-vetro`). The Tizen 10 `vddebugmenu` route follows `geckods/samsung-tizen-root`, under the MIT License (see `LICENSE-samsung-tizen-root`). Vetro credits MaomaoADHD for that implementation. The archive and runtime preflight adapt `samsung-tv-root`, released into the public domain under the Unlicense (see `LICENSE-samsung-tv-root`).
