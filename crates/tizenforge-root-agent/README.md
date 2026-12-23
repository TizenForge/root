# tizenforge-root-agent

The crate `tizenforge-root-agent` is the privileged agent that runs on a Samsung Tizen TV. It connects to the callback listener, authenticates with the session secret and serves the `SAMSUNG-TV-ROOT/1` protocol. It runs commands as root and reads or writes files in its staging and runtime directories.

The agent uses `tizenforge-root-core` for the upstream `SAMSUNG-TV-ROOT/1` frame format, authentication and wire limits. The agent also enforces its own local limits: a 4 MiB frame line, 1 MiB of captured output per stream and a command timeout of 100 to 300000 ms. It has no SDB dependency. It reads and writes files by walking path components with `openat` and `O_NOFOLLOW` from the allowed root, so a path swap cannot escape the staging or runtime directory. It opens files with `O_NONBLOCK` before it checks the file type, so a FIFO cannot block the agent. The crate builds the library `libtizenforge_root_agent.so`, which the .NET host loads with `tizenforge_app_main`.

The crate is a Rust translation of the C# root agent `SamsungTvRootAgent.cs` from `samsung-tv-root`.

## License

Copyright (C) 2026 TizenForge contributors.

The crate is under the GNU General Public License v3.0 (GPL-3.0-only), see `LICENSE`.

The translated code derives from `samsung-tv-root`, released into the public domain under the Unlicense (see `LICENSE-samsung-tv-root`).
