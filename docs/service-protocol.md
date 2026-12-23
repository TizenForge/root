# Persistent root service protocol

The boot hook starts `libtizenforge_root_service.so` through the .NET host. The service
binds `/run/tizenforge-root.sock` and serves TFR1 (`TizenForgeRoot1`) requests. TV apps and the loader use this socket. The shared protocol types are in
`tizenforge-root-core::service`, and the service is in `tizenforge-root-service`. The
loader's `tizenforge-root` crate duplicates the client part in
`crates/tizenforge-root/src/service.rs`.

## Startup and socket

- The service must run with effective user ID 0. Otherwise it exits with an error.
- If a connection to the socket succeeds, the new process sends `PING` and exits. A
  second start therefore does not replace a running service.
- The service creates the socket parent directory, removes a stale socket path, binds
  the Unix socket and sets mode `0666`.
- The `TIZENFORGE_ROOT_SOCKET` environment variable changes the client socket path.
- The service accepts up to 16 active connections. A further connection receives an
  `ERR1` frame with the message `too many connections`.
- Each connection has a 10 s read timeout and a 30 s write timeout.
- The service has no TCP listener. Host access to root uses SSH (Root) on port 22.

## Authorization

The service checks every Unix socket connection before it reads the request.

- The service gets the caller credentials with `SO_PEERCRED`. The process ID must be
  positive, and the user ID must be 0 or 5001.
- The service reads `/proc/<pid>/attr/current` and trims trailing NUL, newline and
  carriage return characters.
- The service accepts a caller with user ID 0, or a Smack label that starts with
  `User::Pkg::` or `System`. Any other caller receives an `ERR1` frame.
- An unauthorized connection receives an `ERR1` frame and is closed.

## Requests and replies

All integers are little-endian. A connection carries one request and then closes.

- `PING` is four bytes `PING`. The reply is 12 bytes: `PONG` (4), `uid` (u32) and
  `version` (u32). The protocol version is 1.
- `EXEC` is 12 header bytes and the command bytes:
  - `EXEC` (4)
  - the timeout in seconds (u32, 1 to 300)
  - the command length in bytes (u32, 1 to 65536)
  - the command bytes (UTF-8, no NUL)

An `EXEC` reply is a sequence of frames. Each frame has an 8-byte header and a payload:

| Tag | Payload | Maximum |
| --- | --- | --- |
| `SOUT` | standard output chunk | 1 MiB per frame |
| `SERR` | standard error chunk | 1 MiB per frame |
| `EXIT` | exit code (i32), flags (u32), uid (u32) | 12 bytes |
| `ERR1` | UTF-8 error message | 4096 bytes |

Output has no total limit because it streams. An `EXEC` reply ends with one `EXIT`
frame, or with one `ERR1` frame when the request is invalid.

The `EXIT` flag bits are:

| Bit | Mask | Meaning |
| --- | --- | --- |
| 0 | 1 | The command timed out. The exit code is 124. |
| 1 | 2 | A descendant held the output pipes until the drain timeout. |

## Command execution

The service runs the command with `/bin/sh -c`. The child has `/dev/null` as standard
input and its own process group. Two reader threads stream standard output and standard
error as `SOUT` and `SERR` frames through a bounded queue. The service therefore holds
only bounded buffers while it streams.

If the timeout expires, the service kills the child process group, waits for the child
and reports exit code 124 with the timeout flag. A command that cannot start reports
exit code 127. When the command ends, its readers get a 2 s drain timeout. A descendant
that holds a pipe open cannot block the service.

## Status file

The service writes `/opt/usr/home/owner/share/tizenforge-root.status` at startup and
again every 5 s. The `TIZENFORGE_ROOT_STATUS` environment variable changes the path.
The service replaces the file atomically with a temporary file
`.<name>.<pid>.tmp`, mode `0644`, `sync_all` and a rename.

The version 1 format is one `key value` pair on each line:

```text
version 1
uid 0
pid 1234
started 1790000000
heartbeat 1790000005
```

`started` and `heartbeat` use Unix seconds from the TV clock. `uid` and `pid` fit in
32 bits. The parser rejects missing, duplicate and unknown fields. It also rejects a
version other than 1, a zero process ID and a heartbeat before `started`.

At boot the TV clock can be unset until it syncs. The service computes `started` on
each heartbeat as the current time minus the monotonic time since the service start.
A clock change therefore corrects `started` at the next heartbeat.

A heartbeat is fresh when it is no more than 15 s old and no more than 2 s in the
future. The parser does not use the clock of a PC or another host.

The PC command `tizenforge check` reads this file over SDB as the SDK user. The root UI
reads it for the last update and uptime values. The file shows that the writer ran.
It does not show that the service is answering now. Use the socket with `PING` for the
live state.
