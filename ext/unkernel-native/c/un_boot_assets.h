/* Bundled boot assets and JS-host override rules (design D1 "Boot assets",
 * task 4.6).
 *
 * w2c2 drops WebAssembly custom sections. build.rs extracts `unkernel.initrd`
 * and `unkernel.cmdline` from the hash-verified `unkernel.wasm` and embeds
 * them as read-only data (`boot_assets_data.c`). `unkernel.datadisk` (CLI
 * `--data` template) and `unkernel.kernel.smp.kwpatch` (SMP) stay out of N1.
 *
 * Override rules match `bundledBoot` and its caller in
 * `node-project/node_modules/unkernel/dist/_chunks/core.mjs`:
 * - caller's initrd replaces bundled (or disables it with UN_INITRD_NONE);
 * - caller's cmdline wins if provided (non-NULL);
 * - else bundled cmdline is used ONLY while the bundled initrd is in use;
 * - else JS defaults: "console=hvc0 root=/dev/wda rw" when disks are attached
 *   and no initrd is used, otherwise "console=hvc0 rdinit=/init". */
#ifndef UN_BOOT_ASSETS_H
#define UN_BOOT_ASSETS_H

#include <stddef.h>
#include <stdint.h>

typedef enum {
    UN_INITRD_BUNDLED = 0, /* caller did not specify initrd (JS: undefined) */
    UN_INITRD_NONE    = 1, /* caller explicitly disabled initrd (JS: null) */
    UN_INITRD_CUSTOM  = 2, /* caller supplied custom initrd bytes */
} UnInitrdMode;

typedef struct {
    UnInitrdMode initrd_mode;
    const uint8_t* initrd_data; /* used only when initrd_mode == UN_INITRD_CUSTOM */
    size_t initrd_len;
    const char* cmdline;        /* NULL = not specified (JS: undefined); non-NULL wins */
    int has_disks;              /* non-zero if any block disk (including the distro disk) is attached;
                                 * cmdline suffixes (swapArgs, kw.aslr=1) are appended by the app API (task 4.5) */
} UnBootOverrides;

typedef struct {
    const uint8_t* initrd_data; /* NULL if no initrd */
    size_t initrd_len;
    const char* cmdline;        /* always non-NULL, NUL-terminated */
    size_t cmdline_len;
    int using_bundled_initrd;
    int using_bundled_cmdline;
} UnBootConfig;

/* Raw embedded custom sections extracted from the pinned unkernel.wasm. */
const uint8_t* un_bundled_initrd(size_t* len);
const char* un_bundled_cmdline(size_t* len);

/* Resolves effective initrd and cmdline using the JS host's override rules.
 * If `overrides` is NULL, defaults to UN_INITRD_BUNDLED, cmdline=NULL,
 * has_disks=0. */
void un_boot_resolve(const UnBootOverrides* overrides, UnBootConfig* out);

#endif
