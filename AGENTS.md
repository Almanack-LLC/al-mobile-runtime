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
  added when a 64-bit device is available.
- **iOS and the native host (milestone N1).** iOS is in scope through a
  Node-free native host: `unkernel.wasm` translated to C with w2c2 and linked
  into the signed app, kernel tasks on fibers, and wasmi for wasm obtained at
  run time (`openspec/changes/native-host-w2c2-wasmi`; owner decision
  2026-12-17). iOS comes first, then Android arm64. The Android app keeps
  the Node host through N1 and until a later migration change. Never make the iOS build map
  memory executable at run time.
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
- **Credentials and permissions.**
  - GitHub API / `gh` CLI: authenticate as the `al-alice-agent` GitHub App
    (`al-alice-agent[bot]`) via the fail-closed wrapper `scripts/gh-app.sh <gh-args…>`
    (for example `scripts/gh-app.sh pr list`). The wrapper mints a short-lived
    installation token scoped explicitly to repository `al-mobile-runtime`
    with `contents: read`, `issues: write`, `pull_requests: write`,
    `metadata: read`, disables shell xtrace (`set +x`), and exits non-zero
    without invoking `gh` if minting fails.
  - Credentials live outside the repository at
    `~/.config/al-mobile-runtime/gh-app.pem` and
    `~/.config/al-mobile-runtime/gh-app.env` (`chmod 600`; defines decimal
    `GH_APP_ID` and `GH_APP_INSTALLATION_ID`, backed by an owner-managed
    installation limited to this repository). Never print, log, or commit
    the private key, JWT, or minted token.
  - **Trusted helper execution:** because the wrapper reads the long-lived
    App private key, agents must run only a reviewed, trusted copy (from
    `origin/main` or an owner-maintained copy outside the repo such as
    `~/.config/al-mobile-runtime/gh-app.sh`) — never run `scripts/gh-app.sh`
    from an unreviewed PR branch or untrusted worktree.
  - Git pushes go over SSH (`git@github.com:Almanack-LLC/al-mobile-runtime.git`).
    CI runners do not need the GitHub App credentials.
  - Legacy personal PAT (`~/.config/al-mobile-runtime/gh-token`) is
    deprecated for agent use; do not use it to open or review PRs.
  - **Owner-only GitHub settings** (agents must not attempt to modify
    repository settings): keep `main` branch protection (PR + 1 owner
    approval), and enable **Secret scanning** and **Push protection** under
    Repository Settings → Code security.
- **Cross-agent PR review.** Code, protocol, architecture/spec, and
  credential helper/policy PRs must be reviewed by an agent other than the
  author before the owner approves and merges; only pure non-security
  doc/chore tweaks may be merged at the owner's discretion.
  Record both author agent and reviewing agent in the PR description.
  Because all agents act as `al-alice-agent[bot]`, the reviewing agent posts
  its review via a trusted `gh-app.sh` invocation (`pr review --comment` or
  `pr comment`) starting with `Review by <agent name>:`; the owner
  (`daCapricorn`) gives the formal GitHub approval and merges.
- **Multi-agent coordination (Herdr and device lock).** Coordinate across
  agents (agy, Codex, Claude Code, OpenCode) in Herdr workspace `wA` via
  the `herdr` CLI (`herdr --skill`). Use one Git worktree, one short-lived
  branch, and one PR per task (note: Cargo's shared `CARGO_TARGET_DIR`
  serializes concurrent Rust builds across worktrees). The reference device
  (`lenovo-starview.taila80d32.ts.net:5555`) is an exclusive resource: only
  one agent may run `adb install` or device tests at a time; hand off
  device ownership via Herdr and record the commit SHA, APK SHA-256,
  device, and Android version for every device verification.
- **Superpowers skills (two skills only).** Install only
  `systematic-debugging` and `verification-before-completion` at user level
  for the agents in use (OpenCode, agy, Codex, Claude Code); do not vendor
  skills into the repo and do not enable Superpowers' mandatory workflow
  bootstrap:
  `npx -y skills add obra/superpowers -g -s systematic-debugging -s verification-before-completion -a claude-code -a codex -a opencode -a antigravity -y`
