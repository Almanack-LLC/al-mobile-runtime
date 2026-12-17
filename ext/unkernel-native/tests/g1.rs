//! G1 (tasks.md 2.2, 2.3): the linked smoke test for the w2c2 pipeline and
//! the pinned kernel, built with runtime checks on. macOS arm64 first.

use std::{ffi::CStr, process::Command, ptr};
use unkernel_native::{RunEnd, Trap, ffi::*};

struct Smoke(*mut UnSmoke);

impl Smoke {
    fn new() -> (Smoke, RunEnd) {
        let mut p = ptr::null_mut();
        let r = unsafe { un_smoke_new(&mut p) };
        assert!(!p.is_null());
        (Smoke(p), RunEnd::from_code(r))
    }
    fn op(&self, op: i32, a: u32, b: u32) -> (RunEnd, u64) {
        let mut v = 0;
        let r = unsafe { un_smoke_op(self.0, op, a, b, &mut v) };
        (RunEnd::from_code(r), v)
    }
    fn peek(&self, addr: u32) -> u32 {
        unsafe { un_smoke_peek32(self.0, addr) }
    }
    fn poke(&self, addr: u32, v: u32) {
        unsafe { un_smoke_poke32(self.0, addr, v) }
    }
}

impl Drop for Smoke {
    fn drop(&mut self) {
        unsafe { un_smoke_free(self.0) }
    }
}

#[test]
fn start_function_runs() {
    let (s, r) = Smoke::new();
    assert_eq!(r, RunEnd::Returned);
    assert_eq!(s.peek(16), 0xC0FFEE);
}

#[test]
fn memory_is_shared_at_the_same_offsets() {
    let (s, _) = Smoke::new();
    s.poke(100, 0xdead_beef);
    assert_eq!(s.op(OP_LOAD, 100, 0), (RunEnd::Returned, 0xdead_beef));
    assert_eq!(s.op(OP_STORE, 200, 77).0, RunEnd::Returned);
    assert_eq!(s.peek(200), 77);
}

#[test]
fn overlong_call_indirect_and_type_check() {
    let (s, _) = Smoke::new();
    // Slot 0 holds add1 (i32 -> i32): the overlong table index decodes to 0.
    assert_eq!(s.op(OP_CALL, 0, 41), (RunEnd::Returned, 42));
    // Slot 1 holds id64 (i64 -> i64): wrong type for call_indirect type 0.
    assert_eq!(s.op(OP_CALL, 1, 41).0, RunEnd::Trap(Trap::IndirectCallTypeMismatch));
    assert_eq!(s.op(OP_CALL, 5, 41).0, RunEnd::Trap(Trap::TableOutOfBounds));
    // The instance stays usable after a trap.
    assert_eq!(s.op(OP_CALL, 0, 1), (RunEnd::Returned, 2));
}

#[test]
fn multivalue_returns() {
    let (s, _) = Smoke::new();
    assert_eq!(s.op(OP_PAIRSUM, 0, 0), (RunEnd::Returned, 16));
}

#[test]
fn traps_report_their_reason() {
    let (s, _) = Smoke::new();
    assert_eq!(s.op(OP_BOOM, 0, 0).0, RunEnd::Trap(Trap::Unreachable));
    // One page of memory: a 4-byte load at 65534 crosses the end.
    assert_eq!(s.op(OP_LOAD, 65534, 0).0, RunEnd::Trap(Trap::MemoryOutOfBounds));
    assert_eq!(s.op(OP_LOAD, 65532, 0).0, RunEnd::Returned);
}

#[test]
fn unbounded_recursion_hits_the_stack_limit_before_the_guard_page() {
    let (s, _) = Smoke::new();
    for (stack, headroom) in [(256 << 10, 32 << 10), (1 << 20, 64 << 10)] {
        let mut depth = 0;
        let r = unsafe { un_smoke_recurse_bounded(s.0, stack, headroom, &mut depth) };
        assert_eq!(RunEnd::from_code(r), RunEnd::StackExhausted, "stack {stack}");
        assert!(depth > 100, "depth {depth} with a {stack}-byte stack");
        eprintln!("recursion depth {depth} on a {stack}-byte stack, {headroom} bytes headroom");
    }
    // A new run on the same instance still works.
    assert_eq!(s.op(OP_CALL, 0, 1), (RunEnd::Returned, 2));
}

/// The smoke module gives the same results on V8 (Node), when Node is
/// installed.
#[test]
fn smoke_module_matches_v8() {
    let Ok(node) = which("node") else {
        eprintln!("node not found; skipping the V8 comparison");
        return;
    };
    let script = format!(
        r#"
const fs = require("fs");
const memory = new WebAssembly.Memory({{ initial: 1 }});
const {{ exports: e }} = new WebAssembly.Instance(new WebAssembly.Module(fs.readFileSync({:?})), {{ env: {{ memory }} }});
const u32 = new Uint32Array(memory.buffer);
const trap = (f) => {{ try {{ f(); return "returned"; }} catch (err) {{ return err.constructor.name; }} }};
console.log(JSON.stringify([u32[4], e.call(0, 41), trap(() => e.call(1, 41)), trap(() => e.call(5, 41)), String(e.pairsum()), trap(() => e.boom()), trap(() => e.load(65534))]));
"#,
        env!("UN_SMOKE_WASM")
    );
    let out = Command::new(node).arg("-e").arg(script).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v8 = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        v8.trim(),
        r#"[12648430,42,"RuntimeError","RuntimeError","16","RuntimeError","RuntimeError"]"#
    );
}

struct Kernel(*mut UnKernel);

impl Kernel {
    /// 1024 pages = 64 MiB, above the kernel's minimum of 175 pages.
    fn new() -> (Kernel, RunEnd) {
        let mut p = ptr::null_mut();
        let r = unsafe { un_kernel_new(1024, &mut p) };
        assert!(!p.is_null());
        (Kernel(p), RunEnd::from_code(r))
    }
    fn banner(&self) -> String {
        let mut buf = vec![0u8; 256];
        let n = unsafe { un_kernel_banner(self.0, buf.as_mut_ptr().cast(), buf.len()) };
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }
}

impl Drop for Kernel {
    fn drop(&mut self) {
        unsafe { un_kernel_free(self.0) }
    }
}

#[test]
fn kernel_instantiates_and_runs_its_start_function() {
    let (k, r) = Kernel::new();
    assert_eq!(r, RunEnd::Returned);
    assert_eq!(unsafe { un_kernel_table_size(k.0) }, 8827);
    let abi = unsafe { un_kernel_abi_version(k.0) };
    assert_ne!(abi, 0);
    let banner = k.banner();
    assert!(banner.starts_with("Linux version 7.3.8"), "banner: {banner:?}");
    eprintln!("kw_abi_version {abi}; {}", banner.trim_end());
}

#[test]
fn kernel_runs_until_its_first_host_import() {
    let (k, _) = Kernel::new();
    let r = RunEnd::from_code(unsafe { un_kernel_run_start(k.0) });
    assert_eq!(r, RunEnd::UnexpectedImport);
    let name = unsafe { CStr::from_ptr(un_last_unexpected_import()) }.to_string_lossy().into_owned();
    assert!(name.starts_with("m8_unkernelImport"), "{name}");
    eprintln!("first import called from _start: {name}");
}

#[test]
fn two_kernels_are_independent() {
    // No static mutable state in the generated code: two instances side by
    // side, then a third after both are gone.
    let (a, _) = Kernel::new();
    let (b, _) = Kernel::new();
    assert_eq!(a.banner(), b.banner());
    let mut size = 0;
    let mem_a = unsafe { un_kernel_memory(a.0, &mut size) };
    let mem_b = unsafe { un_kernel_memory(b.0, &mut size) };
    assert_ne!(mem_a, mem_b);
    drop((a, b));
    let (c, r) = Kernel::new();
    assert_eq!(r, RunEnd::Returned);
    assert!(c.banner().starts_with("Linux version"));
}

#[test]
fn generated_code_has_no_static_mutable_state() {
    let out = Command::new("nm").args(["-m", env!("UN_GEN_LIB")]).output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    let mutable: Vec<&str> = text
        .lines()
        .filter(|l| !l.contains("(undefined)"))
        .filter(|l| l.contains("(__DATA,__data)") || l.contains("(__DATA,__bss)") || l.contains("(__DATA,__common)"))
        .collect();
    assert!(mutable.is_empty(), "writable data in generated code:\n{}", mutable.join("\n"));
}

fn which(cmd: &str) -> Result<std::path::PathBuf, ()> {
    std::env::var_os("PATH")
        .and_then(|paths| std::env::split_paths(&paths).map(|p| p.join(cmd)).find(|p| p.is_file()))
        .ok_or(())
}
