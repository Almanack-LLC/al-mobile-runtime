/* Block devices (task 4.2); see un_block.h. */
#include "un_block.h"

#include <errno.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define BLOCK 4096u        /* CowDisk's block (BLOCK$1) */
#define SECTOR 512u
#define REQ_SEGS 32u
#define EROFS_MAGIC 0xE0F5E1E2u
#define EXT4_MAGIC 0xEF53u

enum { E_NODEV = -19, E_IO = -5, E_ROFS = -30, E_NOTSUP = -95 };

/* An overlay block: a 4096-byte buffer, or ZERO (zeroed by write-zeroes or
 * discard over a non-zero base, as CowDisk's ZERO marker). */
static uint8_t ZERO_MARK;
#define ZERO (&ZERO_MARK)

typedef struct {
    uint64_t key; /* block index + 1; 0 = empty slot */
    uint8_t* data;
} Slot;

typedef struct {
    int fd;
    uint64_t size;   /* bytes, whole sectors */
    uint32_t flags;
    int read_only;
    int overlay;
    /* Overlay blocks: open addressing, never removed (CowDisk's mem). */
    Slot* slots;
    size_t cap, count;
} Disk;

struct UnBlock {
    Disk disks[UN_BLOCK_MAX_DISKS];
    size_t ndisks;
};

UnBlock* un_block_new(void) {
    return calloc(1, sizeof(UnBlock));
}

void un_block_free(UnBlock* b) {
    if (b == NULL) return;
    for (size_t i = 0; i < b->ndisks; i++) {
        Disk* d = &b->disks[i];
        close(d->fd);
        for (size_t j = 0; j < d->cap; j++) {
            if (d->slots[j].key != 0 && d->slots[j].data != ZERO) free(d->slots[j].data);
        }
        free(d->slots);
    }
    free(b);
}

/* ---- overlay map ------------------------------------------------------ */

static size_t slot_of(const Disk* d, uint64_t key) {
    size_t i = (size_t)((key * 0x9E3779B97F4A7C15ull) >> 17) & (d->cap - 1);
    while (d->slots[i].key != 0 && d->slots[i].key != key) i = (i + 1) & (d->cap - 1);
    return i;
}

static uint8_t* ov_get(const Disk* d, uint64_t blk) {
    if (d->cap == 0) return NULL;
    const Slot* s = &d->slots[slot_of(d, blk + 1)];
    return s->key != 0 ? s->data : NULL;
}

static int ov_grow(Disk* d) {
    size_t cap = d->cap ? d->cap * 2 : 256;
    Slot* slots = calloc(cap, sizeof(Slot));
    if (slots == NULL) return -1;
    Slot* old = d->slots;
    size_t old_cap = d->cap;
    d->slots = slots;
    d->cap = cap;
    for (size_t i = 0; i < old_cap; i++) {
        if (old[i].key != 0) d->slots[slot_of(d, old[i].key)] = old[i];
    }
    free(old);
    return 0;
}

/* Sets block `blk` to `data` (a buffer the map now owns, or ZERO). */
static int ov_set(Disk* d, uint64_t blk, uint8_t* data) {
    if ((d->count + 1) * 4 > d->cap * 3 && ov_grow(d) != 0) return -1;
    Slot* s = &d->slots[slot_of(d, blk + 1)];
    if (s->key == 0) {
        s->key = blk + 1;
        d->count++;
    } else if (s->data != ZERO) {
        free(s->data);
    }
    s->data = data;
    return 0;
}

/* ---- file reads -------------------------------------------------------- */

/* Reads [off, off + len) of the file; bytes past its end read as zero
 * (node.mjs readFd / readAt). */
static int pread_full(int fd, uint8_t* dst, size_t len, uint64_t off) {
    size_t done = 0;
    while (done < len) {
        ssize_t n = pread(fd, dst + done, len - done, (off_t)(off + done));
        if (n < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (n == 0) {
            memset(dst + done, 0, len - done);
            break;
        }
        done += (size_t)n;
    }
    return 0;
}

/* The current content of overlay block `blk` into `dst` (BLOCK bytes). */
static int ov_current(const Disk* d, uint64_t blk, uint8_t* dst) {
    uint8_t* v = ov_get(d, blk);
    if (v == ZERO) {
        memset(dst, 0, BLOCK);
        return 0;
    }
    if (v != NULL) {
        memcpy(dst, v, BLOCK);
        return 0;
    }
    /* CowDisk reads min(BLOCK, size - b*BLOCK) from the base; the rest of
     * the block is zero. */
    uint64_t at = blk * BLOCK;
    size_t n = at >= d->size ? 0 : (d->size - at < BLOCK ? (size_t)(d->size - at) : BLOCK);
    memset(dst + n, 0, BLOCK - n);
    return pread_full(d->fd, dst, n, at);
}

/* ---- disks ------------------------------------------------------------- */

static int add_disk(UnBlock* b, const char* path, int overlay, int probe) {
    if (b == NULL || path == NULL || b->ndisks >= UN_BLOCK_MAX_DISKS) return -1;
    /* O_NONBLOCK so that opening a FIFO cannot wait for a writer before
     * the type check rejects it; regular files ignore the flag, which is
     * cleared again before any read. */
    int fd = open(path, O_RDONLY | O_CLOEXEC | O_NONBLOCK);
    if (fd < 0) return -1;
    struct stat st;
    int fl;
    if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) || st.st_size < 0 || (fl = fcntl(fd, F_GETFL)) < 0 ||
        fcntl(fd, F_SETFL, fl & ~O_NONBLOCK) != 0) {
        close(fd);
        return -1;
    }
    uint64_t size = (uint64_t)st.st_size / SECTOR * SECTOR; /* sectors() */
    if (probe) {
        uint8_t head[1160];
        if (size < sizeof head || pread_full(fd, head, sizeof head, 0) != 0) {
            close(fd);
            return -1;
        }
        uint32_t erofs = (uint32_t)head[1024] | (uint32_t)head[1025] << 8 | (uint32_t)head[1026] << 16 |
                         (uint32_t)head[1027] << 24;
        uint32_t ext4 = (uint32_t)head[1080] | (uint32_t)head[1081] << 8;
        if (erofs != EROFS_MAGIC && ext4 != EXT4_MAGIC) {
            close(fd);
            return -1;
        }
    }
    Disk* d = &b->disks[b->ndisks];
    memset(d, 0, sizeof *d);
    d->fd = fd;
    d->size = size;
    d->overlay = overlay;
    d->read_only = !overlay;
    /* DistroDisk: flags = 1 (its inner FileDisk's direct-read flag, 16,
     * only serves secondary CPUs, which N1 does not run). CowDisk: 14. */
    d->flags = overlay ? (UN_BLOCK_F_FLUSH | UN_BLOCK_F_DISCARD | UN_BLOCK_F_WRITE_ZEROES) : UN_BLOCK_F_RO;
    return (int)b->ndisks++;
}

int un_block_add_distro(UnBlock* b, const char* path) {
    return add_disk(b, path, 0, 1);
}

int un_block_add_overlay(UnBlock* b, const char* path) {
    return add_disk(b, path, 1, 0);
}

size_t un_block_overlay_blocks(const UnBlock* b, uint32_t dev) {
    if (b == NULL || dev >= b->ndisks || !b->disks[dev].overlay) return 0;
    return b->disks[dev].count;
}

/* ---- guest memory ------------------------------------------------------ */

static int in_mem(size_t mem_size, uint64_t addr, uint64_t len) {
    return addr <= mem_size && len <= mem_size - addr;
}

static uint32_t rd32(const uint8_t* p) {
    return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

static uint64_t rd64(const uint8_t* p) {
    return (uint64_t)rd32(p) | (uint64_t)rd32(p + 4) << 32;
}

static void wr32(uint8_t* p, uint32_t v) {
    for (int i = 0; i < 4; i++) p[i] = (uint8_t)(v >> (8 * i));
}

static void wr64(uint8_t* p, uint64_t v) {
    wr32(p, (uint32_t)v);
    wr32(p + 4, (uint32_t)(v >> 32));
}

int32_t un_block_info(UnBlock* b, uint8_t* mem, size_t mem_size, uint32_t dev, uint64_t info) {
    if (b == NULL || dev >= b->ndisks) return E_NODEV;
    if (!in_mem(mem_size, info, 16)) return E_IO;
    const Disk* d = &b->disks[dev];
    wr64(mem + info, d->size);
    wr32(mem + info + 8, d->flags);
    wr32(mem + info + 12, SECTOR); /* d.blockSize ?? 512 */
    return 0;
}

/* ---- requests ---------------------------------------------------------- */

typedef struct {
    uint8_t* p;
    uint64_t len;
} Seg;

/* Reads [off, off + len) of an overlay disk into `dst` (CowDisk.read). */
static int ov_read(const Disk* d, uint64_t off, uint8_t* dst, uint64_t len) {
    while (len > 0) {
        uint64_t blk = off / BLOCK, in = off % BLOCK;
        uint64_t n = BLOCK - in < len ? BLOCK - in : len;
        uint8_t* v = ov_get(d, blk);
        if (v == ZERO) memset(dst, 0, n);
        else if (v != NULL) memcpy(dst, v + in, n);
        else if (pread_full(d->fd, dst, n, off) != 0) return -1;
        off += n;
        dst += n;
        len -= n;
    }
    return 0;
}

/* Writes `src` at `off` into the overlay (CowDisk #writeNow): a whole block
 * replaces it; part of a block is read, changed and kept. */
static int ov_write(Disk* d, uint64_t off, const uint8_t* src, uint64_t len) {
    while (len > 0) {
        uint64_t blk = off / BLOCK, in = off % BLOCK;
        uint64_t n = BLOCK - in < len ? BLOCK - in : len;
        uint8_t* v = ov_get(d, blk);
        if (v == NULL || v == ZERO) {
            uint8_t* fresh = malloc(BLOCK);
            if (fresh == NULL) return -1;
            if (n < BLOCK && ov_current(d, blk, fresh) != 0) {
                free(fresh);
                return -1;
            }
            if (ov_set(d, blk, fresh) != 0) {
                free(fresh);
                return -1;
            }
            v = fresh;
        }
        if (src != NULL) memcpy(v + in, src, n);
        else memset(v + in, 0, n);
        off += n;
        if (src != NULL) src += n;
        len -= n;
    }
    return 0;
}

/* CowDisk.writeZeroes (and discard): whole blocks become ZERO; the partial
 * blocks at either end are written with zeros. The base is a file, never
 * all-zero, so a ZERO block is kept rather than dropped. */
static int ov_write_zeroes(Disk* d, uint64_t off, uint64_t len) {
    if (len == 0) return 0;
    uint64_t f0 = (off + BLOCK - 1) / BLOCK, f1 = (off + len) / BLOCK;
    if (f0 >= f1) return ov_write(d, off, NULL, len);
    for (uint64_t blk = f0; blk < f1; blk++) {
        if (ov_set(d, blk, ZERO) != 0) return -1;
    }
    if (off < f0 * BLOCK && ov_write(d, off, NULL, f0 * BLOCK - off) != 0) return -1;
    if (off + len > f1 * BLOCK && ov_write(d, f1 * BLOCK, NULL, off + len - f1 * BLOCK) != 0) return -1;
    return 0;
}

int32_t un_block_submit(UnBlock* b, uint8_t* mem, size_t mem_size, uint64_t req) {
    if (b == NULL || !in_mem(mem_size, req, REQ_SEGS)) return E_IO;
    const uint8_t* r = mem + req;
    uint32_t dev = rd32(r), op = rd32(r + 4), nseg = rd32(r + 24);
    uint64_t sector = rd64(r + 8), bytes = rd64(r + 16);
    if (dev >= b->ndisks) return E_NODEV;
    Disk* d = &b->disks[dev];
    if (sector > UINT64_MAX / SECTOR) return E_IO;
    uint64_t off = sector * SECTOR;
    if (op != UN_BLOCK_OP_FLUSH && (off > d->size || bytes > d->size - off)) return E_IO;

    /* Segments, for reads and writes: each must lie in guest memory (the JS
     * host's subarray would silently shorten one that does not). */
    Seg segs_small[16];
    Seg* segs = segs_small;
    uint64_t total = 0;
    if (op == UN_BLOCK_OP_READ || op == UN_BLOCK_OP_WRITE) {
        if (!in_mem(mem_size, req + REQ_SEGS, (uint64_t)nseg * 16)) return E_IO;
        if (nseg > 16 && (segs = malloc((size_t)nseg * sizeof(Seg))) == NULL) return E_IO;
        for (uint32_t i = 0; i < nseg; i++) {
            uint64_t a = rd64(r + REQ_SEGS + 16 * i), l = rd64(r + REQ_SEGS + 16 * i + 8);
            if (!in_mem(mem_size, a, l)) {
                if (segs != segs_small) free(segs);
                return E_IO;
            }
            if (l > UINT64_MAX - total) {
                if (segs != segs_small) free(segs);
                return E_IO;
            }
            segs[i].p = mem + a;
            segs[i].len = l;
            total += l;
        }
    }

    int32_t rc = 0;
    switch (op) {
    case UN_BLOCK_OP_READ: {
        /* The segments' total decides how much is read, as in the JS host;
         * past the end of the file it reads zeros. */
        uint64_t at = off;
        for (uint32_t i = 0; i < nseg && rc == 0; i++) {
            int e = d->overlay ? ov_read(d, at, segs[i].p, segs[i].len)
                               : pread_full(d->fd, segs[i].p, segs[i].len, at);
            if (e != 0) rc = E_IO;
            at += segs[i].len;
        }
        break;
    }
    case UN_BLOCK_OP_WRITE: {
        if (d->read_only) {
            rc = E_ROFS;
            break;
        }
        /* The overlay holds only blocks inside the disk. */
        if (total > d->size - off) {
            rc = E_IO;
            break;
        }
        /* JS gathers the segments first: copy them out before writing, so
         * a segment that overlaps another cannot change what is written. */
        if (total == 0) break; /* nothing to write (all segments empty) */
        uint8_t* data = malloc((size_t)total);
        if (data == NULL) {
            rc = E_IO;
            break;
        }
        uint64_t o = 0;
        for (uint32_t i = 0; i < nseg; i++) {
            memcpy(data + o, segs[i].p, segs[i].len);
            o += segs[i].len;
        }
        if (ov_write(d, off, data, total) != 0) rc = E_IO;
        free(data);
        break;
    }
    case UN_BLOCK_OP_FLUSH:
        break; /* DistroDisk has no flush; CowDisk with no store has nothing to save */
    case UN_BLOCK_OP_DISCARD:
    case UN_BLOCK_OP_WRITE_ZEROES:
        if (!d->overlay) {
            rc = E_NOTSUP;
            break;
        }
        if (ov_write_zeroes(d, off, bytes) != 0) rc = E_IO;
        break;
    default:
        rc = E_NOTSUP;
    }
    if (segs != segs_small) free(segs);
    return rc;
}

uint64_t un_block_reap(UnBlock* b) {
    (void)b;
    return 0;
}
