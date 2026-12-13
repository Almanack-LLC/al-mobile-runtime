# Agent notes for al-mobile-runtime

Read `docs/architecture.md` before changing anything. It is the source of
truth for the design, the pinned versions and the open risks.

- **nodejs-mobile comes from Almanack's fork**,
  `git@github.com:Almanack-LLC/nodejs-mobile.git`, at the tag pinned in
  `docs/architecture.md` section 8. Do not switch to `nodejs-mobile/nodejs-mobile`
  or `digidem/nodejs-mobile`. The fork is public; its default branch is
  `recipe`, where the v24 line lives (its `main` branch is still the v18
  line). **Exception for the PoC, approved by the owner on 2026-12-12:** the
  proof of concept (M0 to M2) uses digidem's `v24.20.0-0` Android zip at the
  SHA-256 pinned in section 8 (built from the commit the fork's tag points
  to). Do not spend PoC time on the fork's release pipeline. Use no other
  digidem artifact.
- **Keep the verification markers.** Claims in the docs are tagged
  `[verified]` (with a reference), `[unverified]` or `[decision]`. When a
  milestone proves or disproves something, update the tag and the risk table
  (section 13) in the same commit, and say on which device and Android version
  it was checked.
- **Do not commit large binaries** (`libnode.so`, `libc++_shared.so`,
  `unkernel.wasm`, distro images, `.aar` files). Scripts fetch them by pinned
  SHA-256 into `vendor/`.
- **Never use `directBackend()`** for the guest network outside local
  experiments. Production builds route the guest through the server's Wisp
  proxy (`docs/architecture.md` section 9).
- **Node must never exit.** `process.exit()` or an uncaught error in Node ends
  the whole app process, and Node cannot be restarted in the same process.
- The PoC targets **`armeabi-v7a`**: the reference device (a Lenovo
  StarView, Android 8.1, 32-bit only) cannot run arm64 code. `arm64-v8a` is
  added when a 64-bit device is available. iOS is out of scope.
- The reference device is reached over network adb through Tailscale:
  `adb connect lenovo-starview.taila80d32.ts.net:5555`.
- **M1 is a go/no-go gate.** If unkernel cannot boot and run the pinned
  Alpine on the embedded Node, the project is abandoned. Do not build a
  fallback host (WebView or otherwise); record what failed instead.
- **Branches.** `main` is the only long-lived branch and is protected.
  Work on a short-lived branch from `main` (`feat/…`, `fix/…`, `docs/…`)
  and merge it through a pull request; never commit to `main` directly. A
  pull request that builds on one not merged yet targets that branch and
  is retargeted to `main` once it merges. Releases are tags on `main`
  (`vX.Y.Z`, one per milestone release) with a GitHub Release carrying the
  APK and the milestone record. A `release/X.Y` branch is created from a
  tag only when a released version needs fixes of its own.
