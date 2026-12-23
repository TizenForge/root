# tizenforge-root-core

The crate `tizenforge-root-core` holds the code that the root payloads, the escalation library and the host tools for Samsung Tizen TVs share. It gives the `SAMSUNG-TV-ROOT/1` agent protocol, the signed appinstall bootstrap packages, the host interface for the payload libraries, the bounded process helpers and the on-demand root session protocol. The crate is not a Samsung product.

The `host` module holds the payload interface version, the [`Host`] structure and the argument and path helpers that the boot loader gives to the payload libraries. The `agent` module holds the frame format, the HMAC-SHA256 helpers, the limits, the message types and the response parsers. The `bootstrap` module builds signed appinstall launch packages, generates or reuses an RSA-2048 key and gives the .NET deps and runtime config files. The `process` module captures child output with a byte limit, waits for the capture threads with one drain timeout and kills a child process group. The `session` module holds the wire protocol constants, request headers and reply codecs of the on-demand root session.

The crate is a Rust translation of code from `samsung-tv-root`, under the Unlicense (see `LICENSE-samsung-tv-root`), and from `vetro`, under the MIT License (see `LICENSE-vetro`).

## License

Copyright (C) 2026 TizenForge contributors.

The crate is under the GNU General Public License v3.0 (GPL-3.0-only), see `LICENSE`.
