# tizenforge-root-archive

The crate `tizenforge-root-archive` is the archive root launcher that runs on a Samsung Tizen TV. The crate builds the library `libtizenforge_root_archive.so` for the TV. The .NET host loads the library into its .NET process, so the library keeps the effective capabilities of the host.

The launcher checks for `CAP_SYS_ADMIN` and `CAP_SETGID`, creates a private mount namespace, and bind-mounts `public.pem` and `passwd` from the package staging directory. It then runs `sdbd-tarlauncher` with the signed archive and writes `launcher.log`. A launch timeout of 120 s kills the launcher process group. Captured output is capped at 1 MiB per stream and both output pipes share one 2 s drain timeout. It detaches the mounts when it returns.

The crate is a Rust translation of the C# archive launcher `SamsungTvArchiveRoot.cs` from `samsung-tv-root`.

## License

Copyright (C) 2026 TizenForge contributors.

The crate is under the GNU General Public License v3.0 (GPL-3.0-only), see `LICENSE`.

The translated code derives from `samsung-tv-root`, released into the public domain under the Unlicense (see `LICENSE-samsung-tv-root`).
