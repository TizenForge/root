# Archive route

This page records measured behavior of the Samsung archive route in `tizenforge-root-shell`, `tizenforge-root-core`, `tizenforge-root-archive`, `tizenforge-root-agent` and `tizenforge-root-session`. The crates are the reference for APIs and exact values.

The TizenForge Root package uses the persistent root service from the boot hook.
The loader's `libtfroot.so` uses only that service. The `tizenforge-root-shell` crate
keeps the archive route for the TizenForge Root tools and for firmware with a build date
before November 2026 on Tizen 4-9. The UI and the hidden bootstrap app start the agent
through the TV-local SDB loopback. After the archive agent connects as root, `RootShell`
installs the boot hook and saves the vendor backup when the TizenForge Root package is
present. See [lifecycle.md](lifecycle.md) and [service-protocol.md](service-protocol.md).

The TV session uses two separate TCP connections. SDB stages files and starts the .NET host, and the agent later calls back on a loopback port with a per-session secret. The route depends on the installed capabilities of the Samsung binaries `/usr/bin/dotnet` and `/usr/sbin/sdbd-tarlauncher`. It is not a generic method.

## Bootstrap constraints

- The appinstall command runs as the `sdk` user. The archive route relies on Samsung binaries on the TV with file capabilities: `dotnet` needs effective `cap_setgid` + `cap_sys_admin`, `sdbd-tarlauncher` needs effective `cap_setgid` + `cap_setuid`, and `tar` must support `--to-command`. Preflight checks all three before staging.
- The staged `TizenForge.Loader.dll` is the .NET host. It calls `TizenForge.Loader.RunFrom` to load `res/app/libtizenforge_root_archive.so` into the .NET process. The library uses a private mount namespace to bind-mount a fresh `public.pem` over `/usr/share/sdbd/public.pem` and a `passwd` view over `/etc/passwd` that maps `owner` to uid 0. `sdbd-tarlauncher` then verifies the freshly signed archive and pipes `launch.sh` to `/bin/sh`. The mounts are detached afterwards and the real TV files are untouched.
- Each bootstrap attempt generates a fresh RSA-2048 key unless the caller supplies a key file. The deterministic ustar/gzip archive contains only `launch.sh` with mode `0700` and mtime 0. Staging is under `/home/owner/share/tmp/sdk_tools/archive-root-<16 lowercase hex>/` and the signed archive lives in `on-demand/`. The stage also holds `TizenForge.Loader.dll`, its dependencies and runtime config files, `libtfloader.so`, `res/app/libtizenforge_root_archive.so`, `res/app/libtizenforge_root_agent.so`, `res/app/libtizenforge_root_session.so`, `public.pem`, `passwd`, and either `root-agent.token` for the agent route or `session.key` for the session route (mode `0600`).
- A TV app process may not be able to write the SDK staging directory. Staging falls back from local writes to SDB `sync_push` on permission or read-only errors.
- The agent launch script changes to the stage directory first, then backgrounds the agent through `/usr/bin/dotnet TizenForge.Loader.dll --library libtizenforge_root_agent.so` and redirects logs. It does not use a background subshell, so the launcher output pipes close immediately. The agent calls `setsid()` and connects back with a per-session secret from a token file that it deletes after reading. The archive launcher stops `sdbd-tarlauncher` and its process group after 120 s, and drains the output pipes for at most 2 s.
- The session launch script creates `run.once` in the stage directory, changes to the stage directory, and starts the daemon through `/usr/bin/dotnet TizenForge.Loader.dll --library libtizenforge_root_session.so` with `nohup` and `session.log`. The daemon reads and removes `session.key`. The session starter caches the RSA-2048 signing key in `tizenforge-signing-key` in the app data folder with mode `0600`, which reduces archive signing to about 29 ms on later starts. Without a cached key, RSA-2048 generation takes about 0.8 to 1.3 s on the TV.
- Cleanup only touches names matching the `archive-root-<hex>` pattern, which avoids path traversal. It keeps the current package plus the two newest other staging folders (three total), spares folders referenced in `/proc/*/cmdline`, and removes matching on-demand archives and `/tmp/tf-<id>` links that are not spared.
