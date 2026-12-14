## MODIFIED Requirements

### Requirement: Readiness handshake

The host SHALL delete `run/` before starting Node. The bootstrap SHALL set `TMPDIR` and `HOME`, enable the compile cache, install the fatal-error handlers, listen on `<run-dir>/bridge.sock` (mode `0600`), load the application, then write `run/ready.json` (temp file + rename) with `{nonce, pid, socket}`. Readiness SHALL NOT wait for the guest to boot. `NodeHost.start()` SHALL resolve `{"socket":"..."}` without exposing the token to TSX. [decision; device check in M3]

#### Scenario: Ready

- **WHEN** the bootstrap has written `ready.json` with the current nonce and socket path
- **THEN** `NodeHost.start()` resolves `{"socket":"..."}` while the guest may still be booting

#### Scenario: Stale record

- **WHEN** `run/ready.json` holds a nonce from another attempt
- **THEN** the host ignores it and keeps waiting for the current nonce

## ADDED Requirements

### Requirement: Native bridge stream methods

`NodeHost` SHALL expose `connect()`, `read()`, `write(line)`, and `close()` to TSX over the active Unix domain socket. `connect()` SHALL send the `auth` frame using the token retained in Rust; `read()` SHALL return the next NDJSON line or `null` on EOF; `write(line)` SHALL reject lines containing `\n`/`\r` or exceeding 64 KiB. [decision; device check in M3]

#### Scenario: Connect and exchange frames

- **WHEN** TSX calls `NodeHost.start()`, `NodeHost.connect()`, and `NodeHost.read()`
- **THEN** Rust authenticates over `bridge.sock` and delivers `hello` as a JSON string to TSX
