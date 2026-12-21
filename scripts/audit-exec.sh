#!/usr/bin/env bash
# Executable-memory audit of the N1 test binary (design D10, task 2.5).
# Builds ext/unkernel-native's G1 test binary with a link map, keeping
# rustc's objects (-C save-temps), and checks every shipped input against
# ext/unkernel-native/audit/exec-allowlist.txt.
#   scripts/audit-exec.sh            audit; must pass
#   scripts/audit-exec.sh --probe    positive control: ships an object that
#                                    calls mprotect(PROT_EXEC); must fail
set -euo pipefail
source "$(dirname "$0")/env.sh"
crate="$ROOT/ext/unkernel-native"
probe=0
[ "${1:-}" = "--probe" ] && probe=1
# The link map goes to a temporary directory; the build stays in the target
# mbx manages for this checkout.
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
map="$tmp/g1.map"
UN_AUDIT_PROBE=$probe cargo rustc --quiet --release --manifest-path "$crate/Cargo.toml" --test g1 -- \
  -C save-temps -C "link-arg=-Wl,-map,$map"
python3 -I "$ROOT/scripts/audit-exec.py" "$map" "$crate/audit/exec-allowlist.txt"

if [ "$probe" -eq 0 ]; then
  cli_map="$tmp/unkernel-native.map"
  cargo rustc --quiet --release --manifest-path "$crate/Cargo.toml" --bin unkernel-native -- \
    -C save-temps -C "link-arg=-Wl,-map,$cli_map"
  python3 -I "$ROOT/scripts/audit-exec.py" "$cli_map" "$crate/audit/exec-allowlist.txt"
fi
