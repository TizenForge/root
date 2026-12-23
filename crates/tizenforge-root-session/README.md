# tizenforge-root-session

The crate `tizenforge-root-session` is the on-demand root session daemon for Samsung Tizen TVs. The crate builds the library `libtizenforge_root_session.so`, which the .NET host loads with `tizenforge_app_main`.

Host tools such as `tizenforge` stage the library with the .NET host and start the daemon as root over SDB. The `tizenforge-root` coordinator also stages this library with the .NET host and starts the daemon over loopback SDB. The daemon takes three arguments: `DIRECTORY PORT IDLE_SECONDS`. It reads the 32-byte secret from `DIRECTORY/session.key` and removes the file after it reads the key.

The daemon binds only to `127.0.0.1:<port>`. Host tools reach it through SDB `tcp:<port>` forwarding, and the root coordinator connects through the loopback SDB connection. Each request starts with the per-session 256-bit secret and a four-byte operation name. The daemon serves `PING`, `EXEC`, `PULL` and `STOP`. It exits at idle expiry, or after `STOP` when active requests finish, deletes its session staging directory. A command that fails to wait for its child kills the child process group. `PULL` follows symlinks, as `File.OpenRead` does in `SdbSession.cs`, and returns the open error text.

The daemon serves each request in its own thread, so a long command does not block `PING` or `STOP`. It limits
concurrent connections to 16 and accepts no new request after `STOP`. It serves the TSR1 protocol. The shared request
headers, reply codecs and limits are in `tizenforge-root-core`; the PULL error message length is bounded.

The crate is a Rust translation of `SdbSession.cs` from `samsung-tv-tools`.

## License

Copyright (C) 2026 TizenForge contributors.

The crate is under the GNU General Public License v3.0 (GPL-3.0-only), see `LICENSE`.

The translated code derives from `samsung-tv-tools`, under the MIT License (see `LICENSE-samsung-tv-tools`).
