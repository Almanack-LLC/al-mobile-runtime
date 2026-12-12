import { mount, Scroll, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { connect } from "websocket";
import { NodeHost } from "node-host";

// M0/M1 smoke screen: starts the embedded Node, connects to its local
// bridge (docs/architecture.md section 6) and shows the checks it reports.
const status = signal("Starting Node…");
const lines = signal<string[]>([]);
const add = (line: string) => lines.set([...lines(), line]);

async function run() {
  let info: { port: number; token: string };
  try {
    info = JSON.parse(await NodeHost.start());
  } catch (e) {
    status.set(`Node failed to start: ${(e as Error)?.message ?? e}`);
    return;
  }
  status.set(`Node is up (port ${info.port})`);
  const ws = await connect(`ws://127.0.0.1:${info.port}/`, {
    headers: { Authorization: `Bearer ${info.token}` },
  });
  for (let raw; (raw = await ws.read()) !== null; ) {
    const msg = JSON.parse(typeof raw === "string" ? raw : new TextDecoder().decode(raw));
    switch (msg.t) {
      case "hello":
        status.set(`Guest: ${msg.vm.state}${msg.vm.error ? ` (${msg.vm.error.message})` : ""}`);
        break;
      case "diag":
        for (const [k, v] of Object.entries(msg.diag)) add(`${k}: ${JSON.stringify(v)}`);
        for (const c of msg.checks) add(`${c.ok ? "PASS" : "FAIL"} ${c.name}${c.ms != null ? ` ${c.ms} ms` : ""}: ${c.detail}`);
        break;
      case "check":
        add(`${msg.ok ? "PASS" : "FAIL"} ${msg.name}${msg.ms != null ? ` ${msg.ms} ms` : ""}: ${msg.detail}`);
        break;
      case "boot":
        status.set(`Booting: ${msg.stage}`);
        break;
      case "exited":
        status.set(`Guest exited: ${msg.kind} ${msg.reason ?? ""}`);
        break;
      case "fatal":
        status.set(`Node failed: ${msg.message}. Restart the app.`);
        break;
    }
  }
}

void run();

function App() {
  return (
    <View
      style={{
        flex: 1,
        paddingTop: "env(safe-area-inset-top)",
        paddingRight: "env(safe-area-inset-right)",
        paddingBottom: "env(safe-area-inset-bottom)",
        paddingLeft: "env(safe-area-inset-left)",
        gap: 8,
      }}
    >
      <Text class="text-foreground" style={{ fontSize: 18, padding: 12 }}>{status()}</Text>
      <Scroll style={{ flex: 1 }}>
        <View style={{ padding: 12, gap: 6 }}>
          {() => lines().map((l) => <Text class="text-foreground" style={{ fontSize: 13 }}>{l}</Text>)}
        </View>
      </Scroll>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
