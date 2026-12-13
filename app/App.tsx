import { mount, signal, Text, View } from "nsh";
import { Button, Terminal, type TerminalRef } from "nsh/base";
import { Window } from "nsh/desktop";
import { connect, type WebSocketConnection } from "websocket";
import { NodeHost } from "node-host";

// M2 (PoC): one terminal on a login shell in the guest, over the local
// bridge (docs/architecture.md section 6).

const status = signal("Starting Node…");
const ctrl = signal(false);
let term: TerminalRef | undefined;
let ws: WebSocketConnection | undefined;
let sessionId: number | undefined;
let size: { cols: number; rows: number } | undefined;
let vmReady = false;
let rid = 0;
let opening = false;

const send = (msg: object) => {
  ws?.write(JSON.stringify(msg)).catch(() => {});
};

// Opens the session once the guest is ready and the terminal has a size,
// or reattaches to the one Node kept.
function ensureSession(existing?: { id: number }[]) {
  if (!vmReady || !size || opening) return;
  // The UI can be mounted again while Node keeps running (the activity was
  // recreated): take over the session Node kept instead of opening another.
  if (sessionId === undefined && existing?.length) sessionId = existing[0].id;
  if (sessionId !== undefined && existing?.some((s) => s.id === sessionId)) {
    term?.reset();
    send({ t: "attach", rid: ++rid, id: sessionId });
    send({ t: "resize", id: sessionId, ...size });
    return;
  }
  if (sessionId !== undefined) return;
  opening = true;
  send({ t: "open", rid: ++rid, ...size });
}

function input(data: string) {
  if (sessionId === undefined) return;
  if (ctrl() && data.length === 1) {
    const c = data.toUpperCase().charCodeAt(0);
    if (c >= 64 && c <= 95) data = String.fromCharCode(c - 64);
    ctrl.set(false);
  }
  send({ t: "in", id: sessionId, d: data });
}

function onMessage(msg: any) {
  switch (msg.t) {
    case "hello":
      vmReady = msg.vm.state === "ready";
      status.set(`Guest ${msg.vm.state}${msg.vm.error ? `: ${msg.vm.error.message}` : ""}`);
      if (!vmReady) sessionId = undefined;
      ensureSession(msg.sessions);
      break;
    case "boot":
      status.set(`Booting: ${msg.stage}`);
      break;
    case "opened":
      opening = false;
      sessionId = msg.id;
      status.set("Guest ready");
      term?.focus();
      break;
    case "attached":
      status.set("Guest ready (session restored)");
      term?.focus();
      break;
    case "out":
      if (msg.id === sessionId) term?.write(msg.d);
      break;
    case "end":
      if (msg.id === sessionId) {
        sessionId = undefined;
        term?.write(`\r\n[session ended${msg.code !== undefined ? ` (${msg.code})` : ""}]\r\n`);
        ensureSession();
      }
      break;
    case "exited":
      vmReady = false;
      sessionId = undefined;
      status.set(`Guest exited (${msg.kind}). Tap Reboot.`);
      break;
    case "check":
      if (!msg.ok) status.set(`Check failed: ${msg.name}`);
      break;
    case "selftest_done":
      status.set("Self-test done (see logs)");
      break;
    case "error":
      opening = false;
      status.set(`Error: ${msg.code} ${msg.message}`);
      break;
    case "fatal":
      status.set(`Node failed: ${msg.message}. Restart the app.`);
      break;
  }
}

async function run() {
  let info: { port: number; token: string };
  try {
    info = JSON.parse(await NodeHost.start());
  } catch (e) {
    status.set(`Node failed to start: ${(e as Error)?.message ?? e}`);
    return;
  }
  for (;;) {
    try {
      ws = await connect(`ws://127.0.0.1:${info.port}/`, {
        headers: { Authorization: `Bearer ${info.token}` },
      });
      for (let raw; (raw = await ws.read()) !== null; ) {
        onMessage(JSON.parse(typeof raw === "string" ? raw : new TextDecoder().decode(raw)));
      }
    } catch (e) {
      status.set(`Bridge: ${(e as Error)?.message ?? e}; reconnecting`);
    }
    ws = undefined;
    opening = false;
    await new Promise((r) => setTimeout(r, 1000));
  }
}

void run();

const keys: [string, string][] = [
  ["Esc", "\x1b"],
  ["Tab", "\t"],
  ["←", "\x1b[D"],
  ["↓", "\x1b[B"],
  ["↑", "\x1b[A"],
  ["→", "\x1b[C"],
  ["|", "|"],
  ["/", "/"],
  ["-", "-"],
  ["~", "~"],
];

function Key(props: { label: string; onPress: () => void; selected?: boolean }) {
  return (
    <Button
      onPress={props.onPress}
      selected={props.selected}
      style={{ paddingHorizontal: 10, paddingVertical: 8, borderRadius: 6 }}
      selectedStyle={{ backgroundColor: "#4a90d9" }}
      class="bg-muted"
    >
      <Text class="text-foreground" style={{ fontSize: 15 }}>{props.label}</Text>
    </Button>
  );
}

function App() {
  return (
    <View
      style={{
        flex: 1,
        paddingTop: "env(safe-area-inset-top)",
        paddingRight: "env(safe-area-inset-right)",
        paddingBottom: "env(safe-area-inset-bottom)",
        paddingLeft: "env(safe-area-inset-left)",
      }}
    >
     <View style={{ flex: 1, paddingBottom: "env(keyboard-inset-height)" }}>
      <View style={{ flexDirection: "row", alignItems: "center", gap: 8, padding: 6 }}>
        <Text class="text-foreground" style={{ flex: 1, fontSize: 13 }}>{status()}</Text>
        <Key label="Reboot" onPress={() => send({ t: "reboot", rid: ++rid })} />
        <Key label="Self-test" onPress={() => { status.set("Self-test running…"); send({ t: "selftest", rid: ++rid }); }} />
      </View>
      <Terminal
        ref={(r) => (term = r)}
        onData={({ data }) => input(data)}
        onResize={({ cols, rows }) => {
          size = { cols, rows };
          if (sessionId !== undefined) send({ t: "resize", id: sessionId, cols, rows });
          else ensureSession();
        }}
        accessibilityLabel="Guest shell"
        cursorClass="bg-foreground/60"
        fontSize={13}
        style={{ flex: 1, paddingHorizontal: 4 }}
      />
      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 4, padding: 4 }}>
        <Key label="⌨" onPress={() => term?.focus()} />
        <Key label="Ctrl" selected={ctrl()} onPress={() => ctrl.set(!ctrl())} />
        <Key label="^C" onPress={() => input("\x03")} />
        {keys.map(([label, seq]) => <Key label={label} onPress={() => input(seq)} />)}
      </View>
     </View>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
