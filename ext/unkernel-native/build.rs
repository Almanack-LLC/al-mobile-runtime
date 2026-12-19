//! Translates the pinned `unkernel.wasm` (and the G1 smoke module) to C with
//! the pinned, patched w2c2, then compiles the result together with the C
//! host layer. See openspec/changes/native-host-w2c2-wasmi (design D1, D11).

use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

mod smoke_module {
    include!("fixtures/smoke_module.rs");
}

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.join("../..").canonicalize().unwrap();
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let pins = Pins::read(&root.join("scripts/env.sh"));

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=fixtures/smoke_module.rs");
    println!("cargo:rerun-if-changed=c");
    println!("cargo:rerun-if-changed=patches");
    println!("cargo:rerun-if-changed=audit");
    println!("cargo:rerun-if-changed={}", root.join("scripts/env.sh").display());
    println!("cargo:rerun-if-env-changed=UNKERNEL_WASM");
    println!("cargo:rerun-if-env-changed=W2C2_DIR");

    // The kernel: checked against the pin before anything is generated.
    let wasm = env::var_os("UNKERNEL_WASM")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("vendor/unkernel.wasm"));
    println!("cargo:rerun-if-changed={}", wasm.display());
    let bytes = fs::read(&wasm).unwrap_or_else(|e| {
        panic!("{}: {e}; run scripts/fetch-unkernel.sh", wasm.display())
    });
    let got = hex(&Sha256::digest(&bytes));
    if got != pins.unkernel_wasm_sha256 {
        panic!(
            "{}: SHA-256 {got} does not match the pin {} (docs/architecture.md section 8)",
            wasm.display(),
            pins.unkernel_wasm_sha256
        );
    }

    // The translator: the pinned commit with this crate's patches.
    let w2c2_dir = env::var_os("W2C2_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("vendor/w2c2"));
    let stamp = w2c2_dir.join(".al-patched");
    println!("cargo:rerun-if-changed={}", stamp.display());
    // The stamp is "<commit> <SHA-256 of the patches concatenated in name
    // order>", written by scripts/fetch-w2c2.sh; both fields must match.
    let mut patch_files: Vec<PathBuf> = fs::read_dir(manifest.join("patches"))
        .expect("patches/")
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let name = p.file_name().unwrap().to_string_lossy();
            name.starts_with("w2c2-") && name.ends_with(".patch")
        })
        .collect();
    patch_files.sort();
    let mut patch_hash = Sha256::new();
    for p in &patch_files {
        patch_hash.update(fs::read(p).unwrap());
    }
    let want = format!("{} {}", pins.w2c2_commit, hex(&patch_hash.finalize()));
    let stamp_text = fs::read_to_string(&stamp).unwrap_or_default();
    if stamp_text.trim() != want {
        panic!(
            "{} is not w2c2 {} with the current patches (stamp {:?}, want {:?}); run scripts/fetch-w2c2.sh",
            w2c2_dir.display(),
            pins.w2c2_commit,
            stamp_text.trim(),
            want
        );
    }
    let w2c2 = w2c2_dir.join("w2c2/w2c2");
    println!("cargo:rerun-if-changed={}", w2c2.display());
    let w2c2_include = w2c2_dir.join("w2c2");

    // Translate.
    let kernel_dir = out.join("kernel");
    translate(&w2c2, &bytes, "unkernel", &kernel_dir, &["-f", "500"]);
    let smoke_dir = out.join("smoke");
    translate(&w2c2, &smoke_module::bytes(), "smoke", &smoke_dir, &[]);
    let imports_c = out.join("kernel_imports.c");
    fs::write(&imports_c, kernel_import_stubs(&kernel_dir.join("unkernel.h"))).unwrap();

    // Extract bundled boot assets (design D1, task 4.6): w2c2 skips custom
    // sections, so embed unkernel.initrd and unkernel.cmdline from the
    // hash-verified kernel as read-only data. unkernel.datadisk (--data
    // template) and unkernel.kernel.smp.kwpatch (SMP) stay out of N1.
    let boot_assets_c = out.join("boot_assets_data.c");
    write_boot_assets_c(&bytes, &boot_assets_c);

    // Compile. The generated code and the host share every define.
    let hooks = manifest.join("c/un_hooks.h");
    let common = |b: &mut cc::Build| {
        b.include(&w2c2_include)
            .include(&kernel_dir)
            .include(&smoke_dir)
            .include(manifest.join("c"))
            .define("W2C2_RUNTIME_CHECKS", "1")
            .flag("-fno-strict-aliasing")
            .flag("-ffp-contract=off")
            .flag("-include")
            .flag(hooks.to_str().unwrap())
            .opt_level(2);
    };
    let mut generated = cc::Build::new();
    common(&mut generated);
    generated.warnings(false).flag_if_supported("-w");
    generated.files(c_files(&kernel_dir)).files(c_files(&smoke_dir));
    generated.compile("unkernel_gen");

    let mut host = cc::Build::new();
    common(&mut host);
    // The frame-walk check (un_fiber_backtrace, task 2.4) follows the
    // frame-pointer chain; both aarch64 ABIs keep it, but say so.
    host.flag("-fno-omit-frame-pointer");
    host.warnings(true)
        .file(manifest.join("c/un_host.c"))
        .file(manifest.join("c/un_platform.c"))
        .file(manifest.join("c/un_smoke.c"))
        .file(manifest.join("c/un_fiber.c"))
        .file(manifest.join("c/un_fiber_test.c"))
        .file(manifest.join("c/un_guest.c"))
        .file(manifest.join("c/un_guest_test.c"))
        .file(manifest.join("c/un_wait.c"))
        .file(manifest.join("c/un_wasi.c"))
        .file(manifest.join("c/un_boot_assets.c"))
        .file(&boot_assets_c)
        .file(&imports_c);
    host.compile("unkernel_host");

    // Assembly: no forced C include (un_hooks.h pulls in C headers).
    cc::Build::new()
        .file(manifest.join("c/un_fiber_aarch64.S"))
        .file(manifest.join("c/un_fiber_test_aarch64.S"))
        .compile("unkernel_asm");

    // Positive control for the executable-memory audit (task 2.5): with
    // UN_AUDIT_PROBE=1 an object that calls mprotect(PROT_EXEC) ships in
    // the binary, and scripts/audit-exec.sh must fail.
    println!("cargo:rustc-check-cfg=cfg(un_audit_probe)");
    println!("cargo:rerun-if-env-changed=UN_AUDIT_PROBE");
    if env::var("UN_AUDIT_PROBE").as_deref() == Ok("1") {
        cc::Build::new().file(manifest.join("audit/probe_exec.c")).compile("unkernel_audit_probe");
        println!("cargo:rustc-cfg=un_audit_probe");
    }

    println!("cargo:rustc-env=UN_GEN_LIB={}", out.join("libunkernel_gen.a").display());
    println!("cargo:rustc-env=UN_SMOKE_WASM={}", smoke_dir.join("smoke.wasm").display());
    println!("cargo:rustc-env=UN_KERNEL_WASM={}", wasm.display());
    println!("cargo:rustc-env=UN_HOST_LIB={}", out.join("libunkernel_host.a").display());
}

/// Runs w2c2 on `bytes`, written as `<name>.wasm` so the generated names use
/// `name`. `-m` prefixes function names so several modules link together.
fn translate(w2c2: &Path, bytes: &[u8], name: &str, dir: &Path, extra: &[&str]) {
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join(format!("{name}.wasm")), bytes).unwrap();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).to_string();
    let status = Command::new(w2c2)
        .current_dir(dir)
        .args(["-m", "-t", &threads])
        .args(extra)
        .arg(format!("{name}.wasm"))
        .arg(format!("{name}.c"))
        .status()
        .unwrap_or_else(|e| panic!("{}: {e}", w2c2.display()));
    assert!(status.success(), "w2c2 failed on {name}.wasm");
}

fn c_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "c"))
        .collect();
    v.sort();
    v
}

/// G1 stand-ins for the kernel's 83 function imports: each one traps with
/// its name. Groups 3 and 4 replace them with the real host (design D2).
fn kernel_import_stubs(header: &Path) -> String {
    let text = fs::read_to_string(header).unwrap();
    let mut out = String::from(
        "/* Generated by build.rs: G1 import stubs. */\n#include \"w2c2_base.h\"\n#include \"unkernel.h\"\n#include \"un_host.h\"\n\n",
    );
    let mut n = 0;
    for line in text.lines() {
        let Some((ret, rest)) = line.split_once(' ') else { continue };
        // With `-m`, imports are named m<len>_<module>Import<...>.
        if !matches!(ret, "U32" | "U64" | "F32" | "F64" | "void") || !rest.starts_with("m8_unkernelImport") {
            continue;
        }
        let Some((name, args)) = rest.split_once('(') else { continue };
        let args = args.trim_end_matches(");");
        let params: Vec<String> = args
            .split(',')
            .enumerate()
            .map(|(k, t)| format!("{} a{k}", t.trim()))
            .collect();
        out += &format!("{ret} {name}({}) {{\n", params.join(", "));
        out += &(1..params.len()).map(|k| format!("    (void)a{k};\n")).collect::<String>();
        out += &format!("    un_unexpected_import(a0, \"{name}\");\n");
        if ret != "void" {
            out += "    return 0;\n";
        }
        out += "}\n\n";
        n += 1;
    }
    assert_eq!(n, 83, "expected 83 function imports in {}", header.display());
    out
}

struct Pins {
    unkernel_wasm_sha256: String,
    w2c2_commit: String,
}

impl Pins {
    fn read(env_sh: &Path) -> Pins {
        let text = fs::read_to_string(env_sh).unwrap();
        let get = |key: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(&format!("{key}=\"")))
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or_else(|| panic!("{key} not pinned in {}", env_sh.display()))
                .to_string()
        };
        Pins { unkernel_wasm_sha256: get("UNKERNEL_WASM_SHA256"), w2c2_commit: get("W2C2_COMMIT") }
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Reads an unsigned LEB128 integer (up to u32) from `bytes` starting at `*pos`.
fn read_uleb32(bytes: &[u8], pos: &mut usize) -> u32 {
    let mut val = 0u32;
    let mut shift = 0u32;
    loop {
        assert!(*pos < bytes.len(), "truncated wasm ULEB128");
        let b = bytes[*pos];
        *pos += 1;
        assert!(shift < 35, "wasm ULEB128 overflow");
        val |= ((b & 0x7f) as u32) << shift;
        if b & 0x80 == 0 {
            return val;
        }
        shift += 7;
    }
}

/// Returns the first custom section with `want_name`, matching
/// `WebAssembly.Module.customSections(module, want_name)[0]`.
fn find_custom_section<'a>(wasm: &'a [u8], want_name: &str) -> Option<&'a [u8]> {
    assert!(wasm.len() >= 8 && &wasm[..8] == b"\0asm\x01\x00\x00\x00", "invalid wasm header");
    let mut pos = 8;
    while pos < wasm.len() {
        let id = wasm[pos];
        pos += 1;
        let len = read_uleb32(wasm, &mut pos) as usize;
        assert!(pos + len <= wasm.len(), "truncated wasm section");
        let end = pos + len;
        if id == 0 {
            let mut inner = pos;
            let name_len = read_uleb32(wasm, &mut inner) as usize;
            assert!(inner + name_len <= end, "truncated custom section name");
            let name = std::str::from_utf8(&wasm[inner..inner + name_len]).expect("utf-8 section name");
            if name == want_name {
                return Some(&wasm[inner + name_len..end]);
            }
        }
        pos = end;
    }
    None
}

/// Emits read-only C definitions for `unkernel.initrd` and `unkernel.cmdline`.
fn write_boot_assets_c(wasm: &[u8], dst: &Path) {
    use std::io::{BufWriter, Write};

    let initrd = find_custom_section(wasm, "unkernel.initrd")
        .expect("pinned unkernel.wasm missing custom section 'unkernel.initrd'");
    let cmdline = find_custom_section(wasm, "unkernel.cmdline")
        .expect("pinned unkernel.wasm missing custom section 'unkernel.cmdline'");
    assert!(!initrd.is_empty(), "unkernel.initrd custom section is empty");
    assert!(!cmdline.is_empty(), "unkernel.cmdline custom section is empty");
    assert!(
        std::str::from_utf8(cmdline).is_ok() && !cmdline.contains(&0),
        "unkernel.cmdline must be valid NUL-free UTF-8"
    );

    let mut w = BufWriter::new(fs::File::create(dst).unwrap());
    writeln!(w, "/* Generated by build.rs from the hash-verified unkernel.wasm (design D1, task 4.6). */").unwrap();
    writeln!(w, "#include <stddef.h>").unwrap();
    writeln!(w, "#include <stdint.h>\n").unwrap();

    writeln!(w, "const size_t un_bundled_initrd_len = {};", initrd.len()).unwrap();
    writeln!(w, "const uint8_t un_bundled_initrd_data[{}] = {{", initrd.len()).unwrap();
    for chunk in initrd.chunks(24) {
        write!(w, "    ").unwrap();
        for &b in chunk {
            write!(w, "0x{b:02x},").unwrap();
        }
        writeln!(w).unwrap();
    }
    writeln!(w, "}};\n").unwrap();

    writeln!(w, "const size_t un_bundled_cmdline_len = {};", cmdline.len()).unwrap();
    writeln!(w, "const char un_bundled_cmdline_data[{}] = {{", cmdline.len() + 1).unwrap();
    write!(w, "    ").unwrap();
    for &b in cmdline {
        write!(w, "(char)0x{b:02x},").unwrap();
    }
    writeln!(w, "0").unwrap();
    writeln!(w, "}};").unwrap();
}
