# terminal Specification

## Purpose

The NSH UI's terminal on a login shell in the guest: one session, how it is
opened, kept and restored, the key bar, input methods, resizing, and the
status line, as built for the PoC scope of M2 (agreed 2026-12-12,
`docs/architecture.md` section 12). Implemented in `app/App.tsx`.

Markers: `[verified: …]` without a device named means checked on the
reference device, Lenovo StarView, Android 8.1 / API 27, `armeabi-v7a`, and
recorded in `docs/milestones/m2.md` (2026-12-12). "Code review" means
checked against the source only.

## Requirements

### Requirement: One session, opened once the guest is ready and sized

The UI SHALL show one `<Terminal>` (`nsh/base`) and keep at most one session.
It SHALL send `open` only when the guest is `ready` and the terminal has
reported its first size, and never while an `open` is pending. When the
session opens, the UI SHALL focus the terminal so the software keyboard
appears. [verified]

#### Scenario: Startup

- **WHEN** the app starts and the guest becomes ready after the terminal has a size
- **THEN** the UI sends one `open` with that size, shows the shell, and the keyboard appears

### Requirement: Take over the session Node kept

When the UI connects (first start, reconnect, or a UI mounted again while
Node kept running) and `hello` lists a live session, the UI SHALL reset the
terminal, `attach` to that session (the one it had, or the first listed) and
send its current size. It SHALL open a new session only when Node lists
none. [verified: remount after returning from the system settings]

#### Scenario: Remount while a program runs

- **WHEN** the UI is mounted again while Node keeps a session with a running program
- **THEN** the UI reattaches to that session, the kept output is shown again, and no second shell is started

### Requirement: Reconnect

If the bridge connection fails or closes, the UI SHALL show the reason in the
status line and reconnect after 1 s, indefinitely, with the same port and
token. [decision; code review]

#### Scenario: Socket drop

- **WHEN** the WebSocket closes
- **THEN** the UI reconnects about 1 s later and takes over the session as above

### Requirement: Key bar

Committed text from the terminal SHALL be sent as `in`. A key bar SHALL
offer: show keyboard (⌨), a sticky Ctrl, ^C, Esc, Tab, the four arrows, `|`,
`/`, `-` and `~`. [verified: Tab completion, ^C, `vi` with Esc from the key
bar]

#### Scenario: Interrupt

- **WHEN** `sleep 100` runs and the user taps ^C
- **THEN** the guest receives `\x03` and `sleep` is interrupted

#### Scenario: Tab completion

- **WHEN** the user types `cat /etc/alp` and taps Tab
- **THEN** the shell completes it to `/etc/alpine-release`

### Requirement: Sticky Ctrl

With Ctrl armed, the next single character SHALL be sent as its control code
(letters and `@[\]^_`, case-insensitive), and Ctrl SHALL disarm. [verified:
Ctrl + `l` clears the screen]

#### Scenario: Ctrl-L

- **WHEN** the user taps Ctrl, then types `l`
- **THEN** `\x0c` is sent and Ctrl is no longer armed

### Requirement: Terminal focus on Android

The `<Terminal>` SHALL NOT be wrapped in a view with `onPress`: on Android
that makes the wrapper the focusable view, and the terminal's input never
takes the focus. [verified]

#### Scenario: Keyboard appears

- **WHEN** the session opens or the user taps ⌨
- **THEN** the terminal takes the focus and the software keyboard appears

### Requirement: Input methods

The terminal SHALL send only committed IME text, so a composition the user
abandons sends nothing. [verified: by hand by the owner, 2026-12-12]

#### Scenario: Pinyin input

- **WHEN** the user commits `你好世界` with a pinyin IME in `echo 你好世界`
- **THEN** the shell receives and prints those characters

#### Scenario: Abandoned composition

- **WHEN** the user starts a pinyin composition and abandons it
- **THEN** nothing is sent to the shell

### Requirement: Size follows the view

Each terminal resize SHALL be sent as `resize` for the open session, so the
guest sees the new size and gets `SIGWINCH`. The view SHALL leave room for
the safe areas and the software keyboard, so the size changes when the
keyboard shows or hides and on rotation. [verified]

#### Scenario: Keyboard shown and hidden

- **WHEN** `stty size` runs with the keyboard shown, then hidden (portrait)
- **THEN** it prints `13 60`, then `32 60`

#### Scenario: Rotation

- **WHEN** a `WINCH` trap runs and the device rotates to landscape and back
- **THEN** the trap fires each time and `stty size` prints `21 91`, then `32 60`

### Requirement: Configuration changes and background

A configuration change (rotation, font size) and a short stay in the
background SHALL keep the session and its screen. Long background periods
are out of scope: Android may freeze or kill Node (R7, M5). [verified; with
"Don't keep activities" on, the logs do not show whether the activity was
actually recreated]

#### Scenario: Short background

- **WHEN** the user presses Home, waits 20 s and returns
- **THEN** the same shell is shown (`echo $$` unchanged) with its screen intact

#### Scenario: Font size change

- **WHEN** the system font size changes while the app runs
- **THEN** the session and its screen stay intact

### Requirement: Full-screen programs

The terminal SHALL render full-screen programs well enough to use them.
[verified]

#### Scenario: vi

- **WHEN** the user edits a file in `vi` (insert, Esc, `:wq`)
- **THEN** the file is written

#### Scenario: top

- **WHEN** the user runs `top`
- **THEN** it fills the terminal, with its inverse header, and updates in place

### Requirement: Status line

A status line SHALL show Node startup errors, the guest state (with its
error), boot stages, session restored, failed checks, bridge errors, and the
fatal state with a request to restart the app. [verified: M1 and M2 runs;
the fatal message is not exercised on a device]

#### Scenario: Boot

- **WHEN** the guest boots
- **THEN** the status line shows each boot stage, then the guest as ready

### Requirement: Session end and guest controls

After a session ends, the UI SHALL print `[session ended (<code>)]` and open
a new session if the guest is ready. After the guest exits, the status line
SHALL ask the user to tap Reboot. A Reboot button SHALL send `reboot`; a
Self-test button SHALL send `selftest`. [verified: Self-test; the Reboot
button is not exercised on a device: the M1 reboots ran inside the
self-test]

#### Scenario: Shell exits

- **WHEN** the user types `exit` in the shell
- **THEN** the terminal shows `[session ended (0)]` and a new shell opens

#### Scenario: Reboot after the guest exited

- **WHEN** Node reports `exited` and the user taps Reboot
- **THEN** a fresh guest boots and the UI opens a new session once it is ready
