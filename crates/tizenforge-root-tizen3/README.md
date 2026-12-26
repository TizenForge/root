# tizenforge-root-tizen3

The crate `tizenforge-root-tizen3` holds the host-side root bootstrap chain for Tizen 3
Samsung TVs. It speaks to the unprivileged SDB `appcmd` owner shell, transfers files in
base64 chunks, installs the `rootinject.service` systemd `--user` unit and the `rootd`
job runner, and installs the TizenForge boot hook that mounts the root service payload
read-only and starts the TFR1 root service as root.

The TizenForge CLI calls this crate with its own SDB `appcmd` transport through `Tizen3::with_transport`.
The crate does not touch the TV by itself; tests use a fake shell transport.

The boot hook expects the payload folder to contain `tfhost` and
`libtizenforge_root_service.so`. An optional `run-tfhost` wrapper or the
`TIZENFORGE_TFHOST` environment variable selects a different host runner.

## License

Copyright (C) 2026 TizenForge contributors.

The crate is under the GNU General Public License v3.0 (GPL-3.0-only), see `LICENSE`.

The Tizen 3 root chain scripts and the `appcmd` transport adapt `tizen3-root`
(https://github.com/HFedorovskyi/tizen3-root), under the MIT License, Copyright (c) 2026
HFedorovskyi, see `LICENSE-tizen3-root`. The generated scripts keep the MIT notice in
their header comments.
