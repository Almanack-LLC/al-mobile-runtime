# al-mobile-runtime

An Android app by Almanack that carries a real Linux machine and uses it as an
operations console. The Linux machine is [unkernel](https://github.com/pithings/unkernel)
(a Linux kernel compiled to WebAssembly, running unmodified arm64 Alpine and
Debian programs), hosted by Node.js 24 embedded through
[Almanack's nodejs-mobile fork](https://github.com/Almanack-LLC/nodejs-mobile).
The UI is built with [Native Shell (NSH)](https://nsh.dev) and packaged with
`nsh package`.

Status: design phase. Nothing is built yet.

Read [docs/architecture.md](docs/architecture.md) first.
