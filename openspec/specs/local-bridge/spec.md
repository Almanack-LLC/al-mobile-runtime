# local-bridge Specification

## Purpose

The local channel between the NSH UI (TSX) and the embedded Node: transport,
authentication, the protocol v1 messages implemented for the PoC, output
flow and the fatal state. Server: `node-project/src/app.mjs`; client:
`app/App.tsx`.

This is the **PoC subset** of protocol v1. The rest of the v1 design
(several sessions in the UI, byte offsets and `gap` on reattach, the
handshake cap, the retention grace period, ordered `rid`s, input caps) and
the Unix socket transport are planned, not built: see `docs/architecture.md`
section 6.

Markers: `[verified: …]` without a device named means checked on the
reference device, Lenovo StarView, Android 8.1 / API 27, `armeabi-v7a`
(`docs/milestones/m0-m1.md`, `docs/milestones/m2.md`, 2026-12-12). "Code
review" means checked against the source only.

## Requirements

### Requirement: Loopback WebSocket

Node SHALL listen on `127.0.0.1` on an ephemeral port and serve only
WebSocket upgrades; any other HTTP request SHALL get 404. The UI SHALL
connect with the NSH `websocket` module (`connect(url, { headers })`), not
the global `WebSocket`, which cannot set headers. [verified: M0, on Android
8.1, where the cleartext policy does not apply; Android 9+ unverified (R8)]

#### Scenario: Plain HTTP request

- **WHEN** a client sends an HTTP request that is not a WebSocket upgrade
- **THEN** it receives 404

### Requirement: Bearer token authentication

An upgrade SHALL be accepted only with the header
`Authorization: Bearer <token>`, the token from `NodeHost.start()`;
otherwise Node SHALL answer `401 Unauthorized` and close the connection
without a WebSocket. The token SHALL NOT be logged. [verified: the token
path in M0; the 401 path by code review]

#### Scenario: Wrong token

- **WHEN** a client sends an upgrade without the right bearer token
- **THEN** it receives HTTP 401 and no WebSocket is opened

### Requirement: Hermetic builds only

The loopback transport SHALL be used only in builds without real credentials
(M0 to M2). Before any build carries credentials (M3), it is replaced by a
Unix socket, so nothing listens on a port other apps can reach. [decision,
`docs/architecture.md` section 6.1]

#### Scenario: M3 build

- **WHEN** a build carries credentials for the guest network
- **THEN** the bridge does not listen on a TCP port

### Requirement: One client at a time

At most one authenticated client SHALL be connected. A newly authenticated
client SHALL replace the current one, which is closed with code 1000
(`replaced`). Sessions SHALL NOT end when the client disconnects. [verified:
reattach after a UI remount, `docs/milestones/m2.md`; replacement by code
review]

#### Scenario: Second client

- **WHEN** a second client authenticates while one is connected
- **THEN** the first is closed with code 1000 and the second receives `hello`

### Requirement: Frames

Messages SHALL be WebSocket text frames, each one JSON object with a type
field `t`. Node SHALL accept incoming messages up to 64 KiB; a larger one
closes the connection. Node SHALL ignore a frame that is not valid JSON.
Node SHALL send output in `out` frames of at most 8192 characters, except
the replay on `attach`, which is one frame. [decision; code review]

#### Scenario: Invalid JSON

- **WHEN** the client sends a text frame that is not JSON
- **THEN** Node ignores it and the connection stays open

### Requirement: Hello

Right after accepting a client, Node SHALL send
`{t:"hello", v:1, vm:{state, exit?, error?}, sessions:[{id, cols, rows}]}`,
listing the live sessions, then `{t:"diag", diag, checks}` (runtime facts and
the startup checks so far). `state` is `booting`, `ready`, `exited` (with
`exit:{kind, code, reason}`), `failed` (with `error:{code, message}`) or
`fatal`. The UI does not check `v` in the PoC. [verified: M2]

#### Scenario: UI connects while the guest boots

- **WHEN** the UI connects before the guest is ready
- **THEN** it receives `hello` with `vm.state: "booting"`, then `diag`

### Requirement: Guest state updates

Node SHALL send a new `hello` to the connected client each time the guest
state becomes `booting`, `ready` or `failed`, and `{t:"exited", kind, code,
reason}` when the guest ends. During boot it SHALL send `{t:"boot", stage}`
for each progress stage. [verified: M2]

#### Scenario: Boot completes

- **WHEN** the guest finishes booting while the UI is connected
- **THEN** the UI receives `hello` with `vm.state: "ready"`

### Requirement: Session messages

Node SHALL handle `{t:"open", rid, cols, rows}` (new login shell on a pty,
answered by `{t:"opened", rid, id}`), `{t:"in", id, d}` (write to the pty),
`{t:"resize", id, cols, rows}` (the guest gets `SIGWINCH`) and
`{t:"close", id}` (hang up). Node SHALL send `{t:"out", id, d}` for output
and `{t:"end", id, code?, signal?, type?}` after the session's last output.
[verified: M2]

#### Scenario: Open a session

- **WHEN** the guest is ready and the client sends `open` with a valid size
- **THEN** Node answers `opened` with a new `id`, and the shell's prompt arrives in `out`

#### Scenario: Unknown session

- **WHEN** the client sends `in` or `resize` with an `id` that is not a live session
- **THEN** Node answers `{t:"error", id, code:"no_session"}`

### Requirement: Guest control messages

Node SHALL handle `{t:"reboot", rid}`, which boots a fresh guest when none is
running and otherwise answers `error running`, and `{t:"selftest", rid}`
(`guest-lifecycle` spec). Any other `t` SHALL get
`{t:"error", rid, code:"unsupported"}`. [verified: M1 self-test runs]

#### Scenario: Reboot while running

- **WHEN** the client sends `reboot` while a guest is running
- **THEN** Node answers `{t:"error", rid, code:"running"}` and the guest keeps running

### Requirement: Errors

A failed request SHALL be answered with `{t:"error", rid?, id?, code,
message}`, the message cut to 200 characters. Codes: `bad_size`, `no_vm`,
`too_many_sessions`, `spawn_failed`, `no_session`, `running`,
`unsupported`, `internal`. [decision; code review]

#### Scenario: Open before the guest is ready

- **WHEN** the client sends `open` while no guest is running
- **THEN** Node answers `{t:"error", rid, code:"no_vm"}`

### Requirement: Input validation

`cols` and `rows` in `open` and `resize` SHALL be integers from 1 to 1000;
otherwise Node SHALL answer `error bad_size` and change nothing. Node SHALL
keep at most 8 live sessions and answer `error too_many_sessions` beyond
that. `rid` is echoed back but not checked for order in the PoC. [decision;
code review]

#### Scenario: Size out of range

- **WHEN** the client sends `open` with `cols: 0`
- **THEN** Node answers `{t:"error", rid, code:"bad_size"}` and no pty is created

### Requirement: Output decoding

Node SHALL decode each session's pty output as UTF-8 with replacement,
streaming, with one decoder per session, and SHALL flush the decoder and send
the trailing text before `end`, so a multibyte character split across reads
arrives whole. [verified: Chinese output, `docs/milestones/m2.md`]

#### Scenario: Multibyte character split across reads

- **WHEN** the pty delivers the bytes of `你` in two reads
- **THEN** the client receives `你` intact

### Requirement: Output retention and reattach

Each session SHALL keep its last 65,536 UTF-16 code units of output while it
lives, whether or not a client is connected; output produced with no client
SHALL be kept but not queued. `{t:"attach", rid, id}` SHALL send that text as
one `out`, then `{t:"attached", rid, id}`, then live output. There are no
offsets and no `gap`. [verified: reattach after a UI remount,
`docs/milestones/m2.md`]

#### Scenario: Reattach after a socket drop

- **WHEN** the UI reconnects and sends `attach` for the session listed in `hello`
- **THEN** it receives the kept output in one `out` frame, then `attached`, then live output

### Requirement: Backpressure

While more than 1 MiB is buffered on the client's socket, Node SHALL stop
reading the session's pty output, checking again every 20 ms, so the guest
program waits instead of output being dropped. Input is not capped in the
PoC. [verified: echo 3–35 ms while `yes > /dev/null &` runs,
`docs/milestones/m2.md`; the 1 MiB pause is not exercised on a device]

#### Scenario: Slow client

- **WHEN** the client does not read and more than 1 MiB is buffered
- **THEN** Node stops reading the pty until the buffer drains below 1 MiB, and no output is lost

### Requirement: Fatal state on the bridge

When Node enters the fatal state (`node-host` spec), Node SHALL send
`{t:"fatal", code, message}` to the connected client and close it with code
4001. The listener SHALL stay up for the life of the process and answer each
new authenticated client with `hello` (`vm.state: "fatal"`) and close 4001.
[decision; not exercised on a device]

#### Scenario: Connecting after a fatal error

- **WHEN** the UI connects after Node entered the fatal state
- **THEN** it receives `hello` with `vm.state: "fatal"` and the connection is closed with 4001
