# Persistent root service protocol

The boot hook starts `libtizenforge_root_service.so` through the .NET host. The service
binds `/run/tizenforge-root.sock` and serves `PING` and `EXEC` requests. The shared
protocol types are in `tizenforge-root-core::service`, and the service is in
`tizenforge-root-service`. The loader's `tizenforge-root` crate duplicates the client
part of this protocol in `crates/tizenforge-root/src/service.rs`.

## Startup and socket

- The service must run with effective user ID 0. Otherwise it exits with an error.
- If a connection to the socket succeeds, the new process sends `PING` and exits. A
  second start therefore does not replace a running service.
- The service creates the socket parent directory, removes a stale socket path, binds
  the Unix socket and sets mode `0666`.
- The `TIZENFORGE_ROOT_SOCKET` environment variable changes the client socket path.
- The service accepts up to 16 active connections. A further connection receives
  `ERR` with the message `too many connections`.
- Each connection has a 10 s read timeout and a 30 s write timeout.

## Authorization

The service checks every connection before it reads the request.

- The service gets the caller credentials with `SO_PEERCRED`. The process ID must be
  positive, and the user ID must be 0 or 5001.
- The service reads `/proc/<pid>/attr/current` and trims trailing NUL, newline and
  carriage return characters.
- The service accepts a caller with user ID 0, or a Smack label that starts with
  `User::Pkg::` or `System`. Any other caller receives `ERR`.
- An unauthorized connection receives an `ERR` reply and is closed.

## Requests and replies

A request starts with one ASCII header line of at most 256 bytes. Fields use
whitespace separators and a newline ends the header.

- `PING\n` asks for the service identity and protocol version.
- `EXEC <timeout_seconds> <command_length>\n` is followed by exactly
  `command_length` UTF-8 command bytes. The timeout is 1 to 300 s. The command length
  is 1 to 65536 bytes, and the command must not be empty.

A reply starts with one ASCII header line:

- `PONG <uid> <version>\n` is the reply to `PING`. The protocol version is 1.
- `TSR2 <code> <stdout_length> <stderr_length> <flags> <uid>\n` is the reply to
  `EXEC`. Exactly `stdout_length` bytes of standard output and `stderr_length` bytes
  of standard error follow the header. Each length is at most 1 MiB.
- `ERR <message_length>\n` is followed by a UTF-8 error message of at most 4096
  bytes. The protocol parser rejects longer messages.

The `TSR2` flag bits are:

| Bit | Mask | Meaning |
|---|---|---|
| 0 | 1 | The command timed out. The exit code is 124. |
| 1 | 2 | Standard output was truncated at 1 MiB. |
| 2 | 4 | Standard error was truncated at 1 MiB. |

## Command execution

The service runs the command with `/bin/sh -c`. The child has `/dev/null` as standard
input and its own process group. The service captures standard output and standard
error with a shared 1 MiB limit per stream.

If the timeout expires, the service kills the child process group, waits for the
child and reports exit code 124 with the timeout flag. A command that cannot start
reports exit code 127. The service gives both output pipes one shared 2 s drain
timeout after the command ends. A descendant that holds a pipe open cannot block the
service.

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
