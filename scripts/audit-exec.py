#!/usr/bin/env python3
"""Executable-memory build audit (openspec/changes/native-host-w2c2-wasmi,
design D10, task 2.5).

Usage: audit-exec.py LINK_MAP ALLOWLIST

The link map (`-Wl,-map` on Apple) says which objects and archive members
shipped in the final binary. For each of them, the undefined symbols
(`llvm-nm -u`) and the relocation targets (`llvm-objdump --reloc`) say
whether it references a call that can map memory or change its protection.
Each reference must match an entry of the audited allowlist, which records
the call site and why it cannot request execute. Exit status 1 lists the
references that are not allowed; exit status 2 is a usage or tool error.

System libraries (.dylib/.tbd inputs) are out of scope (design D10).
llvm-nm and llvm-objdump come from LLVM_NM / LLVM_OBJDUMP or rustup's
llvm-tools component (Apple's nm cannot read objects from newer LLVMs).
"""
import os
import re
import subprocess
import sys

WATCHED = {
    "mmap", "mmap64", "mprotect", "pkey_mprotect",
    "vm_protect", "vm_allocate", "vm_map", "vm_remap",
    "mach_vm_protect", "mach_vm_allocate", "mach_vm_map", "mach_vm_remap",
    "pthread_jit_write_protect_np",
}


def tool(name, env):
    if os.environ.get(env):
        return os.environ[env]
    sysroot = subprocess.run(["rustc", "--print", "sysroot"], capture_output=True, text=True).stdout.strip()
    host = re.search(r"host: (\S+)", subprocess.run(["rustc", "-vV"], capture_output=True, text=True).stdout)
    path = os.path.join(sysroot, "lib", "rustlib", host.group(1) if host else "", "bin", name)
    if not os.path.isfile(path):
        sys.stderr.write(f"{name} not found: set {env} or run `rustup component add llvm-tools`\n")
        sys.exit(2)
    return path


NM = tool("llvm-nm", "LLVM_NM")
OBJDUMP = tool("llvm-objdump", "LLVM_OBJDUMP")


def shipped_inputs(map_path):
    """Set of (file, member or None) the linker loaded."""
    out = set()
    in_objects = False
    with open(map_path, encoding="utf-8", errors="replace") as f:
        for line in f:
            if line.startswith("# Object files:"):
                in_objects = True
                continue
            if in_objects and line.startswith("# "):
                break
            m = in_objects and re.match(r"\[\s*\d+\]\s+(.*)$", line.rstrip("\n"))
            if not m or m.group(1) == "linker synthesized":
                continue
            path = m.group(1)
            a = re.match(r"(.*\.(?:a|rlib))\((.*)\)$", path)
            if a:
                out.add((a.group(1), a.group(2)))
            elif path.endswith(".o"):
                out.add((path, None))
    if not out:
        sys.stderr.write(f"{map_path}: no object files listed; is it a link map?\n")
        sys.exit(2)
    return out


def strip_us(sym):
    return sym[1:] if sym.startswith("_") else sym


def references(path):
    """{member or None: set of watched symbols} for an object or archive."""
    refs = {}
    nm = subprocess.run([NM, "-u", "-A", "-P", path], capture_output=True, text=True, errors="replace")
    if nm.returncode != 0:
        sys.stderr.write(f"llvm-nm failed on {path}:\n{nm.stderr}")
        sys.exit(2)
    for line in nm.stdout.splitlines():
        # "<archive>[<member>]: <sym> U ..." or "<object>: <sym> U ..."
        m = re.match(r"(.*?)(?:\[(.*)\])?: (\S+) U\b", line)
        if m and strip_us(m.group(3)) in WATCHED:
            refs.setdefault(m.group(2), set()).add(strip_us(m.group(3)))
    od = subprocess.run([OBJDUMP, "--reloc", path], capture_output=True, text=True, errors="replace")
    if od.returncode != 0:
        sys.stderr.write(f"llvm-objdump failed on {path}:\n{od.stderr}")
        sys.exit(2)
    member = None
    for line in od.stdout.splitlines():
        h = re.match(r"(.*?)(?:\((.*)\))?:\s+file format ", line)
        if h:
            member = h.group(2)
            continue
        parts = line.split()
        if len(parts) >= 3 and re.fullmatch(r"[0-9a-fA-F]+", parts[0]):
            sym = strip_us(parts[-1])
            if sym in WATCHED:
                refs.setdefault(member, set()).add(sym)
    return refs


def load_allowlist(path):
    rules = []
    with open(path, encoding="utf-8") as f:
        for n, line in enumerate(f, 1):
            line = line.rstrip("\n")
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) != 3 or not parts[2].strip():
                sys.stderr.write(f"{path}:{n}: expected <input regex> TAB <symbol> TAB <call site and why>\n")
                sys.exit(2)
            rules.append((re.compile(parts[0]), parts[1], parts[2]))
    return rules


def main():
    if len(sys.argv) != 3:
        sys.stderr.write(__doc__)
        sys.exit(2)
    rules = load_allowlist(sys.argv[2])
    inputs = shipped_inputs(sys.argv[1])
    by_file = {}
    for path, member in inputs:
        by_file.setdefault(path, set()).add(member)
    bad = 0
    total = 0
    for path in sorted(by_file):
        refs = references(path)
        for member in sorted(by_file[path], key=lambda m: m or ""):
            for sym in sorted(refs.get(member, ())):
                total += 1
                # Rules match the archive or object basename, plus the member.
                name = os.path.basename(path) + (f"({member})" if member else "")
                rule = next((r for r in rules if r[1] == sym and r[0].search(name)), None)
                if rule:
                    print(f"allowed      {sym:16} {name}\n             -> {rule[2]}")
                else:
                    bad += 1
                    print(f"NOT ALLOWED  {sym:16} {path}" + (f"({member})" if member else ""))
    print(f"{len(inputs)} shipped input(s); {total} reference(s), {bad} not allowed")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
