# Differences from upstream

The payloads in `tizenforge-root-agent` and `tizenforge-root-archive` translate the upstream C# payloads. The .NET host loads the Rust archive library instead of the C# launcher. `tizenforge-root-session` translates the interactive TV session daemon of `samsung-tv-tools` (MIT) that tizenforge uses over SDB loopback. `tizenforge-root-shell` adapts the TV session and route code of Vetro. The crates keep the upstream license notices.

Archive layout, `passwd` view, `public.pem` bind mount, tarlauncher invocation and the `SAMSUNG-TV-ROOT/1` protocol match both upstream implementations. The wire format and protocol limits in `tizenforge-root-core` match Vetro.

| Aspect | Vetro | `samsung-tv-root` | TizenForge |
|---|---|---|---|
| Where it runs | TV app/service (Node) | Host controller (Python) + TV payloads | Loader's `libtfroot.so` talk to the persistent root service; `tizenforge-root-shell` keeps the TV session routes; loopback SDB is in `tizenforge-sdb-loopback` |
| SDB access | custom Node raw client (`adb.js`) and a 26201 tunnel | external Samsung `sdb` CLI | Rust raw client in `tizenforge-sdb` with one multiplexed connection and shared lock |
| Host PC IP | user sets `127.0.0.1`, restarts TV | user configures Developer Mode Host PC IP | explicit vconf loopback guard, journal and watchdog in `tizenforge-sdb-loopback` |
| Appinstall route | `new2.tpk` one-shot gate, 510-byte-safe staging | same route, timing validation and staging | same route, loopback capture and preflight |
| Archive chain | C# payloads, same mount namespace and tarlauncher | C# payloads, same chain | Rust payloads in the .NET host, same mount namespace and tarlauncher |
| Agent listener | Node `RootAgentServer` in TV service | Python `RootAgentServer` on host | Rust `RootConnection` in TV app process |
| Agent protocol | `SAMSUNG-TV-ROOT/1` | `SAMSUNG-TV-ROOT/1` with READFILE/WRITEFILE | `SAMSUNG-TV-ROOT/1` with READFILE/WRITEFILE |
| Extra route | Tizen 10 `vddebugmenu` | model-specific routes for QN90B and QN90F, and the archive route | archive route, Tizen 10 `vddebugmenu` with fallback on 6-9, `physmap` on allowlisted firmware, legacy routes on builds before November 2026, and `sdb-sync-race` as the fallback for other firmware |
| Concurrency control | single upstream tunnel; no file lock on TV host | external `sdb` process | `SdbLock` in `tizenforge-sdb` shared across TV apps and host tools; streams multiplexed per connection |

Additional differences:

- The TizenForge Root package replaces `/opt/etc/parseinfo.sh` with a boot hook that starts the persistent root service. The loader's `libtfroot.so` uses only this service and exits with an error when the service is not active. The archive, Tizen 10 `vddebugmenu`, session, `physmap` and `sdb-sync-race` selection routes are in `tizenforge-root-shell`. The hook install and the service client are in `tizenforge-root-bootstrap` and `tizenforge-root-client`. See [sdb-sync-race.md](sdb-sync-race.md).
- `tizenforge-root-shell` launches the archive agent in the background so appinstall returns. `samsung-tv-root` waits for the agent in the foreground.
- The Tizen 10 `vddebugmenu` backend in `tizenforge-root-shell` is ported from Vetro, with its own `/tmp/tf-<id>` symlink, an ephemeral agent port and one-shot retry after a failed paced fallback, except after a task-name refusal. Its method follows `geckods/samsung-tizen-root` (MIT), and Vetro credits MaomaoADHD for the implementation.
- `tizenforge-sdb` is address-agnostic through `connect_to`. TV apps use the separate vconf loopback override in `tizenforge-sdb-loopback`.

SDB transport and service differences are in [the SDB notes](https://github.com/TizenForge/sdb/blob/main/docs/protocol.md).

## Related projects

The [`samsung-q70t-tizen-root`](https://github.com/cfloinc/samsung-q70t-tizen-root/) repository records a TV session route for 2020 Q70T TVs. It uses an SDB command path, TrustZone firmware decryption, a kernel route through an exFAT USB and a `profile.d` boot patch. TizenForge does not use this path.
