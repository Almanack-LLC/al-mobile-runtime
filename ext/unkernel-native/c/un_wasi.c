/* Standalone WASI fd/args/clocks/random and console module
 * (design D8, task 4.1). Pure C, matching core.mjs. */
#include "un_wasi.h"

#include <pthread.h>
#include <stdlib.h>
#include <string.h>

#define MAX_PREOPEN_FILES 16
#define MAX_OPEN_FDS 64
#define STDERR_CAP 4096u

/* ---- byte queue helper ------------------------------------------------ */

typedef struct {
    uint8_t* data;
    size_t head;
    size_t len;
    size_t cap;
} ByteQueue;

static void bq_free(ByteQueue* q) {
    free(q->data);
    memset(q, 0, sizeof *q);
}

static int bq_push(ByteQueue* q, const uint8_t* src, size_t n) {
    if (n == 0) return 0;
    if (q->len > SIZE_MAX - n) return -1;
    size_t need = q->len + n;
    if (need > q->cap) {
        size_t new_cap = q->cap ? q->cap : 4096;
        while (new_cap < need) {
            if (new_cap > SIZE_MAX / 2) return -1;
            new_cap *= 2;
        }
        uint8_t* buf = malloc(new_cap);
        if (buf == NULL) return -1;
        if (q->len > 0) {
            size_t first = q->cap - q->head;
            if (first > q->len) first = q->len;
            memcpy(buf, q->data + q->head, first);
            if (q->len > first) {
                memcpy(buf + first, q->data, q->len - first);
            }
        }
        free(q->data);
        q->data = buf;
        q->head = 0;
        q->cap = new_cap;
    }
    size_t tail = (q->head + q->len) % q->cap;
    size_t first = q->cap - tail;
    if (first > n) first = n;
    memcpy(q->data + tail, src, first);
    if (n > first) {
        memcpy(q->data, src + first, n - first);
    }
    q->len += n;
    return 0;
}

static size_t bq_pop(ByteQueue* q, uint8_t* dst, size_t max) {
    size_t take = max < q->len ? max : q->len;
    if (take == 0) return 0;
    size_t first = q->cap - q->head;
    if (first > take) first = take;
    memcpy(dst, q->data + q->head, first);
    if (take > first) {
        memcpy(dst + first, q->data, take - first);
    }
    q->head = (q->head + take) % q->cap;
    q->len -= take;
    if (q->len == 0) q->head = 0;
    return take;
}

/* ---- guest memory helpers --------------------------------------------- */

static int range_ok(size_t mem_size, uint32_t off, size_t len) {
    return (size_t)off <= mem_size && len <= mem_size - (size_t)off;
}

static uint32_t read_u32_le(const uint8_t* p) {
    return (uint32_t)p[0]
        | ((uint32_t)p[1] << 8)
        | ((uint32_t)p[2] << 16)
        | ((uint32_t)p[3] << 24);
}

static void write_u32_le(uint8_t* p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
    p[2] = (uint8_t)((v >> 16) & 0xffu);
    p[3] = (uint8_t)((v >> 24) & 0xffu);
}

static void write_u64_le(uint8_t* p, uint64_t v) {
    write_u32_le(p, (uint32_t)(v & 0xffffffffULL));
    write_u32_le(p + 4, (uint32_t)(v >> 32));
}

typedef struct {
    uint32_t ptr;
    uint32_t len;
} WasiIov;

#define STACK_IOVS_CAP 16u

/* Snapshots all `n` iovec descriptors and validates every target range before
 * any copy occurs (matching core.mjs `iovecs()` and preventing partial
 * consumption or overlapping-destination corruption). */
static uint32_t snapshot_iovs(
    const uint8_t* mem,
    size_t mem_size,
    uint32_t iovs_off,
    uint32_t n,
    WasiIov* stack_buf,
    WasiIov** out
) {
    if (mem == NULL) return UN_WASI_EFAULT;
    if (n > mem_size / 8 || !range_ok(mem_size, iovs_off, (size_t)n * 8)) {
        return UN_WASI_EFAULT;
    }
    WasiIov* list = stack_buf;
    if (n > STACK_IOVS_CAP) {
        list = malloc((size_t)n * sizeof *list);
        if (list == NULL) return UN_WASI_EINVAL;
    }
    for (uint32_t i = 0; i < n; i++) {
        list[i].ptr = read_u32_le(mem + iovs_off + 8 * i);
        list[i].len = read_u32_le(mem + iovs_off + 8 * i + 4);
        if (!range_ok(mem_size, list[i].ptr, list[i].len)) {
            if (list != stack_buf) free(list);
            return UN_WASI_EFAULT;
        }
    }
    *out = list;
    return UN_WASI_ESUCCESS;
}

/* ---- WASI + console --------------------------------------------------- */

typedef struct {
    char* name;
    const uint8_t* data;
    size_t len;
} PreopenFile;

typedef struct {
    int in_use;
    const uint8_t* data;
    size_t len;
    size_t pos;
} OpenFile;

struct UnWasi {
    pthread_mutex_t mu;
    UnWaitState* wait;
    char* argv[2];
    size_t argv_len[2]; /* includes NUL terminator */
    uint32_t argc;
    uint32_t console_size;

    ByteQueue stdin_q;
    ByteQueue console_out;
    un_wasi_output_fn out_cb;
    void* out_ctx;
    char stderr_buf[STDERR_CAP];
    size_t stderr_len;

    PreopenFile files[MAX_PREOPEN_FILES];
    size_t nfiles;
    OpenFile open_fds[MAX_OPEN_FDS]; /* slots 4..MAX_OPEN_FDS-1 */
};

static char* dup_cstr(const char* s, size_t* len_with_nul) {
    size_t n = strlen(s) + 1;
    char* copy = malloc(n);
    if (copy == NULL) return NULL;
    memcpy(copy, s, n);
    if (len_with_nul != NULL) *len_with_nul = n;
    return copy;
}

UnWasi* un_wasi_new(const char* cmdline, UnWaitState* wait) {
    UnWasi* w = calloc(1, sizeof *w);
    if (w == NULL) return NULL;
    if (pthread_mutex_init(&w->mu, NULL) != 0) {
        free(w);
        return NULL;
    }
    w->wait = wait;
    w->argv[0] = dup_cstr("vmlinux", &w->argv_len[0]);
    if (w->argv[0] == NULL) {
        pthread_mutex_destroy(&w->mu);
        free(w);
        return NULL;
    }
    w->argc = 1;
    if (cmdline != NULL && cmdline[0] != '\0') {
        w->argv[1] = dup_cstr(cmdline, &w->argv_len[1]);
        if (w->argv[1] == NULL) {
            free(w->argv[0]);
            pthread_mutex_destroy(&w->mu);
            free(w);
            return NULL;
        }
        w->argc = 2;
    }
    return w;
}

void un_wasi_free(UnWasi* w) {
    if (w == NULL) return;
    for (uint32_t i = 0; i < w->argc; i++) free(w->argv[i]);
    for (size_t i = 0; i < w->nfiles; i++) free(w->files[i].name);
    bq_free(&w->stdin_q);
    bq_free(&w->console_out);
    pthread_mutex_destroy(&w->mu);
    free(w);
}

int un_wasi_add_file(UnWasi* w, const char* name, const uint8_t* data, size_t len) {
    if (w == NULL || name == NULL || name[0] == '\0' || (len > 0 && data == NULL)) return -1;
    if (w->nfiles >= MAX_PREOPEN_FILES) return -1;
    char* copy = dup_cstr(name, NULL);
    if (copy == NULL) return -1;
    w->files[w->nfiles].name = copy;
    w->files[w->nfiles].data = data;
    w->files[w->nfiles].len = len;
    w->nfiles++;
    return 0;
}

int un_wasi_push_stdin(UnWasi* w, const uint8_t* data, size_t len) {
    if (w == NULL || (len > 0 && data == NULL)) return -1;
    pthread_mutex_lock(&w->mu);
    int rc = bq_push(&w->stdin_q, data, len);
    /* Publish while holding w->mu (lock order: w->mu -> wait->mu) so
     * concurrent push/read cannot publish a stale count to poll_oneoff. */
    if (rc == 0 && w->wait != NULL) {
        un_wait_set_stdin_queued(w->wait, w->stdin_q.len);
    }
    pthread_mutex_unlock(&w->mu);
    return rc;
}

size_t un_wasi_stdin_queued(UnWasi* w) {
    if (w == NULL) return 0;
    pthread_mutex_lock(&w->mu);
    size_t n = w->stdin_q.len;
    pthread_mutex_unlock(&w->mu);
    return n;
}

void un_wasi_set_output_cb(UnWasi* w, un_wasi_output_fn cb, void* ctx) {
    if (w == NULL) return;
    pthread_mutex_lock(&w->mu);
    w->out_cb = cb;
    w->out_ctx = ctx;
    pthread_mutex_unlock(&w->mu);
}

size_t un_wasi_console_pending(UnWasi* w) {
    if (w == NULL) return 0;
    pthread_mutex_lock(&w->mu);
    size_t n = w->console_out.len;
    pthread_mutex_unlock(&w->mu);
    return n;
}

size_t un_wasi_take_console_out(UnWasi* w, uint8_t* dst, size_t cap) {
    if (w == NULL || (cap > 0 && dst == NULL)) return 0;
    pthread_mutex_lock(&w->mu);
    size_t n = bq_pop(&w->console_out, dst, cap);
    pthread_mutex_unlock(&w->mu);
    return n;
}

#ifdef UN_APP_TEST_HOOKS
int un_wasi_push_console_out(UnWasi* w, const uint8_t* data, size_t len) {
    if (w == NULL || (len > 0 && data == NULL)) return -1;
    pthread_mutex_lock(&w->mu);
    int rc = bq_push(&w->console_out, data, len);
    un_wasi_output_fn cb = (rc == 0 && len > 0) ? w->out_cb : NULL;
    void* ctx = w->out_ctx;
    pthread_mutex_unlock(&w->mu);
    if (cb != NULL) cb(ctx);
    return rc;
}
#endif

size_t un_wasi_stderr_copy(UnWasi* w, char* dst, size_t cap) {
    if (w == NULL || dst == NULL || cap == 0) return 0;
    pthread_mutex_lock(&w->mu);
    size_t take = w->stderr_len < cap - 1 ? w->stderr_len : cap - 1;
    memcpy(dst, w->stderr_buf, take);
    dst[take] = '\0';
    pthread_mutex_unlock(&w->mu);
    return take;
}

void un_wasi_set_console_size(UnWasi* w, uint32_t cols, uint32_t rows) {
    if (w == NULL || cols == 0 || rows == 0) return;
    if (cols > 65535u) cols = 65535u;
    if (rows > 65535u) rows = 65535u;
    pthread_mutex_lock(&w->mu);
    w->console_size = (rows << 16) | cols;
    pthread_mutex_unlock(&w->mu);
}

uint32_t un_wasi_console_size(UnWasi* w) {
    if (w == NULL) return 0;
    pthread_mutex_lock(&w->mu);
    uint32_t s = w->console_size;
    pthread_mutex_unlock(&w->mu);
    return s;
}

uint32_t un_wasi_args_sizes_get(UnWasi* w, uint8_t* mem, size_t mem_size, uint32_t argc_ptr, uint32_t size_ptr) {
    if (w == NULL || mem == NULL) return UN_WASI_EFAULT;
    if (!range_ok(mem_size, argc_ptr, 4) || !range_ok(mem_size, size_ptr, 4)) return UN_WASI_EFAULT;
    size_t total = 0;
    for (uint32_t i = 0; i < w->argc; i++) total += w->argv_len[i];
    write_u32_le(mem + argc_ptr, w->argc);
    write_u32_le(mem + size_ptr, (uint32_t)total);
    return UN_WASI_ESUCCESS;
}

uint32_t un_wasi_args_get(UnWasi* w, uint8_t* mem, size_t mem_size, uint32_t argv_ptr, uint32_t buf_ptr) {
    if (w == NULL || mem == NULL) return UN_WASI_EFAULT;
    if (!range_ok(mem_size, argv_ptr, (size_t)w->argc * 4)) return UN_WASI_EFAULT;
    size_t total = 0;
    for (uint32_t i = 0; i < w->argc; i++) total += w->argv_len[i];
    if (!range_ok(mem_size, buf_ptr, total)) return UN_WASI_EFAULT;

    uint32_t cur = buf_ptr;
    for (uint32_t i = 0; i < w->argc; i++) {
        write_u32_le(mem + argv_ptr + 4 * i, cur);
        memcpy(mem + cur, w->argv[i], w->argv_len[i]);
        cur += (uint32_t)w->argv_len[i];
    }
    return UN_WASI_ESUCCESS;
}

uint32_t un_wasi_clock_time_get(
    UnWasi* w,
    uint8_t* mem,
    size_t mem_size,
    uint32_t id,
    uint64_t precision,
    uint32_t time_ptr
) {
    (void)w;
    (void)precision;
    if (id != UN_WASI_CLOCK_REALTIME && id > UN_WASI_CLOCK_THREAD_CPUTIME) return UN_WASI_EINVAL;
    if (mem == NULL || !range_ok(mem_size, time_ptr, 8)) return UN_WASI_EFAULT;
    if (id == UN_WASI_CLOCK_REALTIME) {
        write_u64_le(mem + time_ptr, un_realtime_ns());
        return UN_WASI_ESUCCESS;
    }
    /* Note: when network polling is wired (group 6), poll before reading
     * the monotonic clock, matching core.mjs clock_time_get. */
    write_u64_le(mem + time_ptr, un_monotonic_ns());
    return UN_WASI_ESUCCESS;
}

uint32_t un_wasi_random_get(uint8_t* mem, size_t mem_size, uint32_t buf_ptr, uint32_t len) {
    if (mem == NULL || !range_ok(mem_size, buf_ptr, len)) return UN_WASI_EFAULT;
    if (len > 0) {
        /* Available on macOS, iOS, and Android Bionic (API 24+). */
        arc4random_buf(mem + buf_ptr, len);
    }
    return UN_WASI_ESUCCESS;
}

static void stderr_append(UnWasi* w, const uint8_t* src, size_t n) {
    if (n == 0) return;
    if (n >= STDERR_CAP) {
        memcpy(w->stderr_buf, src + (n - STDERR_CAP), STDERR_CAP);
        w->stderr_len = STDERR_CAP;
        return;
    }
    if (w->stderr_len + n > STDERR_CAP) {
        size_t drop = (w->stderr_len + n) - STDERR_CAP;
        memmove(w->stderr_buf, w->stderr_buf + drop, w->stderr_len - drop);
        w->stderr_len -= drop;
    }
    memcpy(w->stderr_buf + w->stderr_len, src, n);
    w->stderr_len += n;
}

uint32_t un_wasi_fd_write(
    UnWasi* w,
    uint8_t* mem,
    size_t mem_size,
    uint32_t fd,
    uint32_t iovs,
    uint32_t n,
    uint32_t nwritten_ptr
) {
    if (w == NULL || (fd != 1 && fd != 2)) return UN_WASI_EBADF;
    WasiIov stack_iovs[STACK_IOVS_CAP];
    WasiIov* list = NULL;
    uint32_t rc = snapshot_iovs(mem, mem_size, iovs, n, stack_iovs, &list);
    if (rc != UN_WASI_ESUCCESS) return rc;
    if (!range_ok(mem_size, nwritten_ptr, 4)) {
        if (list != stack_iovs) free(list);
        return UN_WASI_EFAULT;
    }
    uint32_t total = 0;
    pthread_mutex_lock(&w->mu);
    for (uint32_t i = 0; i < n; i++) {
        uint32_t p = list[i].ptr;
        uint32_t len = list[i].len;
        if (len == 0) continue;
        if (fd == 1) {
            if (bq_push(&w->console_out, mem + p, len) != 0) {
                un_wasi_output_fn cb = total > 0 ? w->out_cb : NULL;
                void* ctx = w->out_ctx;
                pthread_mutex_unlock(&w->mu);
                if (cb != NULL) cb(ctx);
                if (list != stack_iovs) free(list);
                return UN_WASI_EINVAL;
            }
        } else {
            stderr_append(w, mem + p, len);
        }
        total += len;
    }
    un_wasi_output_fn cb = (fd == 1 && total > 0) ? w->out_cb : NULL;
    void* ctx = w->out_ctx;
    pthread_mutex_unlock(&w->mu);
    if (cb != NULL) cb(ctx);
    if (list != stack_iovs) free(list);
    write_u32_le(mem + nwritten_ptr, total);
    return UN_WASI_ESUCCESS;
}

uint32_t un_wasi_fd_read(
    UnWasi* w,
    uint8_t* mem,
    size_t mem_size,
    uint32_t fd,
    uint32_t iovs,
    uint32_t n,
    uint32_t nread_ptr
) {
    if (w == NULL) return UN_WASI_EBADF;
    int is_stdin = (fd == 0);
    int is_file = (fd >= 4 && fd < MAX_OPEN_FDS && w->open_fds[fd].in_use);
    if (!is_stdin && !is_file) return UN_WASI_EBADF;

    WasiIov stack_iovs[STACK_IOVS_CAP];
    WasiIov* list = NULL;
    uint32_t rc = snapshot_iovs(mem, mem_size, iovs, n, stack_iovs, &list);
    if (rc != UN_WASI_ESUCCESS) return rc;

    if (is_stdin) {
        pthread_mutex_lock(&w->mu);
        if (w->stdin_q.len == 0 && n > 0) {
            pthread_mutex_unlock(&w->mu);
            if (list != stack_iovs) free(list);
            return UN_WASI_EAGAIN;
        }
        if (!range_ok(mem_size, nread_ptr, 4)) {
            pthread_mutex_unlock(&w->mu);
            if (list != stack_iovs) free(list);
            return UN_WASI_EFAULT;
        }
        uint32_t total = 0;
        for (uint32_t i = 0; i < n; i++) {
            size_t got = bq_pop(&w->stdin_q, mem + list[i].ptr, list[i].len);
            total += (uint32_t)got;
            if (got < list[i].len) break;
        }
        /* Publish while holding w->mu (lock order: w->mu -> wait->mu). */
        if (w->wait != NULL) {
            un_wait_set_stdin_queued(w->wait, w->stdin_q.len);
        }
        pthread_mutex_unlock(&w->mu);
        if (list != stack_iovs) free(list);
        if (total == 0 && n > 0) return UN_WASI_EAGAIN;
        write_u32_le(mem + nread_ptr, total);
        return UN_WASI_ESUCCESS;
    }

    if (!range_ok(mem_size, nread_ptr, 4)) {
        if (list != stack_iovs) free(list);
        return UN_WASI_EFAULT;
    }
    OpenFile* f = &w->open_fds[fd];
    uint32_t total = 0;
    for (uint32_t i = 0; i < n; i++) {
        size_t rem = f->len - f->pos;
        size_t take = list[i].len < rem ? list[i].len : rem;
        if (take > 0) {
            memcpy(mem + list[i].ptr, f->data + f->pos, take);
            f->pos += take;
            total += (uint32_t)take;
        }
        if (take < list[i].len) break;
    }
    if (list != stack_iovs) free(list);
    write_u32_le(mem + nread_ptr, total);
    return UN_WASI_ESUCCESS;
}

uint32_t un_wasi_fd_close(UnWasi* w, uint32_t fd) {
    if (w == NULL || fd < 4 || fd >= MAX_OPEN_FDS || !w->open_fds[fd].in_use) {
        return UN_WASI_EBADF;
    }
    memset(&w->open_fds[fd], 0, sizeof w->open_fds[fd]);
    return UN_WASI_ESUCCESS;
}

uint32_t un_wasi_fd_filestat_get(UnWasi* w, uint8_t* mem, size_t mem_size, uint32_t fd, uint32_t buf_ptr) {
    if (w == NULL) return UN_WASI_EBADF;
    uint8_t filetype = 0;
    uint64_t size = 0;
    if (fd <= 2) {
        filetype = UN_WASI_FILETYPE_CHARACTER_DEVICE;
    } else if (fd == 3) {
        filetype = UN_WASI_FILETYPE_DIRECTORY;
    } else if (fd < MAX_OPEN_FDS && w->open_fds[fd].in_use) {
        filetype = UN_WASI_FILETYPE_REGULAR_FILE;
        size = w->open_fds[fd].len;
    } else {
        return UN_WASI_EBADF;
    }
    if (mem == NULL || !range_ok(mem_size, buf_ptr, 64)) return UN_WASI_EFAULT;
    uint8_t* dst = mem + buf_ptr;
    memset(dst, 0, 64);
    dst[16] = filetype;
    write_u64_le(dst + 24, 1);
    write_u64_le(dst + 32, size);
    return UN_WASI_ESUCCESS;
}

uint32_t un_wasi_fd_prestat_get(UnWasi* w, uint8_t* mem, size_t mem_size, uint32_t fd, uint32_t buf_ptr) {
    if (w == NULL || fd != 3) return UN_WASI_EBADF;
    if (mem == NULL || !range_ok(mem_size, buf_ptr, 8)) return UN_WASI_EFAULT;
    write_u32_le(mem + buf_ptr, 0);     /* __WASI_PREOPENTYPE_DIR */
    write_u32_le(mem + buf_ptr + 4, 1); /* strlen("/") */
    return UN_WASI_ESUCCESS;
}

uint32_t un_wasi_fd_prestat_dir_name(
    UnWasi* w,
    uint8_t* mem,
    size_t mem_size,
    uint32_t fd,
    uint32_t path_ptr,
    uint32_t len
) {
    if (w == NULL || fd != 3) return UN_WASI_EBADF;
    if (mem == NULL || !range_ok(mem_size, path_ptr, len)) return UN_WASI_EFAULT;
    if (len > 0) mem[path_ptr] = '/';
    return UN_WASI_ESUCCESS;
}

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
) {
    (void)dirflags;
    (void)rights_base;
    (void)rights_inheriting;
    (void)fdflags;
    if (w == NULL) return UN_WASI_EBADF;
    if (dirfd <= 2 || (dirfd >= 4 && dirfd < MAX_OPEN_FDS && w->open_fds[dirfd].in_use)) {
        return UN_WASI_ENOTDIR;
    }
    if (dirfd != 3) return UN_WASI_EBADF;
    if (oflags & (UN_WASI_OFLAGS_CREAT | UN_WASI_OFLAGS_TRUNC)) return UN_WASI_EROFS;
    if (mem == NULL || !range_ok(mem_size, path_ptr, path_len)) return UN_WASI_EFAULT;

    /* Strip leading "./" and "/" segments (matches core.mjs replace(/^(\.?\/)+/, "")). */
    const uint8_t* p = mem + path_ptr;
    size_t n = path_len;
    while (n > 0) {
        if (p[0] == '/') {
            p++;
            n--;
        } else if (n >= 2 && p[0] == '.' && p[1] == '/') {
            p += 2;
            n -= 2;
        } else {
            break;
        }
    }

    const PreopenFile* found = NULL;
    for (size_t i = 0; i < w->nfiles; i++) {
        size_t flen = strlen(w->files[i].name);
        if (flen == n && memcmp(w->files[i].name, p, n) == 0) {
            found = &w->files[i];
            break;
        }
    }
    if (found == NULL) return UN_WASI_ENOENT;
    if (oflags & UN_WASI_OFLAGS_DIRECTORY) return UN_WASI_ENOTDIR;
    if (!range_ok(mem_size, opened_ptr, 4)) return UN_WASI_EFAULT;

    for (uint32_t fd = 4; fd < MAX_OPEN_FDS; fd++) {
        if (!w->open_fds[fd].in_use) {
            w->open_fds[fd].in_use = 1;
            w->open_fds[fd].data = found->data;
            w->open_fds[fd].len = found->len;
            w->open_fds[fd].pos = 0;
            write_u32_le(mem + opened_ptr, fd);
            return UN_WASI_ESUCCESS;
        }
    }
    return UN_WASI_EMFILE;
}
