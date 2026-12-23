# TV session agent protocol

This page records edge cases of the `SAMSUNG-TV-ROOT/1` agent protocol. The shared frame, limit and message code is in `tizenforge-root-core`.

The channel is line-oriented over the loopback callback. The server sends a greeting with a random nonce. Every frame is `payload<TAB>HMAC-SHA256(secret, nonce || 0x00 || payload) hex`.

## Authentication and channel

- The server gives the agent 10 s to authenticate. It keeps one authenticated agent connection and closes the listener after it accepts that connection.
- `AUTH` requires a positive pid and `uid=euid=gid=egid=0`. The server also checks `PONG` for all-zero ids.
- Sequence numbers in both directions must strictly increase.
- The agent closes the connection on a protocol error, for example a second `WRITEFILE` to the same create-new path or a `READFILE` outside the allowed directories. The Rust client sees `root agent disconnected` and marks that connection dead.

## Timeouts

- The agent accepts command timeouts from 100 to 300000 ms. The Rust client refuses 0 and values above 120000 ms, and raises values below 100 ms to 100 ms. The agent runs one command at a time.
- A timed-out command is not treated as immediately desynchronizing. Clients allow a 5 s grace period and a 30 s late-answer window so a late `RESULT`/`PONG` can clear the channel. Only an invalid answer or silence beyond that marks the channel dead.
- On timeout the agent kills the process group, reports exit code `124` with `timed_out=1`, and truncates stdout and stderr at 1 MiB per stream with a stderr marker. The agent, archive launcher and session daemon share the `tizenforge-root-core` process helper, which gives both pipes one 2 s drain timeout after the command. A descendant that holds the pipes open cannot block them.
- The agent enforces a 4 MiB frame line. The Rust parser accepts frames up to 8 MiB.

## File operations

- The agent supports `READFILE`/`WRITEFILE` up to 4 MiB. Paths are restricted to staging or `/run/samsung-tv-root/agent-<pid>/`. Files use mode `0600`, a SHA-256 check and create-new behavior.
- File operations walk each path component with `openat` and `O_NOFOLLOW` from the allowed root directory. Parent swaps and symlinks cannot escape the allowed directories.
- The Rust client exposes only execute and shutdown. It gets the root identity from `AUTH`, and it sends no `PING`, `READFILE` or `WRITEFILE`. The agent itself serves `READFILE` and `WRITEFILE`. A `FILE` response carries a header frame followed by raw payload bytes. `WRITEFILE` sends its header and raw bytes back-to-back.
- A timed-out command returns `RESULT` with exit `124` and `timed_out=1`, and leaves the session usable. A protocol error instead closes the connection.
