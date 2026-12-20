/* Block devices (design D8, task 4.2), ported from the pinned JS host
 * (core.mjs: BlockHost, DistroDisk, CowDisk; node.mjs: FileDisk, FileBase).
 *
 * Two kinds of disk:
 *  - the distro image: read-only, read with pread (JS: DistroDisk over a
 *    read-only FileDisk);
 *  - an overlay disk: a file read with pread, with every write kept in
 *    memory and never written back (JS: CowDisk over FileBase with no
 *    store). Writes are lost when the UnBlock is freed, so a new boot
 *    starts from the unchanged file.
 *
 * Every request completes before wasm_driver_block_submit returns (the JS
 * host's synchronous path, return value 0), so wasm_driver_block_reap
 * always returns 0. Only the kernel thread calls these. */
#ifndef UN_BLOCK_H
#define UN_BLOCK_H

#include <stddef.h>
#include <stdint.h>

typedef struct UnBlock UnBlock;

enum { UN_BLOCK_MAX_DISKS = 16 }; /* BlockHost: disks.slice(0, 16) */

/* Request ops and info flags, as in core.mjs. */
enum {
    UN_BLOCK_OP_READ = 0,
    UN_BLOCK_OP_WRITE = 1,
    UN_BLOCK_OP_FLUSH = 2,
    UN_BLOCK_OP_DISCARD = 3,
    UN_BLOCK_OP_WRITE_ZEROES = 4,
};
enum {
    UN_BLOCK_F_RO = 1,
    UN_BLOCK_F_FLUSH = 2,
    UN_BLOCK_F_DISCARD = 4,
    UN_BLOCK_F_WRITE_ZEROES = 8,
};

UnBlock* un_block_new(void);
/* Closes every disk's file and drops every overlay write. */
void un_block_free(UnBlock* b);

/* Adds the distro image at `path` as the next device. It must be an erofs
 * or ext4 image (DistroDisk.open's probe). Returns the device index, or -1
 * (cannot open, not a regular file, not a distro image, or 16 disks
 * already). */
int un_block_add_distro(UnBlock* b, const char* path);

/* Adds `path` as an overlay disk (reads from the file, writes in memory).
 * Returns the device index, or -1 (cannot open, not a regular file, or 16
 * disks already). */
int un_block_add_overlay(UnBlock* b, const char* path);

/* The kernel's imports. Guest addresses are 64-bit (memory64). Return
 * values are the JS host's: 0, or -19 (no device), -5 (I/O error or out of
 * range), -30 (read-only), -95 (not supported). A request or info block
 * outside guest memory, which the JS host would trap on, returns -5. */
int32_t un_block_info(UnBlock* b, uint8_t* mem, size_t mem_size, uint32_t dev, uint64_t info);
int32_t un_block_submit(UnBlock* b, uint8_t* mem, size_t mem_size, uint64_t req);
uint64_t un_block_reap(UnBlock* b);

/* For tests: blocks held in memory by overlay disk `dev` (JS overlayBlocks
 * with no store); 0 for other disks. */
size_t un_block_overlay_blocks(const UnBlock* b, uint32_t dev);

#endif
