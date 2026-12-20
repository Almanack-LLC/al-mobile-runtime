/* Standalone WASI fd/args/clocks/random and console module
 * (design D8, task 4.1).
 *
 * Pure C (no Rust frames on kernel fibers, design D2). Ports the pinned JS
 * host's WasiHost and console size semantics from
 * `node-project/node_modules/unkernel/dist/_chunks/core.mjs`. Wired into the
 * kernel import table once task 2.4 (C/Rust import layer) lands. SerialDevice
 * is split into a separate PR. */
#ifndef UN_WASI_H
#define UN_WASI_H

#include <stddef.h>
#include <stdint.h>

#include "un_wait.h"

/* Additional WASI preview1 errno values beyond un_wait.h (matching core.mjs). */
enum {
    UN_WASI_EAGAIN = 6,
    UN_WASI_EMFILE = 24,
    UN_WASI_ENOENT = 44,
    UN_WASI_ENOTDIR = 54,
    UN_WASI_EROFS = 69,
};

enum {
    UN_WASI_FILETYPE_CHARACTER_DEVICE = 2,
    UN_WASI_FILETYPE_DIRECTORY = 3,
    UN_WASI_FILETYPE_REGULAR_FILE = 4,
};

enum {
    UN_WASI_OFLAGS_CREAT = 1,
    UN_WASI_OFLAGS_DIRECTORY = 2,
    UN_WASI_OFLAGS_TRUNC = 8,
};

enum {
    UN_WASI_CLOCK_PROCESS_CPUTIME = 2,
    UN_WASI_CLOCK_THREAD_CPUTIME = 3,
};

typedef struct UnWasi UnWasi;
typedef void (*un_wasi_output_fn)(void* ctx);

/* ---- WASI + console --------------------------------------------------- */

/* Creates a WASI/console host. `cmdline` may be NULL or empty (args become
 * ["vmlinux"]; otherwise ["vmlinux", cmdline]). `wait` may be NULL; when
 * non-NULL, stdin pushes and reads keep `un_wait_set_stdin_queued` in sync. */
UnWasi* un_wasi_new(const char* cmdline, UnWaitState* wait);
void un_wasi_free(UnWasi* w);

/* Optional callback invoked after console stdout bytes are queued, with
 * `w->mu` released (preserving lock order app->mu -> wasi->mu). */
void un_wasi_set_output_cb(UnWasi* w, un_wasi_output_fn cb, void* ctx);

/* Registers a read-only file in preopened dir "/" (fd 3), e.g. "initrd".
 * Must be called before boot (single-threaded setup). Borrows `data` (caller
 * keeps it alive for the UnWasi lifetime). Returns 0 on success, -1 if full
 * or invalid. */
int un_wasi_add_file(UnWasi* w, const char* name, const uint8_t* data, size_t len);

/* Host-side console I/O (thread-safe). */
int un_wasi_push_stdin(UnWasi* w, const uint8_t* data, size_t len);
size_t un_wasi_stdin_queued(UnWasi* w);
size_t un_wasi_console_pending(UnWasi* w);
size_t un_wasi_take_console_out(UnWasi* w, uint8_t* dst, size_t cap);
#ifdef UN_APP_TEST_HOOKS
/* Test-only helper: pushes bytes into the console output queue and fires the
 * output callback with `w->mu` released, just like fd_write(1). */
int un_wasi_push_console_out(UnWasi* w, const uint8_t* data, size_t len);
#endif
size_t un_wasi_stderr_copy(UnWasi* w, char* dst, size_t cap);
void un_wasi_set_console_size(UnWasi* w, uint32_t cols, uint32_t rows);
uint32_t un_wasi_console_size(UnWasi* w);

/* WASI preview1 imports (kernel thread). */
uint32_t un_wasi_args_sizes_get(UnWasi* w, uint8_t* mem, size_t mem_size, uint32_t argc_ptr, uint32_t size_ptr);
uint32_t un_wasi_args_get(UnWasi* w, uint8_t* mem, size_t mem_size, uint32_t argv_ptr, uint32_t buf_ptr);
uint32_t un_wasi_clock_time_get(UnWasi* w, uint8_t* mem, size_t mem_size, uint32_t id, uint64_t precision, uint32_t time_ptr);
uint32_t un_wasi_random_get(uint8_t* mem, size_t mem_size, uint32_t buf_ptr, uint32_t len);
uint32_t un_wasi_fd_write(UnWasi* w, uint8_t* mem, size_t mem_size, uint32_t fd, uint32_t iovs, uint32_t n, uint32_t nwritten_ptr);
uint32_t un_wasi_fd_read(UnWasi* w, uint8_t* mem, size_t mem_size, uint32_t fd, uint32_t iovs, uint32_t n, uint32_t nread_ptr);
uint32_t un_wasi_fd_close(UnWasi* w, uint32_t fd);
uint32_t un_wasi_fd_filestat_get(UnWasi* w, uint8_t* mem, size_t mem_size, uint32_t fd, uint32_t buf_ptr);
uint32_t un_wasi_fd_prestat_get(UnWasi* w, uint8_t* mem, size_t mem_size, uint32_t fd, uint32_t buf_ptr);
uint32_t un_wasi_fd_prestat_dir_name(UnWasi* w, uint8_t* mem, size_t mem_size, uint32_t fd, uint32_t path_ptr, uint32_t len);
uint32_t un_wasi_path_open(
    UnWasi* w,
    uint8_t* mem,
    size_t mem_size,
    uint32_t dirfd,
    uint32_t dirflags,
    uint32_t path_ptr,
    uint32_t path_len,
    uint32_t oflags,
    uint64_t rights_base,
    uint64_t rights_inheriting,
    uint32_t fdflags,
    uint32_t opened_ptr
);

#endif
