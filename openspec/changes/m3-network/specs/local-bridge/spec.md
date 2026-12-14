## REMOVED Requirements

### Requirement: Loopback WebSocket
**Reason**: Replaced by the app-private Unix domain socket bridged through `ext/node-host` so no TCP port is opened on the device and Android 9+ cleartext policies do not apply.
**Migration**: Clients use `NodeHost.connect()`, `NodeHost.read()`, `NodeHost.write()`, and `NodeHost.close()` instead of `websocket.connect("ws://127.0.0.1:<port>/")`.

### Requirement: Bearer token authentication
**Reason**: HTTP upgrade headers are replaced by an explicit NDJSON `auth` handshake frame over the Unix domain socket.
**Migration**: Rust sends `{"t":"auth","token":"<token>"}\n` as the first frame after connecting to `bridge.sock`.

### Requirement: Hermetic builds only
**Reason**: Loopback TCP is removed; the Unix socket transport is safe for builds carrying credentials.
**Migration**: None.

## ADDED Requirements

### Requirement: Unix domain socket transport

Node SHALL listen on an app-private Unix domain socket at `<run-dir>/bridge.sock` with permissions `0600`, and SHALL NOT bind any TCP port for the local bridge. The NSH UI SHALL communicate with Node exclusively through the `NodeHost` native module (`connect`, `read`, `write`, `close`), and `app/nsh.json` SHALL NOT require a `127.0.0.1` network capability. [decision; verified: host `node --test`, device check in M3]

#### Scenario: No loopback TCP listener

- **WHEN** Node starts inside the packaged APK
- **THEN** `<run-dir>/bridge.sock` exists with mode `0600` and no TCP port is bound for the local bridge

### Requirement: Unix socket token handshake

The first NDJSON frame on every new Unix socket connection SHALL be `{"t":"auth","token":"<token>"}` where `<token>` matches the per-launch 256-bit token using a constant-time comparison (`crypto.timingSafeEqual`). On missing, malformed, or wrong token, Node SHALL send `{"t":"error","code":"unauthorized","message":"unauthorized"}` and destroy the socket without sending `hello`. The token SHALL stay inside Rust and SHALL NOT be logged or returned to TSX. [decision; verified: host `node --test`]

#### Scenario: Wrong token on Unix socket

- **WHEN** a client connects to `bridge.sock` and sends an `auth` frame with the wrong token
- **THEN** Node sends an `unauthorized` error frame and closes the socket without sending `hello`

#### Scenario: Non-auth first frame

- **WHEN** a client connects to `bridge.sock` and sends `open` before authenticating
- **THEN** Node sends an `unauthorized` error frame and closes the socket

## MODIFIED Requirements

### Requirement: One client at a time

At most one authenticated client SHALL be connected. A newly authenticated client SHALL replace the current one, whose socket is closed. Sessions SHALL NOT end when the client disconnects. [decision; verified: host `node --test`]

#### Scenario: Second client

- **WHEN** a second client authenticates while one is connected
- **THEN** the first socket is closed and the second receives `hello`

### Requirement: Frames

Messages SHALL be newline-delimited UTF-8 JSON (`\n`-terminated) over the Unix domain socket, each one JSON object with a type field `t`. Node SHALL accept incoming lines up to 64 KiB; a larger line closes the connection. Node SHALL ignore an authenticated line that is not valid JSON. Node SHALL send output in `out` frames of at most 8192 characters, except the replay on `attach`, which is one frame. [decision; verified: host `node --test`]

#### Scenario: Invalid JSON

- **WHEN** the authenticated client sends a line that is not JSON
- **THEN** Node ignores it and the connection stays open

#### Scenario: Oversized incoming line

- **WHEN** a client sends a line exceeding 64 KiB
- **THEN** Node closes the connection without executing it

### Requirement: Backpressure

Node SHALL keep a per-session ring of the last 64 KiB of decoded output and SHALL pause reading a session's pty while the active client socket's `writableLength` exceeds 1 MiB, polling every 20 ms until drained. [decision; verified: host `node --test`]

#### Scenario: Slow client

- **WHEN** the active client socket has more than 1 MiB buffered in `writableLength`
- **THEN** Node pauses reading from the session's pty until the buffer drains

### Requirement: Fatal state on the bridge

When Node enters the fatal state, it SHALL send `{t:"fatal", code, message}` to the active client and close its socket. Subsequent authenticated connections SHALL receive `hello` with `vm.state: "fatal"` and then be closed. [decision; verified: host `node --test`]

#### Scenario: Connecting after a fatal error

- **WHEN** a client authenticates after Node has entered the fatal state
- **THEN** Node sends `hello` with `vm.state: "fatal"` and closes the socket
