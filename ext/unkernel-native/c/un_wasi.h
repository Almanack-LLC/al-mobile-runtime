/* Standalone WASI fd/args/clocks/random, console, and serial module
 * (design D8, task 4.1).
 *
 * Pure C (no Rust frames on kernel fibers, design D2). Ports the pinned JS
 * host's WasiHost and SerialDevice semantics from
 * `node-project/node_modules/unkernel/dist/_chunks/core.mjs`. Wired into the
 * kernel import table once task 2.4 (C/Rust import layer) lands. */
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
typedef struct UnSerial UnSerial;

/* ---- WASI + console --------------------------------------------------- */

/* Creates a WASI/console host. `cmdline` may be NULL or empty (args become
 * ["vmlinux"]; otherwise ["vmlinux", cmdline]). `wait` may be NULL; when
 * non-NULL, stdin pushes and reads keep `un_wait_set_stdin_queued` in sync. */
UnWasi* un_wasi_new(const char* cmdline, UnWaitState* wait);
void un_wasi_free(UnWasi* w);

/* Registers a read-only file in preopened dir "/" (fd 3), e.g. "initrd".
 * Borrows `data` (caller keeps it alive for the UnWasi lifetime). Returns 0
 * on success, -1 if full or invalid. */
int un_wasi_add_file(UnWasi* w, const char* name, const uint8_t* data, size_t len);

/* Host-side console I/O (thread-safe). */
int un_wasi_push_stdin(UnWasi* w, const uint8_t* data, size_t len);
size_t un_wasi_stdin_queued(UnWasi* w);
size_t un_wasi_take_console_out(UnWasi* w, uint8_t* dst, size_t cap);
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

/* ---- Serial device (core.mjs SerialDevice) ---------------------------- */

/* Creates a serial device with `nports` slots (0 = disabled, init returns -19). */
UnSerial* un_serial_new(uint32_t nports);
void un_serial_free(UnSerial* s);

/* Host-side serial control and I/O (thread-safe). */
int un_serial_host_attach(UnSerial* s, uint32_t port, int attached);
int un_serial_host_push_rx(UnSerial* s, uint32_t port, const uint8_t* data, size_t len);
size_t un_serial_host_take_tx(UnSerial* s, uint32_t port, uint8_t* dst, size_t cap);

/* Kernel-side serial imports. */
int32_t un_serial_init(UnSerial* s);
int32_t un_serial_open(UnSerial* s, uint32_t port);
void un_serial_close(UnSerial* s, uint32_t port);
void un_serial_config(UnSerial* s, uint32_t port, uint32_t baud, uint32_t cfg);
int32_t un_serial_write(UnSerial* s, uint8_t* mem, size_t mem_size, uint32_t port, uint32_t buf, int32_t len);
int32_t un_serial_read(UnSerial* s, uint8_t* mem, size_t mem_size, uint32_t port, uint32_t buf, int32_t max);
void un_serial_set_signals(UnSerial* s, uint32_t port, uint32_t signals);
uint32_t un_serial_status(UnSerial* s, uint32_t port);

#endif
