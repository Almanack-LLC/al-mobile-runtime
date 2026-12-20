//! Task 4.2: block devices (c/un_block.{h,c}), checked against the pinned
//! JS host's BlockHost, DistroDisk and CowDisk rules. Run with
//! `mise run n1-test`.

use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};

use unkernel_native::ffi::*;

const OP_READ: u32 = 0;
const OP_WRITE: u32 = 1;
const OP_FLUSH: u32 = 2;
const OP_DISCARD: u32 = 3;
const OP_WRITE_ZEROES: u32 = 4;

/// One boot's block host.
struct Block(*mut UnBlock);

impl Block {
    fn new() -> Self {
        let b = unsafe { un_block_new() };
        assert!(!b.is_null());
        Block(b)
    }
    fn distro(&self, p: &Path) -> i32 {
        let c = CString::new(p.to_str().unwrap()).unwrap();
        unsafe { un_block_add_distro(self.0, c.as_ptr()) }
    }
    fn overlay(&self, p: &Path) -> i32 {
        let c = CString::new(p.to_str().unwrap()).unwrap();
        unsafe { un_block_add_overlay(self.0, c.as_ptr()) }
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        unsafe { un_block_free(self.0) }
    }
}

/// Guest memory with a request at REQ and data buffers above DATA.
const MEM: usize = 1 << 20;
const REQ: usize = 0x100;
const DATA: usize = 0x10000;

struct Guest {
    mem: Vec<u8>,
}

impl Guest {
    fn new() -> Self {
        Guest { mem: vec![0; MEM] }
    }
    /// Writes a request; `segs` are (guest address, length).
    fn req(&mut self, dev: u32, op: u32, sector: u64, bytes: u64, segs: &[(u64, u64)]) {
        let m = &mut self.mem[REQ..];
        m[..32 + 16 * segs.len()].fill(0);
        m[0..4].copy_from_slice(&dev.to_le_bytes());
        m[4..8].copy_from_slice(&op.to_le_bytes());
        m[8..16].copy_from_slice(&sector.to_le_bytes());
        m[16..24].copy_from_slice(&bytes.to_le_bytes());
        m[24..28].copy_from_slice(&(segs.len() as u32).to_le_bytes());
        for (i, &(a, l)) in segs.iter().enumerate() {
            m[32 + 16 * i..40 + 16 * i].copy_from_slice(&a.to_le_bytes());
            m[40 + 16 * i..48 + 16 * i].copy_from_slice(&l.to_le_bytes());
        }
    }
    fn submit(&mut self, b: &Block) -> i32 {
        unsafe { un_block_submit(b.0, self.mem.as_mut_ptr(), self.mem.len(), REQ as u64) }
    }
    /// Reads `len` bytes at byte offset `off` (sector-aligned) into DATA.
    fn read(&mut self, b: &Block, dev: u32, off: u64, len: usize) -> (i32, Vec<u8>) {
        self.mem[DATA..DATA + len].fill(0xAA);
        self.req(dev, OP_READ, off / 512, len as u64, &[(DATA as u64, len as u64)]);
        let rc = self.submit(b);
        (rc, self.mem[DATA..DATA + len].to_vec())
    }
    fn write(&mut self, b: &Block, dev: u32, off: u64, data: &[u8]) -> i32 {
        self.mem[DATA..DATA + data.len()].copy_from_slice(data);
        self.req(dev, OP_WRITE, off / 512, data.len() as u64, &[(DATA as u64, data.len() as u64)]);
        self.submit(b)
    }
}

fn tmp(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("un-block-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    fs::write(&p, bytes).unwrap();
    p
}

/// A fake erofs image: the erofs magic at 1024, then a pattern.
fn fake_erofs(len: usize) -> Vec<u8> {
    let mut v: Vec<u8> = (0..len).map(|i| (i * 7 + i / 4096) as u8).collect();
    v[1024..1028].copy_from_slice(&0xE0F5E1E2u32.to_le_bytes());
    v
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

#[test]
fn distro_disk_info_reads_and_refusals() {
    // 64 KiB + 100 bytes: the size is rounded down to whole sectors.
    let img = fake_erofs(65536 + 100);
    let p = tmp("distro.img", &img);
    let b = Block::new();
    assert_eq!(b.distro(&p), 0);
    let mut g = Guest::new();
    assert_eq!(unsafe { un_block_info(b.0, g.mem.as_mut_ptr(), MEM, 0, 0x40) }, 0);
    assert_eq!(u64::from_le_bytes(g.mem[0x40..0x48].try_into().unwrap()), 65536);
    assert_eq!(u32::from_le_bytes(g.mem[0x48..0x4c].try_into().unwrap()), 1, "DistroDisk flags: read-only");
    assert_eq!(u32::from_le_bytes(g.mem[0x4c..0x50].try_into().unwrap()), 512);
    assert_eq!(unsafe { un_block_info(b.0, g.mem.as_mut_ptr(), MEM, 1, 0x40) }, -19);

    // Reads, including one split over three segments.
    let (rc, got) = g.read(&b, 0, 4096, 8192);
    assert_eq!(rc, 0);
    assert_eq!(got, img[4096..12288]);
    g.req(0, OP_READ, 1, 1536, &[(DATA as u64, 512), (DATA as u64 + 4096, 512), (DATA as u64 + 9000, 512)]);
    assert_eq!(g.submit(&b), 0);
    assert_eq!(g.mem[DATA..DATA + 512], img[512..1024]);
    assert_eq!(g.mem[DATA + 4096..DATA + 4608], img[1024..1536]);
    assert_eq!(g.mem[DATA + 9000..DATA + 9512], img[1536..2048]);

    // Refusals, with the JS host's codes.
    assert_eq!(g.write(&b, 0, 0, &[1; 512]), -30, "write to a read-only disk");
    g.req(0, OP_DISCARD, 0, 4096, &[]);
    assert_eq!(g.submit(&b), -95, "DistroDisk has no discard");
    g.req(0, OP_WRITE_ZEROES, 0, 4096, &[]);
    assert_eq!(g.submit(&b), -95);
    g.req(0, OP_FLUSH, 0, 0, &[]);
    assert_eq!(g.submit(&b), 0, "flush on a disk with no flush succeeds");
    g.req(0, 9, 0, 0, &[]);
    assert_eq!(g.submit(&b), -95, "unknown op");
    assert_eq!(g.read(&b, 0, 65536 - 512, 1024).0, -5, "past the end");
    assert_eq!(g.read(&b, 1, 0, 512).0, -19, "no such device");
    g.req(0, OP_READ, 0, 512, &[(MEM as u64 - 100, 512)]);
    assert_eq!(g.submit(&b), -5, "a segment outside guest memory");
    assert_eq!(unsafe { un_block_submit(b.0, g.mem.as_mut_ptr(), MEM, MEM as u64 - 8) }, -5, "request outside memory");
    assert_eq!(unsafe { un_block_reap(b.0) }, 0, "every request completes in submit");
    assert_eq!(fs::read(&p).unwrap(), img);
}

#[test]
fn only_erofs_or_ext4_images_are_distro_disks() {
    let b = Block::new();
    assert_eq!(b.distro(&tmp("plain.img", &[0u8; 8192])), -1);
    let mut ext4 = vec![0u8; 8192];
    ext4[1080..1082].copy_from_slice(&0xEF53u16.to_le_bytes());
    assert_eq!(b.distro(&tmp("ext4.img", &ext4)), 0);
    assert_eq!(b.distro(Path::new("/nonexistent/disk.img")), -1);
    assert_eq!(b.overlay(&std::env::temp_dir()), -1, "a directory is not a disk");
    for _ in 1..16 {
        assert!(b.distro(&tmp("ext4.img", &ext4)) > 0);
    }
    assert_eq!(b.distro(&tmp("ext4.img", &ext4)), -1, "16 disks at most");
}

#[test]
fn overlay_writes_stay_in_memory_and_a_reboot_drops_them() {
    let img = pattern(64 * 1024, 3);
    let p = tmp("overlay.img", &img);
    let mut g = Guest::new();
    {
        let b = Block::new();
        assert_eq!(b.overlay(&p), 0);
        assert_eq!(unsafe { un_block_info(b.0, g.mem.as_mut_ptr(), MEM, 0, 0x40) }, 0);
        assert_eq!(u32::from_le_bytes(g.mem[0x48..0x4c].try_into().unwrap()), 14, "CowDisk flags");

        // A partial block (read-modify-write), a whole block, and a write
        // across a block boundary.
        let mut want = img.clone();
        for (off, len, seed) in [(512u64, 1024usize, 9u8), (8192, 4096, 10), (4096 * 3 - 512, 1536, 11)] {
            let data = pattern(len, seed);
            assert_eq!(g.write(&b, 0, off, &data), 0);
            want[off as usize..off as usize + len].copy_from_slice(&data);
        }
        let (rc, got) = g.read(&b, 0, 0, img.len());
        assert_eq!(rc, 0);
        assert_eq!(got, want);
        assert_eq!(unsafe { un_block_overlay_blocks(b.0, 0) }, 3, "blocks 0, 2 and 3 are in memory");

        // Write-zeroes: whole blocks become zero, the partial ends too.
        g.req(0, OP_WRITE_ZEROES, (4096 * 4 + 512) / 512, 4096 * 2, &[]);
        assert_eq!(g.submit(&b), 0);
        want[4096 * 4 + 512..4096 * 6 + 512].fill(0);
        g.req(0, OP_DISCARD, 4096 * 10 / 512, 4096, &[]);
        assert_eq!(g.submit(&b), 0);
        want[4096 * 10..4096 * 11].fill(0);
        let (rc, got) = g.read(&b, 0, 0, img.len());
        assert_eq!(rc, 0);
        assert_eq!(got, want);
        g.req(0, OP_FLUSH, 0, 0, &[]);
        assert_eq!(g.submit(&b), 0);

        // The file itself never changes.
        assert_eq!(fs::read(&p).unwrap(), img);
    }
    // A new boot starts from the unchanged file.
    let b = Block::new();
    assert_eq!(b.overlay(&p), 0);
    let (rc, got) = g.read(&b, 0, 0, img.len());
    assert_eq!(rc, 0);
    assert_eq!(got, img);
    assert_eq!(unsafe { un_block_overlay_blocks(b.0, 0) }, 0);
}

#[test]
fn an_overlay_write_gathers_its_segments_first() {
    let img = pattern(16 * 1024, 5);
    let p = tmp("gather.img", &img);
    let b = Block::new();
    assert_eq!(b.overlay(&p), 0);
    let mut g = Guest::new();
    // Two segments, the second one the same memory as the first.
    g.mem[DATA..DATA + 512].fill(0x5A);
    g.req(0, OP_WRITE, 2, 1024, &[(DATA as u64, 512), (DATA as u64, 512)]);
    assert_eq!(g.submit(&b), 0);
    let (_, got) = g.read(&b, 0, 1024, 1024);
    assert_eq!(got, vec![0x5A; 1024]);
    // A write whose segments are all empty writes nothing and succeeds.
    g.req(0, OP_WRITE, 2, 0, &[(DATA as u64, 0), (DATA as u64, 0)]);
    assert_eq!(g.submit(&b), 0);
    assert_eq!(unsafe { un_block_overlay_blocks(b.0, 0) }, 1);
    // A write whose segments run past the disk is refused.
    g.req(0, OP_WRITE, 30, 512, &[(DATA as u64, 2048)]);
    assert_eq!(g.submit(&b), -5);
    assert_eq!(fs::read(&p).unwrap(), img);
}

/// A FIFO is refused at once, without waiting for a writer to open it.
#[test]
fn a_fifo_is_refused_without_blocking() {
    let p = std::env::temp_dir().join(format!("unkernel-block-{}-fifo", std::process::id()));
    let _ = fs::remove_file(&p);
    let c = CString::new(p.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let (tx, rx) = std::sync::mpsc::channel();
    let q = p.clone();
    std::thread::spawn(move || {
        let b = Block::new();
        tx.send((b.overlay(&q), b.distro(&q))).unwrap();
    });
    let got = rx.recv_timeout(std::time::Duration::from_secs(5));
    let _ = fs::remove_file(&p);
    assert_eq!(got.expect("adding a FIFO blocked"), (-1, -1));
}

/// The pinned distro image (fetched by `mise run n1-fetch`): probed as
/// erofs, read back byte-for-byte, and unchanged after the guest tries to
/// write it.
#[test]
fn the_pinned_alpine_image_is_a_read_only_distro_disk() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/alpine.erofs");
    assert!(p.exists(), "{} is missing: run `mise run n1-fetch`", p.display());
    let img = fs::read(&p).unwrap();
    let b = Block::new();
    assert_eq!(b.distro(&p), 0);
    let mut g = Guest::new();
    let (rc, got) = g.read(&b, 0, 0, 65536);
    assert_eq!(rc, 0);
    assert_eq!(got, img[..65536]);
    assert_eq!(g.write(&b, 0, 4096, &[0xFF; 4096]), -30);
    assert_eq!(fs::read(&p).unwrap(), img);
}
