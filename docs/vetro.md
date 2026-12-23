# Vetro's TV session and SDB protocols

Vetro is a TV-side app (with a web service on the TV) that can start a TV session, manage apps/settings and expose an SDB tunnel. Its TV-side Node service keeps ES5 compatibility for older Tizen Node runtimes. This note summarizes the relevant protocol pieces, based on Vetro's `rooting/` sources and docs. Vetro credits the Tizen 6–9 route to Chris Ritsen's `samsung-tv-root`; the C# payloads and `SAMSUNG-TV-ROOT/1` protocol are shared with `samsung-tv-root`. Vetro credits the Tizen 10 `vddebugmenu` route to MaomaoADHD; the method follows `geckods/samsung-tizen-root` (MIT). See [comparison.md](comparison.md) for the TizenForge relation.

## Installation and TV-local SDB

Vetro runs on the TV. Its install guide asks the user to open the app once, set **Host PC IP** (`db/sdk/develop/ip`) to `127.0.0.1` in Developer Mode, and restart the TV. Vetro's internal SDB operations then dial the TV's own loopback `sdbd` (`127.0.0.1:26101`) from the app; the LAN dashboard uses HTTP on port 8099, not SDB.

## TV session backends

Vetro selects a backend and payload bundle:

| Backend | Platform | How it starts the agent | Payload |
|---|---|---|---|
| `sdb-archive` | default, Tizen 4–9 | `SamsungTvArchiveRoot.dll` via the SDK appinstall package-name route | runtime detected by preflight: .NET 3.1 or 6+ |
| `vddebugmenu` | Tizen 10 (and fallback from archive on some 6–9 firmwares) | TV debug menu command through `shell:0 hyperuart_vddebugmenu` | net6 (`rollForward: Major`), chosen from platform major (≥9 → 6.0) |

### Archive backend details

`rooting/service/platform.js` implements the same chain as `samsung-tv-root`:

- Package `archive-root-<16 hex>`, staging in `/home/owner/share/tmp/sdk_tools/<package>/`, archive in `on-demand/`.
- Ephemeral RSA-2048 key generated with Node `crypto.generateKeyPairSync` (requires Node ≥10.12; older TV services report `platformUnsupported`).
- Writes `SamsungTvArchiveRoot.dll`, `SamsungTvRootAgent.dll`, runtime config and deps files, `public.pem`, `passwd`, `root-agent.token` (mode 0600).
- `launch.sh` is built as:
  ```sh
  #!/bin/sh
  DOTNET_EnableDiagnostics=0 COMPlus_EnableDiagnostics=0 /usr/bin/dotnet \
    /home/owner/share/tmp/sdk_tools/<pkg>/SamsungTvRootAgent.dll \
    127.0.0.1 <agentPort> /home/owner/share/tmp/sdk_tools/<pkg>/root-agent.token \
    /home/owner/share/tmp/sdk_tools/<pkg> \
    </dev/null >/home/owner/share/tmp/sdk_tools/<pkg>/root-agent.log 2>&1 &
  ```
  wrapped in a ustar/gzip archive (`tar.js`, mode 0700, mtime 0) and signed with RSA-SHA256 (`crypto.sign`).
- Stage cleanup keeps the current folder and the two newest other `archive-root-*` folders, and spares folders referenced in `/proc/*/cmdline`.
- Launch command is `/usr/bin/dotnet <stage>/SamsungTvArchiveRoot.dll <pkg>`, started through the same one-shot gate:
  ```text
  new2.tpk`printf${IFS}%s${IFS}<base64>|base64${IFS}-d|bash`.tpk
  ```
  over wire service `shell:0 appinstall tpk <command>`.
- Preflight (`rooting/service/root-preflight.js`, `root-preflight-capture.js`) checks runtime via `/usr/bin/dotnet --list-runtimes` with a `/usr/share/dotnet.tizen/netcoreapp` symlink fallback, `getcap` effective capabilities for dotnet and sdbd-tarlauncher, and `tar --help` containing `--to-command`. Capture uses the appinstall route, a staged script `.vetro-preflight-<hex>.sh` (mode 0644), loopback `/dev/tcp/127.0.0.1/<port>` callback, a random token and a `VETRO_EXIT:<code>` marker. It detects the `.NET Development is not supp` gate refusal to fail fast.
- Vetro's Node agent server listens on an ephemeral port for archive mode; a second agent connection while one is active is destroyed.

### Tizen 10 `vddebugmenu` backend

Documented in `rooting/TIZEN10-ROOT.md` and `rooting/service/vddebugmenu.js`:

- The agent server binds a fixed port 26202; staging writes net6 agent + token and creates `/tmp/vetro` symlink to the staging dir.
- Host bootstrap writes `<stage>/l.sh` (0755) that starts the agent detached (`... & sleep 3`), and dispatches the short command `cat /tmp/vetro/l.sh|/bin/sh` through the debug menu so no unsigned script path is opened by the TV.
- SDB stream service is `shell:0 hyperuart_vddebugmenu` (requires the `shell:` prefix).
- Published sequence: password `20089999`, menu `94`, `7`, `1`, kill competing SDB logger `x;pkill -f dlogd_sdb;#`, `1`, then task `x;echo VB<id>;<command>;echo VE<id>;echo VD<id>;#`, then `99`×3. The menu echoes input; success is a line beginning with `VD<id>` after the command (not just echoed text).
- `generic` sends the whole sequence in one write; `paced` waits for each menu prompt (used for archive-fallback on some 6–9 firmwares). Firmware 1722.x/1740.x rejects task names containing shell characters (`Invalid Task Name (contains forbidden characters)`).
- The menu runs the launched command with uid 0 (`x;<cmd>;#` after the logger-mgr bypass). On this backend Vetro skips the archive preflight by design and dials `127.0.0.1:26101` directly (not its LAN tunnel port).
- This explains the `vddebugmenu` shell command listed in the sdbd plugin whitelist.

## Agent server (`rooting/service/root-agent.js`)

Node server implementing the same `SAMSUNG-TV-ROOT/1` protocol as [the agent protocol notes](agent-protocol.md):

- Server greeting with 32-byte nonce; frames have HMAC-SHA256(secret, nonce || 0x00 || payload) in hex.
- Only one authenticated agent connection; second connection destroyed; auth within 10 s; requires positive pid and uid/euid/gid/egid all zero.
- Commands queued up to `MAX_PENDING = 32` and sent one at a time to the agent (agent executes sequentially). Sequence numbers strictly increase.
- Timeouts: the caller timeout must be 1 to 120000 ms, and values under 100 ms are raised to 100 ms; `GRACE_MS = 5000`, `LATE_MAX_MS = 30000`. A late answer frees the channel; only silence beyond the late window marks the channel stuck and destroys it.
- Handles `RESULT` and `PONG` from the agent; identity/status/cap_eff/smack are exposed for Vetro diagnostics. (File commands `READFILE`/`WRITEFILE` exist in the C# agent and `samsung-tv-root`'s client, but Vetro's Node server does not implement them.)
- Vetro's archive staging and launch mirror the upstream C# payloads. Its `RootAgentServer` is the listener that the agent calls back to.

## SDB tunnel (`rooting/service/sdb-tunnel.js`)

Vetro exposes a multiplexing SDB proxy so host tools (Samsung SDK, Apps2Samsung, TV-Store) can reach the TV's sdbd while Vetro itself also needs it. Key protocol points:

- Listens on IPv4 port `26201`; remote clients are off by default and admitted only if **Allow SDB from the local network** is enabled (persisted in `/opt/usr/home/owner/share/vetro-sdb-access.json`). Turning it off drops remote clients without interrupting local streams. SDB has no HTTP pairing token.
- **Single upstream**: the tunnel opens ONE TCP SDB connection to `127.0.0.1:26101`. This is required because sdbd accepts only one host connection; the comment notes a Q80A accepted and closed a second socket before CNXN, and that while the tunnel holds the upstream no other TV app can reach sdbd.
- **Multiplexing**: each client gets its own SDB connection/CNXN locally; every client `OPEN` is mapped to a fresh upstream local stream ID (`FIRST_STREAM_ID = 0x40000000`), rewriting `arg0` on client→device packets and `arg1` on device→client packets. Client CNXN is answered locally from the cached device banner; the first client's CNXN payload is used to open the upstream handshake. Later clients cannot renegotiate the shared upstream.
- WRTE flow control is owned by each client; the tunnel relays `OKAY`/`WRTE`/`CLSE` and fragments writes to the upstream's 4096-byte negotiated max payload (`MAX_FRAME_BYTES = 1 MiB` allocator limit). `AUTH` from sdbd closes all tunnel clients.
- Idle release: when the last client disconnects, the upstream is kept for `IDLE_RELEASE_MS = 3000` ms then closed, giving sdbd back to other tools; the next CNXN reopens it.
- Difference from direct sdbd: because client CNXN is handled by the tunnel, a second CNXN from a tunnel client does not reach sdbd; direct sdbd re-handshake kills existing streams (see [the SDB wire notes](https://github.com/TizenForge/sdb/blob/main/docs/protocol.md)). The next client CNXN after idle release opens a new upstream connection immediately. The tunnel does not wait for the measured 0–38 ms sdbd dispose window.

## SDB wire client in Vetro (`rooting/service/adb.js`)

Vetro's Node client implements the same 24-byte SDB packet header, checksums, magic, CNXN/OPEN/OKAY/WRTE/CLSE handling, per-stream flow control, and rejects `AUTH` from sdbd (`ESDBAUTH`). It supports concurrent streams over one connection (`_streams` map, local IDs starting at 12345). `sdb.js` wraps connecting/exec on a stream; `platform.js` decides whether internal operations use the tunnel or direct `127.0.0.1:26101` (vddebugmenu backend uses direct SDB).

## Sources used

- Vetro local tree: `/tmp/vetro/rooting` at commit [`7879bd2`](https://github.com/andrearicci93/vetro/tree/7879bd2aedfd7aad40f1b23aa6247b4fe3725372) (`README.md`, `TIZEN10-ROOT.md`, `service/root-agent.js`, `service/sdb-tunnel.js`, `service/platform.js`, `service/root-preflight*.js`, `service/vddebugmenu.js`, `service/adb.js`, `service/tar.js`). The archive and debug menu source paths in this page refer to this commit.
- Upstream references named by Vetro: [`samsung-tv-root` at commit `1f16770`](https://github.com/chris-ritsen/samsung-tv-root/tree/1f167702fc50b5ef5ae6b51a0195b25139442c7a) (Unlicense), [`geckods/samsung-tizen-root` at commit `ac632e6`](https://github.com/geckods/samsung-tizen-root/tree/ac632e6f08f953c00ed8efe5b6f494aec70770c2) (MIT), [`vetro` at commit `7879bd2`](https://github.com/andrearicci93/vetro/tree/7879bd2aedfd7aad40f1b23aa6247b4fe3725372) (MIT)
- License files for Vetro-derived pieces in the root repository: `crates/tizenforge-root-core/LICENSE-vetro` and `crates/tizenforge-root-shell/LICENSE-vetro`. The shared `sdb` repository keeps `crates/tizenforge-sdb/LICENSE-vetro` and `crates/tizenforge-sdb-loopback/LICENSE-vetro`. The Tizen 10 `vddebugmenu` route also keeps `crates/tizenforge-root-shell/LICENSE-samsung-tizen-root`. The agent and archive payloads translate the unchanged C# files of `samsung-tv-root`, so they keep only `LICENSE-samsung-tv-root`.
