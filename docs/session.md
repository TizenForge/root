# TV root session daemon

The `tizenforge-root-session` daemon gives host tools and the `tizenforge-root-shell` session API command execution over the TV loopback. Host tools stage `libtizenforge_root_session.so` with the .NET host in an `archive-root-<hex>` folder and start it over SDB. The daemon takes `DIRECTORY PORT IDLE_SECONDS`, binds only to `127.0.0.1:<port>`, and reads its 32-byte secret from `DIRECTORY/session.key`. It removes the key file after it reads the key. Host tools reach the daemon through SDB `tcp:<port>` forwarding. The wire format and limits are in `tizenforge-root-core`.

The persistent root service uses a separate Unix socket protocol. See
[service-protocol.md](service-protocol.md) for the socket protocol, status file and
authorization rules.

## Persistent session for root switches

The `tizenforge-root-shell` session module stages `libtizenforge_root_session.so` with the archive or debug menu path and connects directly to the daemon loopback port. The staging launch script creates `run.once`, starts the daemon with `nohup`, and redirects its output to `session.log`. The `run.once` directory makes the script start one daemon per staging directory. After the first root `PING`, the session route installs the boot hook and saves the vendor backup through the daemon when the TizenForge Root package is present.

The loader's `libtfroot.so` does not use this session. It sends the switch only to the persistent root service and exits with an error when the service is not active. The session path is available to tools that use `tizenforge-root-shell`.

The session module keeps the port, secret, staging directory, idle timeout and start time in `tizenforge-session` in the app data folder with mode `0600`. An exclusive `flock` on `tizenforge-session.lock` serializes app processes. A process that finds a saved session and gets a PING reply with uid 0 reuses it without the lock. A process that needs to start a daemon takes the lock, checks the saved session again, and starts a daemon only when the PING fails. A racing process therefore waits for the first process and then reuses its session. It discards a stale state file, stops the old daemon and removes its staging directory before it starts a new daemon.

The daemon exits after 900 s without a request, or after `STOP` when active requests finish. On exit it removes the staging directory. The archive backend reuses the RSA-2048 signing key in `tizenforge-signing-key` in the app data folder. The measured cold switch with a cached key is about 1.3 s, the first switch with key generation is about 2.4 s, and a switch through a running session is about 0.44 s. The session state, lock and key files stay in the app data folder until the app removes them. TV app stop, uninstall, update and reboot must handle them. `restore_overrides()` runs at startup, and the loopback vconf journal restores the original value after a crash. A stale session state after reboot gives a discard warning, and the coordinator starts a new session. The owner process stays alive while the switched root process runs. The switched process has a watchdog that ends it when the owner process ends, so a service stop also releases the app port.

- Each request starts with the 32-byte per-session secret and a four-byte operation name. The daemon serves `PING`, `EXEC`, `PULL` and `STOP`.
- The daemon accepts up to 16 concurrent connections. It accepts no new request after `STOP`.
- The daemon exits at idle expiry, or after `STOP` when active requests finish. It deletes its staging directory on exit and removes the session key after it reads the key.
- A command that fails to wait for its child kills the child process group.
- `PULL` follows symlinks, as `File.OpenRead` does in `SdbSession.cs`, and returns the open error text.
- Limits: 1 MiB captured per command stream, 32 MiB per `PULL`, 64 KiB per `PULL` error message, 64 KiB per command, 4 KiB per path, 1 to 300 s per command timeout, 10 to 86400 s idle timeout and ports 1024 to 65535.
- Reply flags: bit 0 is a timeout (exit code `124`), bit 1 is truncated standard output, bit 2 is truncated standard error and bit 3 is a drain timeout.
