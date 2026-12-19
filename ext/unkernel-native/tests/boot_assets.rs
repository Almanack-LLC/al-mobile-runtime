//! Task 4.6: bundled boot assets (`unkernel.initrd`, `unkernel.cmdline`) and
//! JS-host override rules (design D1 "Boot assets").

use std::{
    ffi::{CStr, CString},
    process::Command,
    ptr, slice,
};
use unkernel_native::ffi::*;

mod wasm_sections {
    include!("../fixtures/wasm_sections.rs");
}

fn resolve(overrides: Option<&UnBootOverrides>) -> UnBootConfig {
    let mut cfg = UnBootConfig {
        initrd_data: ptr::null(),
        initrd_len: 0,
        cmdline: ptr::null(),
        cmdline_len: 0,
        using_bundled_initrd: 0,
        using_bundled_cmdline: 0,
    };
    let ptr = overrides.map_or(ptr::null(), |o| o as *const UnBootOverrides);
    unsafe { un_boot_resolve(ptr, &mut cfg) };
    cfg
}

fn cfg_cmdline(cfg: &UnBootConfig) -> &str {
    assert!(!cfg.cmdline.is_null());
    let s = unsafe { CStr::from_ptr(cfg.cmdline) }.to_str().unwrap();
    assert_eq!(s.len(), cfg.cmdline_len);
    s
}

#[test]
fn embedded_bytes_match_node_custom_sections() {
    let mut initrd_len = 0usize;
    let initrd_ptr = unsafe { un_bundled_initrd(&mut initrd_len) };
    assert!(!initrd_ptr.is_null());
    assert!(initrd_len > 0);
    let initrd = unsafe { slice::from_raw_parts(initrd_ptr, initrd_len) };

    let mut cmdline_len = 0usize;
    let cmdline_ptr = unsafe { un_bundled_cmdline(&mut cmdline_len) };
    assert!(!cmdline_ptr.is_null());
    assert!(cmdline_len > 0);
    let cmdline = unsafe { slice::from_raw_parts(cmdline_ptr.cast::<u8>(), cmdline_len) };
    assert_eq!(unsafe { *cmdline_ptr.add(cmdline_len) }, 0, "cmdline must be NUL-terminated");

    // Verify exact byte-for-byte match against Node's WebAssembly.Module.customSections.
    let node = which("node").expect("node 24 must be installed to verify customSections parity");
    let script = format!(
        r#"
const fs = require("fs");
const crypto = require("crypto");
const mod = new WebAssembly.Module(fs.readFileSync({:?}));
const initrd = Buffer.from(WebAssembly.Module.customSections(mod, "unkernel.initrd")[0]);
const cmdline = Buffer.from(WebAssembly.Module.customSections(mod, "unkernel.cmdline")[0]);
const sha = (b) => crypto.createHash("sha256").update(b).digest("hex");
console.log(JSON.stringify({{
  initrd_len: initrd.length,
  initrd_sha256: sha(initrd),
  cmdline_len: cmdline.length,
  cmdline_utf8: cmdline.toString("utf8"),
}}));
"#,
        env!("UN_KERNEL_WASM")
    );
    let out = Command::new(node).arg("-e").arg(script).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let json = String::from_utf8(out.stdout).unwrap();
    let cmdline_str = std::str::from_utf8(cmdline).unwrap();

    // Also compute SHA-256 of embedded initrd via openssl/shasum-free pure check?
    // Compare full raw bytes directly via a second quick check: write nothing,
    // just verify length, first/last 64 bytes, and Node's SHA-256 against the
    // embedded slice piped to node stdin!
    let verify_script = format!(
        r#"
const fs = require("fs");
const mod = new WebAssembly.Module(fs.readFileSync({:?}));
const want = Buffer.from(WebAssembly.Module.customSections(mod, "unkernel.initrd")[0]);
const chunks = [];
process.stdin.on("data", (c) => chunks.push(c));
process.stdin.on("end", () => {{
  const got = Buffer.concat(chunks);
  if (!got.equals(want)) {{
    console.error(`mismatch: got ${{got.length}} bytes, want ${{want.length}} bytes`);
    process.exit(1);
  }}
}});
"#,
        env!("UN_KERNEL_WASM")
    );
    let mut child = Command::new(which("node").unwrap())
        .arg("-e")
        .arg(verify_script)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        child.stdin.as_mut().unwrap().write_all(initrd).unwrap();
    }
    let status = child.wait().unwrap();
    assert!(status.success(), "embedded initrd bytes did not match WebAssembly.Module.customSections");

    assert!(json.contains(&format!("\"initrd_len\":{initrd_len}")), "{json}");
    assert!(json.contains(&format!("\"cmdline_len\":{cmdline_len}")), "{json}");
    assert!(json.contains(&format!("\"cmdline_utf8\":\"{cmdline_str}\"")), "{json}");
    eprintln!("bundled initrd: {initrd_len} bytes (byte-for-byte match with Node); cmdline: {cmdline_str:?}");
}

#[test]
fn default_boot_uses_bundled_initrd_and_cmdline() {
    let mut want_initrd_len = 0usize;
    let want_initrd = unsafe { un_bundled_initrd(&mut want_initrd_len) };
    let mut want_cmd_len = 0usize;
    let want_cmd = unsafe { CStr::from_ptr(un_bundled_cmdline(&mut want_cmd_len)) }.to_str().unwrap();

    // NULL overrides and explicit UN_INITRD_BUNDLED with has_disks=0 or 1 both use bundled assets.
    for overrides in [
        None,
        Some(UnBootOverrides {
            initrd_mode: UN_INITRD_BUNDLED,
            initrd_data: ptr::null(),
            initrd_len: 0,
            cmdline: ptr::null(),
            has_disks: 1,
        }),
    ] {
        let cfg = resolve(overrides.as_ref());
        assert_eq!(cfg.initrd_data, want_initrd);
        assert_eq!(cfg.initrd_len, want_initrd_len);
        assert_eq!(cfg_cmdline(&cfg), want_cmd);
        assert_eq!(cfg.using_bundled_initrd, 1);
        assert_eq!(cfg.using_bundled_cmdline, 1);
    }
}

#[test]
fn caller_cmdline_overrides_bundled_cmdline_while_keeping_bundled_initrd() {
    let custom = CString::new("console=hvc0 quiet").unwrap();
    let cfg = resolve(Some(&UnBootOverrides {
        initrd_mode: UN_INITRD_BUNDLED,
        initrd_data: ptr::null(),
        initrd_len: 0,
        cmdline: custom.as_ptr(),
        has_disks: 0,
    }));
    assert_eq!(cfg.using_bundled_initrd, 1);
    assert_eq!(cfg.using_bundled_cmdline, 0);
    assert_eq!(cfg_cmdline(&cfg), "console=hvc0 quiet");

    // Empty non-NULL caller cmdline also wins (JS: opts.cmdline ?? ...).
    let empty = CString::new("").unwrap();
    let cfg2 = resolve(Some(&UnBootOverrides {
        initrd_mode: UN_INITRD_BUNDLED,
        initrd_data: ptr::null(),
        initrd_len: 0,
        cmdline: empty.as_ptr(),
        has_disks: 0,
    }));
    assert_eq!(cfg2.using_bundled_cmdline, 0);
    assert_eq!(cfg_cmdline(&cfg2), "");
}

#[test]
fn caller_initrd_replaces_bundled_and_drops_bundled_cmdline() {
    let custom_initrd = b"custom-initrd-bytes";

    // Custom initrd without caller cmdline falls back to JS rdinit default, NOT bundled cmdline.
    let cfg = resolve(Some(&UnBootOverrides {
        initrd_mode: UN_INITRD_CUSTOM,
        initrd_data: custom_initrd.as_ptr(),
        initrd_len: custom_initrd.len(),
        cmdline: ptr::null(),
        has_disks: 1,
    }));
    assert_eq!(cfg.initrd_data, custom_initrd.as_ptr());
    assert_eq!(cfg.initrd_len, custom_initrd.len());
    assert_eq!(cfg.using_bundled_initrd, 0);
    assert_eq!(cfg.using_bundled_cmdline, 0);
    assert_eq!(cfg_cmdline(&cfg), "console=hvc0 rdinit=/init");

    // Explicit UN_INITRD_NONE with disks attached -> JS root=/dev/wda default.
    let cfg_disk = resolve(Some(&UnBootOverrides {
        initrd_mode: UN_INITRD_NONE,
        initrd_data: ptr::null(),
        initrd_len: 0,
        cmdline: ptr::null(),
        has_disks: 1,
    }));
    assert!(cfg_disk.initrd_data.is_null());
    assert_eq!(cfg_disk.initrd_len, 0);
    assert_eq!(cfg_disk.using_bundled_initrd, 0);
    assert_eq!(cfg_disk.using_bundled_cmdline, 0);
    assert_eq!(cfg_cmdline(&cfg_disk), "console=hvc0 root=/dev/wda rw");

    // Explicit UN_INITRD_NONE with no disks -> JS rdinit default.
    let cfg_nodisk = resolve(Some(&UnBootOverrides {
        initrd_mode: UN_INITRD_NONE,
        initrd_data: ptr::null(),
        initrd_len: 0,
        cmdline: ptr::null(),
        has_disks: 0,
    }));
    assert!(cfg_nodisk.initrd_data.is_null());
    assert_eq!(cfg_cmdline(&cfg_nodisk), "console=hvc0 rdinit=/init");

    // Explicit UN_INITRD_NONE with caller cmdline -> caller cmdline wins.
    let custom_cmd = CString::new("console=hvc0 root=/dev/vda").unwrap();
    let cfg_both = resolve(Some(&UnBootOverrides {
        initrd_mode: UN_INITRD_NONE,
        initrd_data: ptr::null(),
        initrd_len: 0,
        cmdline: custom_cmd.as_ptr(),
        has_disks: 1,
    }));
    assert!(cfg_both.initrd_data.is_null());
    assert_eq!(cfg_cmdline(&cfg_both), "console=hvc0 root=/dev/vda");
}

fn which(cmd: &str) -> Result<std::path::PathBuf, ()> {
    std::env::var_os("PATH")
        .and_then(|paths| std::env::split_paths(&paths).map(|p| p.join(cmd)).find(|p| p.is_file()))
        .ok_or(())
}

#[test]
fn custom_section_scanner_rejects_overflowing_uleb32_and_unbounded_names() {
    let header = b"\0asm\x01\x00\x00\x00";

    // 1. 5th byte has high value bit set (0x10 -> 2^32, overflows u32).
    let mut bad_overflow = header.to_vec();
    bad_overflow.push(0); // custom section id
    bad_overflow.extend_from_slice(&[0x80, 0x80, 0x80, 0x80, 0x10]); // 5th byte 0x10 > 0x0f
    assert_eq!(wasm_sections::find_custom_section(&bad_overflow, "x"), Err("wasm ULEB32 overflow"));

    // 2. 5th byte has continuation bit set (6-byte ULEB128).
    let mut bad_6byte = header.to_vec();
    bad_6byte.push(0);
    bad_6byte.extend_from_slice(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x00]);
    assert_eq!(
        wasm_sections::find_custom_section(&bad_6byte, "x"),
        Err("wasm ULEB32 exceeds 5 bytes")
    );

    // 3. Valid 5-byte u32::MAX (5th byte 0x0f) is not an overflow; fails as truncated section.
    let mut max_u32 = header.to_vec();
    max_u32.push(0);
    max_u32.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0x0f]);
    assert_eq!(wasm_sections::find_custom_section(&max_u32, "x"), Err("truncated wasm section"));

    // 4. Custom-section name ULEB128 runs past the section payload into a following section.
    let mut bleed = header.to_vec();
    bleed.push(0); // custom section id
    bleed.push(1); // section payload is only 1 byte
    bleed.push(0x81); // unterminated ULEB128 inside the 1-byte payload
    // Followed by a valid custom section "x" with payload "ok"
    bleed.extend_from_slice(&[0, 4, 1, b'x', b'o', b'k']);
    assert_eq!(wasm_sections::find_custom_section(&bleed, "x"), Err("truncated wasm ULEB128"));

    // 5. Custom-section name length exceeds the section payload.
    let mut name_past_end = header.to_vec();
    name_past_end.extend_from_slice(&[0, 2, 5, b'a']); // payload len 2, name_len 5
    name_past_end.extend_from_slice(&[0, 4, 1, b'x', b'o', b'k']);
    assert_eq!(
        wasm_sections::find_custom_section(&name_past_end, "x"),
        Err("truncated custom section name")
    );

    // 6. Valid multi-section wasm returns the first matching custom section.
    let mut valid = header.to_vec();
    valid.extend_from_slice(&[0, 6, 1, b'a', b'n', b'o', b'p', b'e']);
    valid.extend_from_slice(&[0, 4, 1, b'x', b'1', b'!']);
    valid.extend_from_slice(&[0, 4, 1, b'x', b'2', b'!']);
    assert_eq!(wasm_sections::find_custom_section(&valid, "x"), Ok(Some(&b"1!"[..])));
    assert_eq!(wasm_sections::find_custom_section(&valid, "missing"), Ok(None));
}
