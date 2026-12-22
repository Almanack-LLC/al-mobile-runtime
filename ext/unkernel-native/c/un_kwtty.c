/* kwtty v1 guest-agent client (design D8, D9, task 4.3).
 * Ported from pinned core.mjs:8073-8940. */
#include "un_kwtty.h"

#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "un_app.h"
#include "un_wait.h"

#define NS_PER_MS 1000000ULL
#define NS_PER_SEC 1000000000ULL
#define OPENED_SIZE 14u
#define RETRY_MS 100ULL
#define DEFAULT_TERM "xterm-256color"
#define DEFAULT_USER "user"
#define DEFAULT_COLS 80u
#define DEFAULT_ROWS 24u

static const char* const TTY_SIGNALS[] = {
    "HUP",  "INT",  "QUIT", "ILL",  "TRAP", "ABRT", "BUS",  "FPE",
    "KILL", "USR1", "SEGV", "USR2", "PIPE", "ALRM", "TERM", "CHLD",
    "CONT", "STOP", "TSTP", "TTIN", "TTOU", "URG",  "XCPU", "XFSZ",
    "VTALRM", "PROF", "WINCH", "IO", "PWR", "SYS",
};

struct UnKwttySession {
    UnVsockConn* conn; /* holds ref on conn (and transitively on UnVsock); no UnApp ptr */
    UnAppSpawnMode mode;
    uint32_t pid;
    uint32_t pts;
    uint32_t features;

    /* Leaf lock for deadline-bounded, cancellable writer-slot acquisition.
     * Never held across blocking I/O or vsock->mu. */
    pthread_mutex_t slot_mu;
    pthread_cond_t slot_cv;
    int writer_busy;
    int cancelled;
    int write_poisoned;

    /* Reader state (single reader thread at a time). */
    pthread_mutex_t read_mu;
    uint8_t* rx_buf;
    size_t rx_cap;
    size_t rx_head;
    size_t rx_len;

    /* Partial DATA/STDERR frame remainder when caller's cap < frame payload. */
    uint8_t* pending_buf;
    size_t pending_off;
    size_t pending_len;
    UnAppProcEventType pending_type;

    int ended;
    UnAppProcEvent end_ev;
};

/* ---- helpers ---------------------------------------------------------- */

static void errf(char* err, size_t n, const char* fmt, ...) {
    if (err == NULL || n == 0) return;
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(err, n, fmt, ap);
    va_end(ap);
}

static uint16_t rd_u16(const uint8_t* p) {
    return (uint16_t)p[0] | ((uint16_t)p[1] << 8);
}

static uint32_t rd_u32(const uint8_t* p) {
    return (uint32_t)p[0]
        | ((uint32_t)p[1] << 8)
        | ((uint32_t)p[2] << 16)
        | ((uint32_t)p[3] << 24);
}

static void wr_u16(uint8_t* p, uint16_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
}

static int cond_init_mono(pthread_cond_t* cv) {
    pthread_condattr_t attr;
    if (pthread_condattr_init(&attr) != 0) return -1;
#if !defined(__APPLE__)
    pthread_condattr_setclock(&attr, CLOCK_MONOTONIC);
#endif
    int rc = pthread_cond_init(cv, &attr);
    pthread_condattr_destroy(&attr);
    return rc == 0 ? 0 : -1;
}

static void cond_timedwait_mono(pthread_cond_t* cv, pthread_mutex_t* mu, uint64_t deadline_ns) {
    if (deadline_ns == UINT64_MAX) {
        pthread_cond_wait(cv, mu);
        return;
    }
    uint64_t now = un_monotonic_ns();
    if (now >= deadline_ns) return;
    uint64_t rem_ns = deadline_ns - now;
    const uint64_t MAX_SLICE = 3600ULL * NS_PER_SEC;
    if (rem_ns > MAX_SLICE) rem_ns = MAX_SLICE;
#if defined(__APPLE__)
    struct timespec rel;
    rel.tv_sec = (time_t)(rem_ns / NS_PER_SEC);
    rel.tv_nsec = (long)(rem_ns % NS_PER_SEC);
    (void)pthread_cond_timedwait_relative_np(cv, mu, &rel);
#else
    uint64_t target = (UINT64_MAX - now < rem_ns) ? UINT64_MAX : now + rem_ns;
    struct timespec abs_ts;
    abs_ts.tv_sec = (time_t)(target / NS_PER_SEC);
    abs_ts.tv_nsec = (long)(target % NS_PER_SEC);
    (void)pthread_cond_timedwait(cv, mu, &abs_ts);
#endif
}

static uint64_t deadline_from_ms(int timeout_ms) {
    if (timeout_ms < 0) return UINT64_MAX;
    if (timeout_ms == 0) return 0;
    uint64_t now = un_monotonic_ns();
    uint64_t add = (uint64_t)timeout_ms * NS_PER_MS;
    return (UINT64_MAX - now < add) ? UINT64_MAX : now + add;
}

static int map_vsock_rc(int rc) {
    switch (rc) {
    case UN_VSOCK_OK: return UN_APP_OK;
    case UN_VSOCK_ENODEV: return UN_APP_ENODEV;
    case UN_VSOCK_EINVAL: return UN_APP_EINVAL;
    case UN_VSOCK_EPIPE: return UN_APP_EPIPE;
    case UN_VSOCK_ECONNABORTED: return UN_APP_ECONNABORTED;
    case UN_VSOCK_ECONNRESET: return UN_APP_ECONNRESET;
    case UN_VSOCK_ETIMEDOUT: return UN_APP_ETIMEDOUT;
    case UN_VSOCK_ECONNREFUSED: return UN_APP_ECONNREFUSED;
    default: return UN_APP_EIO;
    }
}

static int valid_term(const char* s) {
    size_t n = strlen(s);
    if (n < 1 || n > 64) return 0;
    for (size_t i = 0; i < n; i++) {
        unsigned char c = (unsigned char)s[i];
        if (c < 0x20 || c > 0x7e) return 0;
    }
    return 1;
}

static int valid_user(const char* s) {
    size_t n = strlen(s);
    if (n < 1 || n > 64) return 0;
    for (size_t i = 0; i < n; i++) {
        if (s[i] == ':' || s[i] == '\n') return 0;
    }
    return 1;
}

static const char* normalize_signal(const char* sig) {
    if (sig == NULL) return NULL;
    if (strncmp(sig, "SIG", 3) == 0) sig += 3;
    for (size_t i = 0; i < sizeof(TTY_SIGNALS) / sizeof(TTY_SIGNALS[0]); i++) {
        if (strcmp(sig, TTY_SIGNALS[i]) == 0) return TTY_SIGNALS[i];
    }
    return NULL;
}

/* ---- OPEN frame encoding (core.mjs:8211-8257) ------------------------- */

typedef struct {
    uint8_t* data;
    size_t len;
    size_t cap;
    int err;
} Buf;

static void buf_append(Buf* b, const void* src, size_t n) {
    if (b->err) return;
    if (n == 0) return;
    if (b->len + n > b->cap) {
        size_t ncap = b->cap ? b->cap * 2 : 256;
        while (ncap < b->len + n) ncap *= 2;
        uint8_t* nb = realloc(b->data, ncap);
        if (nb == NULL) {
            b->err = 1;
            return;
        }
        b->data = nb;
        b->cap = ncap;
    }
    memcpy(b->data + b->len, src, n);
    b->len += n;
}

static void buf_tlv(Buf* b, uint8_t tag, const void* val, size_t vlen) {
    uint8_t hdr[3];
    hdr[0] = tag;
    wr_u16(hdr + 1, (uint16_t)vlen);
    buf_append(b, hdr, 3);
    buf_append(b, val, vlen);
}

static int validate_spawn_cfg(const UnAppSpawnConfig* cfg, char* err, size_t err_len) {
    if (cfg == NULL) {
        errf(err, err_len, "kwtty: NULL spawn config");
        return UN_APP_EINVAL;
    }
    if (cfg->mode != UN_SPAWN_PTY && cfg->mode != UN_SPAWN_PIPES) {
        errf(err, err_len, "kwtty: invalid spawn mode %d", (int)cfg->mode);
        return UN_APP_EINVAL;
    }
    if (cfg->file == NULL || cfg->file[0] == '\0') {
        errf(err, err_len, "kwtty: the program name is empty");
        return UN_APP_EINVAL;
    }
    if (strlen(cfg->file) > UN_KWTTY_MAX_PAYLOAD) {
        errf(err, err_len, "kwtty: program name is too long");
        return UN_APP_EINVAL;
    }
    if (cfg->argc > 0 && cfg->args == NULL) {
        errf(err, err_len, "kwtty: args is NULL with argc > 0");
        return UN_APP_EINVAL;
    }
    for (size_t i = 0; i < cfg->argc; i++) {
        if (cfg->args[i] == NULL || strlen(cfg->args[i]) > UN_KWTTY_MAX_PAYLOAD) {
            errf(err, err_len, "kwtty: invalid argument at index %zu", i);
            return UN_APP_EINVAL;
        }
    }
    if (cfg->envc > 0 && cfg->env == NULL) {
        errf(err, err_len, "kwtty: env is NULL with envc > 0");
        return UN_APP_EINVAL;
    }
    for (size_t i = 0; i < cfg->envc; i++) {
        const char* kv = cfg->env[i];
        if (kv == NULL) {
            errf(err, err_len, "kwtty: NULL environment variable at index %zu", i);
            return UN_APP_EINVAL;
        }
        const char* eq = strchr(kv, '=');
        if (eq == NULL || eq == kv) {
            errf(err, err_len, "kwtty: environment variable must be non-empty NAME=VAL");
            return UN_APP_EINVAL;
        }
        if (strlen(kv) > UN_KWTTY_MAX_PAYLOAD) {
            errf(err, err_len, "kwtty: environment variable is too long");
            return UN_APP_EINVAL;
        }
    }
    if (cfg->cwd != NULL && (cfg->cwd[0] == '\0' || strlen(cfg->cwd) > UN_KWTTY_MAX_PAYLOAD)) {
        errf(err, err_len, "kwtty: cwd is empty or too long");
        return UN_APP_EINVAL;
    }
    if (cfg->mode == UN_SPAWN_PTY && cfg->term != NULL && !valid_term(cfg->term)) {
        errf(err, err_len, "kwtty: TERM must be 1 to 64 printable ASCII characters");
        return UN_APP_EINVAL;
    }
    if (cfg->user != NULL && !valid_user(cfg->user)) {
        errf(err, err_len, "kwtty: user must be 1 to 64 characters without ':' or newline");
        return UN_APP_EINVAL;
    }
    return UN_APP_OK;
}

static int encode_open_frame(
    const UnAppSpawnConfig* cfg,
    const char* user_str,
    int as_default,
    uint8_t** out_frame,
    size_t* out_len,
    char* err,
    size_t err_len
) {
    Buf b;
    memset(&b, 0, sizeof b);
    uint8_t fhdr[4] = {UN_KWTTY_FRAME_OPEN, 0, 0, 0};
    buf_append(&b, fhdr, 4);

    uint8_t open_hdr[10];
    memset(open_hdr, 0, sizeof open_hdr);
    wr_u16(open_hdr + 0, UN_KWTTY_VERSION);
    if (cfg->mode == UN_SPAWN_PTY) {
        uint16_t cols = cfg->cols ? cfg->cols : DEFAULT_COLS;
        uint16_t rows = cfg->rows ? cfg->rows : DEFAULT_ROWS;
        wr_u16(open_hdr + 2, rows);
        wr_u16(open_hdr + 4, cols);
    }
    buf_append(&b, open_hdr, sizeof open_hdr);

    if (cfg->mode == UN_SPAWN_PTY) {
        const char* term = cfg->term ? cfg->term : DEFAULT_TERM;
        buf_tlv(&b, 1, term, strlen(term));
    }
    for (size_t i = 0; i < cfg->envc; i++) {
        buf_tlv(&b, 2, cfg->env[i], strlen(cfg->env[i]));
    }
    buf_tlv(&b, 131, cfg->file, strlen(cfg->file));
    for (size_t i = 0; i < cfg->argc; i++) {
        buf_tlv(&b, 131, cfg->args[i], strlen(cfg->args[i]));
    }
    if (cfg->cwd != NULL) {
        buf_tlv(&b, 132, cfg->cwd, strlen(cfg->cwd));
    }
    if (cfg->mode == UN_SPAWN_PIPES) {
        buf_tlv(&b, 133, NULL, 0);
    }

    const char* u = user_str ? user_str : "";
    int non_crit = (u[0] == '\0' || strcmp(u, "root") == 0 || strcmp(u, "0") == 0 || as_default);
    uint8_t utag = (uint8_t)(7u | (non_crit ? 0u : 128u));
    buf_tlv(&b, utag, u, strlen(u));

    if (b.err) {
        free(b.data);
        errf(err, err_len, "kwtty: out of memory encoding OPEN frame");
        return UN_APP_EIO;
    }
    size_t payload_len = b.len - 4;
    if (payload_len > UN_KWTTY_MAX_PAYLOAD) {
        free(b.data);
        errf(err, err_len, "kwtty: OPEN frame payload (%zu bytes) exceeds 65535", payload_len);
        return UN_APP_EINVAL;
    }
    wr_u16(b.data + 2, (uint16_t)payload_len);
    *out_frame = b.data;
    *out_len = b.len;
    return UN_APP_OK;
}

/* ---- RX buffer & frame parser ----------------------------------------- */

static int rx_append(UnKwttySession* s, const uint8_t* data, size_t n) {
    if (n == 0) return 0;
    if (s->rx_head > 0 && s->rx_head + s->rx_len + n > s->rx_cap) {
        memmove(s->rx_buf, s->rx_buf + s->rx_head, s->rx_len);
        s->rx_head = 0;
    }
    if (s->rx_head + s->rx_len + n > s->rx_cap) {
        size_t ncap = s->rx_cap ? s->rx_cap * 2 : 8192;
        while (ncap < s->rx_head + s->rx_len + n) ncap *= 2;
        uint8_t* nb = realloc(s->rx_buf, ncap);
        if (nb == NULL) return -1;
        s->rx_buf = nb;
        s->rx_cap = ncap;
    }
    memcpy(s->rx_buf + s->rx_head + s->rx_len, data, n);
    s->rx_len += n;
    return 0;
}

/* Returns 1 if a complete frame is available in rx_buf (and populates out_*),
 * 0 if more bytes are needed. Caller must copy payload before next rx_append. */
static int rx_pop_frame(
    UnKwttySession* s,
    uint8_t* out_type,
    uint8_t* out_flags,
    const uint8_t** out_payload,
    uint16_t* out_len
) {
    if (s->rx_len < 4) return 0;
    const uint8_t* p = s->rx_buf + s->rx_head;
    uint16_t flen = rd_u16(p + 2);
    if (s->rx_len < (size_t)4 + flen) return 0;
    *out_type = p[0];
    *out_flags = p[1];
    *out_payload = p + 4;
    *out_len = flen;
    s->rx_head += (size_t)4 + flen;
    s->rx_len -= (size_t)4 + flen;
    if (s->rx_len == 0) s->rx_head = 0;
    return 1;
}

/* ---- OPEN handshake (connect retry + OPENED) -------------------------- */

static UnKwttySession* open_once(
    UnVsock* vsock,
    const UnAppSpawnConfig* cfg,
    const char* user_str,
    int as_default,
    uint64_t deadline_ns,
    int* out_rc,
    char* err,
    size_t err_len
) {
    uint8_t* open_frame = NULL;
    size_t open_len = 0;
    int rc = encode_open_frame(cfg, user_str, as_default, &open_frame, &open_len, err, err_len);
    if (rc != UN_APP_OK) {
        if (out_rc) *out_rc = rc;
        return NULL;
    }

    /* Connect with 100 ms retry on ECONNREFUSED (core.mjs:8657-8677). */
    UnVsockConn* conn = NULL;
    for (;;) {
        uint64_t now = un_monotonic_ns();
        if (now >= deadline_ns) {
            free(open_frame);
            errf(err, err_len, "kwtty: no terminal server on vsock port %u within timeout", UN_KWTTY_PORT);
            if (out_rc) *out_rc = UN_APP_ETIMEDOUT;
            return NULL;
        }
        uint64_t rem_ms = (deadline_ns - now + NS_PER_MS - 1) / NS_PER_MS;
        int tmo = rem_ms > (uint64_t)INT32_MAX ? INT32_MAX : (int)rem_ms;
        if (tmo < 1) tmo = 1;

        int crc = un_vsock_connect(vsock, UN_KWTTY_PORT, tmo, &conn);
        if (crc == UN_VSOCK_OK) break;
        if (crc == UN_VSOCK_ECONNREFUSED) {
            uint64_t retry_dl = un_monotonic_ns() + RETRY_MS * NS_PER_MS;
            if (retry_dl > deadline_ns) retry_dl = deadline_ns;
            if (un_vsock_wait_retry(vsock, retry_dl) == UN_VSOCK_ECONNABORTED) {
                free(open_frame);
                errf(err, err_len, "kwtty: the kernel exited");
                if (out_rc) *out_rc = UN_APP_ECONNABORTED;
                return NULL;
            }
            continue;
        }
        free(open_frame);
        int mapped = map_vsock_rc(crc);
        if (mapped == UN_APP_ENODEV) {
            errf(err, err_len, "kwtty: vsock is disabled");
        } else if (mapped == UN_APP_ECONNABORTED) {
            errf(err, err_len, "kwtty: the kernel exited");
        } else if (mapped == UN_APP_ETIMEDOUT) {
            errf(err, err_len, "kwtty: no terminal server on vsock port %u within timeout", UN_KWTTY_PORT);
        } else {
            errf(err, err_len, "kwtty: vsock connect failed (%d)", crc);
        }
        if (out_rc) *out_rc = mapped;
        return NULL;
    }

    UnKwttySession* s = calloc(1, sizeof *s);
    if (s == NULL) {
        un_vsock_reset(conn);
        un_vsock_conn_release(conn);
        free(open_frame);
        errf(err, err_len, "kwtty: out of memory");
        if (out_rc) *out_rc = UN_APP_EIO;
        return NULL;
    }
    if (pthread_mutex_init(&s->slot_mu, NULL) != 0
        || cond_init_mono(&s->slot_cv) != 0
        || pthread_mutex_init(&s->read_mu, NULL) != 0) {
        free(s);
        un_vsock_reset(conn);
        un_vsock_conn_release(conn);
        free(open_frame);
        errf(err, err_len, "kwtty: cannot initialize session sync primitives");
        if (out_rc) *out_rc = UN_APP_EIO;
        return NULL;
    }
    s->conn = conn;
    s->mode = cfg->mode;

    /* Send OPEN frame. */
    size_t queued = 0;
    int wrc = un_vsock_write_all_deadline(conn, open_frame, open_len, deadline_ns, &queued);
    free(open_frame);
    if (wrc != UN_VSOCK_OK) {
        int mapped = map_vsock_rc(wrc);
        errf(err, err_len, "kwtty: failed to send OPEN frame (%d)", wrc);
        if (out_rc) *out_rc = mapped;
        un_kwtty_free(s);
        return NULL;
    }

    /* Read frames until OPENED (type 1) or ERROR (type 5) (core.mjs:8678-8705). */
    uint8_t tmp[4096];
    for (;;) {
        uint8_t ftype = 0, fflags = 0;
        const uint8_t* fpay = NULL;
        uint16_t flen = 0;
        while (rx_pop_frame(s, &ftype, &fflags, &fpay, &flen)) {
            if (ftype == UN_KWTTY_FRAME_OPENED) {
                if (flen < OPENED_SIZE) {
                    errf(err, err_len, "kwtty: an OPENED frame of %u bytes", flen);
                    if (out_rc) *out_rc = UN_APP_EPROTO;
                    un_kwtty_free(s);
                    return NULL;
                }
                uint16_t ver = rd_u16(fpay + 0);
                if (ver != UN_KWTTY_VERSION) {
                    errf(err, err_len, "kwtty: guest chose version %u (expected 1)", ver);
                    if (out_rc) *out_rc = UN_APP_EPROTO;
                    un_kwtty_free(s);
                    return NULL;
                }
                s->features = rd_u32(fpay + 2);
                s->pid = rd_u32(fpay + 6);
                s->pts = rd_u32(fpay + 10);
                if (out_rc) *out_rc = UN_APP_OK;
                return s;
            }
            if (ftype == UN_KWTTY_FRAME_ERROR) {
                char msg[256];
                size_t mlen = flen < sizeof(msg) - 1 ? flen : sizeof(msg) - 1;
                if (mlen > 0) memcpy(msg, fpay, mlen);
                msg[mlen] = '\0';
                errf(err, err_len, "kwtty: %s", msg);
                if (out_rc) *out_rc = UN_APP_EREMOTE;
                un_kwtty_free(s);
                return NULL;
            }
            if (ftype == UN_KWTTY_FRAME_DATA || ftype == UN_KWTTY_FRAME_EXIT || (fflags & 1u)) {
                errf(err, err_len, "kwtty: frame type %u before OPENED", ftype);
                if (out_rc) *out_rc = UN_APP_EPROTO;
                un_kwtty_free(s);
                return NULL;
            }
        }

        size_t got = 0;
        int rrc = un_vsock_read_deadline(conn, tmp, sizeof tmp, deadline_ns, &got);
        if (rrc == UN_VSOCK_ETIMEDOUT) {
            errf(err, err_len, "kwtty: timed out waiting for OPENED");
            if (out_rc) *out_rc = UN_APP_ETIMEDOUT;
            un_kwtty_free(s);
            return NULL;
        }
        if (rrc == UN_VSOCK_ECONNABORTED) {
            errf(err, err_len, "kwtty: the kernel exited");
            if (out_rc) *out_rc = UN_APP_ECONNABORTED;
            un_kwtty_free(s);
            return NULL;
        }
        if (rrc != UN_VSOCK_OK || got == 0) {
            errf(err, err_len, "kwtty: the connection was closed/reset before OPENED");
            if (out_rc) *out_rc = UN_APP_ECONNRESET;
            un_kwtty_free(s);
            return NULL;
        }
        if (rx_append(s, tmp, got) != 0) {
            errf(err, err_len, "kwtty: out of memory buffering OPENED");
            if (out_rc) *out_rc = UN_APP_EIO;
            un_kwtty_free(s);
            return NULL;
        }
    }
}

UnKwttySession* un_kwtty_open(
    UnVsock* vsock,
    const UnAppSpawnConfig* cfg,
    un_diag_fn on_diag,
    void* on_diag_ctx,
    int* out_rc,
    char* err,
    size_t err_len
) {
    if (out_rc) *out_rc = UN_APP_OK;
    if (vsock == NULL) {
        errf(err, err_len, "kwtty: NULL vsock");
        if (out_rc) *out_rc = UN_APP_EINVAL;
        return NULL;
    }
    int vrc = validate_spawn_cfg(cfg, err, err_len);
    if (vrc != UN_APP_OK) {
        if (out_rc) *out_rc = vrc;
        return NULL;
    }

    int tmo_ms = (cfg->timeout_ms > 0) ? cfg->timeout_ms : UN_KWTTY_DEFAULT_TIMEOUT_MS;
    uint64_t deadline_ns = deadline_from_ms(tmo_ms);

    /* Explicit user: no default-user cache or fallback. */
    if (cfg->user != NULL) {
        return open_once(vsock, cfg, cfg->user, 0, deadline_ns, out_rc, err, err_len);
    }

    /* Default user cache (core.mjs:8733-8761). */
    int cached = un_vsock_default_user_get(vsock);
    if (cached == 1) {
        return open_once(vsock, cfg, DEFAULT_USER, 1, deadline_ns, out_rc, err, err_len);
    }
    if (cached == 2) {
        return open_once(vsock, cfg, "", 0, deadline_ns, out_rc, err, err_len);
    }

    char attempt_err[256];
    attempt_err[0] = '\0';
    int attempt_rc = UN_APP_OK;
    UnKwttySession* s = open_once(
        vsock, cfg, DEFAULT_USER, 1, deadline_ns, &attempt_rc, attempt_err, sizeof attempt_err
    );
    if (s != NULL) {
        (void)un_vsock_default_user_settle(vsock, 1);
        if (out_rc) *out_rc = UN_APP_OK;
        return s;
    }
    if (attempt_rc == UN_APP_EREMOTE && strcmp(attempt_err, "kwtty: no user " DEFAULT_USER) == 0) {
        if (un_vsock_default_user_settle(vsock, 2) && on_diag != NULL) {
            on_diag(
                on_diag_ctx,
                "[host] distro: the image has no account \"user\", so exec() and spawn() run "
                "programs as root; pass user: \"root\" to run as root without this warning, "
                "or add the account to the image"
            );
        }
        return open_once(vsock, cfg, "", 0, deadline_ns, out_rc, err, err_len);
    }
    errf(err, err_len, "%s", attempt_err);
    if (out_rc) *out_rc = attempt_rc;
    return NULL;
}

/* ---- deadline-bounded, cancellable writer slot ------------------------ */

static int acquire_writer_slot(UnKwttySession* s, uint64_t deadline_ns) {
    pthread_mutex_lock(&s->slot_mu);
    while (s->writer_busy && !s->cancelled && !s->write_poisoned) {
        if (deadline_ns == 0 || (deadline_ns != UINT64_MAX && un_monotonic_ns() >= deadline_ns)) {
            pthread_mutex_unlock(&s->slot_mu);
            return UN_APP_ETIMEDOUT;
        }
        cond_timedwait_mono(&s->slot_cv, &s->slot_mu, deadline_ns);
    }
    if (s->cancelled) {
        pthread_mutex_unlock(&s->slot_mu);
        return UN_APP_ECONNABORTED;
    }
    if (s->write_poisoned) {
        pthread_mutex_unlock(&s->slot_mu);
        return UN_APP_EPIPE;
    }
    s->writer_busy = 1;
    pthread_mutex_unlock(&s->slot_mu);
    return UN_APP_OK;
}

static void release_writer_slot(UnKwttySession* s, int poisoned) {
    pthread_mutex_lock(&s->slot_mu);
    s->writer_busy = 0;
    if (poisoned) s->write_poisoned = 1;
    pthread_cond_broadcast(&s->slot_cv);
    pthread_mutex_unlock(&s->slot_mu);
}

/* Sends one complete kwtty frame atomically under the writer slot.
 * If timeout occurs mid-frame (queued > 0), resets conn and poisons stream. */
static int send_whole_frame(
    UnKwttySession* s,
    uint8_t type,
    uint8_t flags,
    const uint8_t* payload,
    uint16_t len,
    uint64_t deadline_ns
) {
    int arc = acquire_writer_slot(s, deadline_ns);
    if (arc != UN_APP_OK) return arc;

    uint8_t stack_buf[4 + UN_KWTTY_MAX_WRITE];
    uint8_t* frame = stack_buf;
    size_t flen = (size_t)4 + len;
    if (flen > sizeof stack_buf) {
        frame = malloc(flen);
        if (frame == NULL) {
            release_writer_slot(s, 0);
            return UN_APP_EIO;
        }
    }
    frame[0] = type;
    frame[1] = flags;
    wr_u16(frame + 2, len);
    if (len > 0 && payload != NULL) {
        memcpy(frame + 4, payload, len);
    }

    size_t queued = 0;
    int wrc = un_vsock_write_all_deadline(s->conn, frame, flen, deadline_ns, &queued);
    if (frame != stack_buf) free(frame);

    int poisoned = 0;
    if (wrc == UN_VSOCK_ETIMEDOUT && queued > 0) {
        /* Mid-frame timeout: stream framing is broken; reset & poison. */
        un_vsock_reset(s->conn);
        poisoned = 1;
    }
    release_writer_slot(s, poisoned);
    return map_vsock_rc(wrc);
}

/* ---- public session operations ---------------------------------------- */

uint32_t un_kwtty_pid(const UnKwttySession* s) {
    return s ? s->pid : 0;
}

int un_kwtty_write(
    UnKwttySession* s,
    const uint8_t* data,
    size_t len,
    int timeout_ms,
    size_t* written
) {
    if (written != NULL) *written = 0;
    if (s == NULL || (len > 0 && data == NULL)) return UN_APP_EINVAL;
    if (len == 0) return UN_APP_OK;

    uint64_t deadline_ns = deadline_from_ms(timeout_ms);
    size_t off = 0;
    while (off < len) {
        size_t chunk = len - off;
        if (chunk > UN_KWTTY_MAX_WRITE) chunk = UN_KWTTY_MAX_WRITE;
        int rc = send_whole_frame(
            s, UN_KWTTY_FRAME_DATA, 0, data + off, (uint16_t)chunk, deadline_ns
        );
        if (rc != UN_APP_OK) {
            if (written != NULL) *written = off;
            return rc;
        }
        off += chunk;
        if (written != NULL) *written = off;
    }
    return UN_APP_OK;
}

int un_kwtty_close_stdin_deadline(UnKwttySession* s, uint64_t deadline_ns) {
    if (s == NULL || s->mode != UN_SPAWN_PIPES) return UN_APP_EINVAL;
    return send_whole_frame(s, UN_KWTTY_FRAME_EOF, 0, NULL, 0, deadline_ns);
}

int un_kwtty_close_stdin(UnKwttySession* s) {
    return un_kwtty_close_stdin_deadline(s, deadline_from_ms(UN_KWTTY_CTRL_TIMEOUT_MS));
}

int un_kwtty_resize(UnKwttySession* s, uint16_t cols, uint16_t rows) {
    if (s == NULL || s->mode != UN_SPAWN_PTY) return UN_APP_EINVAL;
    uint8_t pay[8];
    memset(pay, 0, sizeof pay);
    wr_u16(pay + 0, rows);
    wr_u16(pay + 2, cols);
    return send_whole_frame(
        s, UN_KWTTY_FRAME_RESIZE, 0, pay, sizeof pay, deadline_from_ms(UN_KWTTY_CTRL_TIMEOUT_MS)
    );
}

int un_kwtty_kill(UnKwttySession* s, const char* signal_name, int timeout_ms) {
    if (s == NULL) return UN_APP_EINVAL;
    const char* norm = normalize_signal(signal_name);
    if (norm == NULL) return UN_APP_EINVAL;
    uint64_t dl = (timeout_ms < 0)
        ? deadline_from_ms(UN_KWTTY_CTRL_TIMEOUT_MS)
        : deadline_from_ms(timeout_ms);
    return send_whole_frame(
        s, UN_KWTTY_FRAME_SIGNAL, 1, (const uint8_t*)norm, (uint16_t)strlen(norm), dl
    );
}

void un_kwtty_cancel(UnKwttySession* s) {
    if (s == NULL) return;
    pthread_mutex_lock(&s->slot_mu);
    s->cancelled = 1;
    pthread_cond_broadcast(&s->slot_cv);
    pthread_mutex_unlock(&s->slot_mu);
    un_vsock_reset(s->conn);
}

static void set_end_locked(UnKwttySession* s, UnAppProcEndKind kind, int exit_code, int sig, int core, const char* msg) {
    if (s->ended) return;
    s->ended = 1;
    memset(&s->end_ev, 0, sizeof s->end_ev);
    s->end_ev.type = UN_PROC_EV_EXIT;
    s->end_ev.end_kind = kind;
    s->end_ev.exit_code = exit_code;
    s->end_ev.signal = sig;
    s->end_ev.core_dumped = core;
    if (kind == UN_PROC_END_EXIT) {
        s->end_ev.status = exit_code & 0xff;
    } else if (kind == UN_PROC_END_SIGNAL) {
        s->end_ev.status = 128 + sig;
    } else {
        s->end_ev.status = 255;
    }
    if (msg != NULL) {
        snprintf(s->end_ev.message, sizeof s->end_ev.message, "%s", msg);
    }
}

int un_kwtty_read(
    UnKwttySession* s,
    uint8_t* buf,
    size_t cap,
    int timeout_ms,
    UnAppProcEvent* ev
) {
    if (ev != NULL) memset(ev, 0, sizeof *ev);
    if (s == NULL || ev == NULL || (cap > 0 && buf == NULL)) return UN_APP_EINVAL;

    uint64_t deadline_ns = deadline_from_ms(timeout_ms);
    uint8_t tmp[4096];

    for (;;) {
        pthread_mutex_lock(&s->read_mu);

        /* 1. Deliver pending partial DATA/STDERR remainder first. */
        if (s->pending_len > s->pending_off) {
            size_t avail = s->pending_len - s->pending_off;
            ev->type = s->pending_type;
            if (cap == 0) {
                ev->len = avail;
            } else {
                size_t n = avail < cap ? avail : cap;
                memcpy(buf, s->pending_buf + s->pending_off, n);
                s->pending_off += n;
                ev->len = n;
                if (s->pending_off == s->pending_len) {
                    free(s->pending_buf);
                    s->pending_buf = NULL;
                    s->pending_off = 0;
                    s->pending_len = 0;
                }
            }
            pthread_mutex_unlock(&s->read_mu);
            return UN_APP_OK;
        }

        /* 2. Parse any complete frames already in rx_buf. */
        uint8_t ftype = 0, fflags = 0;
        const uint8_t* fpay = NULL;
        uint16_t flen = 0;
        while (!s->ended && rx_pop_frame(s, &ftype, &fflags, &fpay, &flen)) {
            if (ftype == UN_KWTTY_FRAME_DATA
                || (ftype == UN_KWTTY_FRAME_STDERR && s->mode == UN_SPAWN_PIPES)) {
                if (flen == 0) continue;
                UnAppProcEventType etype = (ftype == UN_KWTTY_FRAME_STDERR)
                    ? UN_PROC_EV_STDERR
                    : UN_PROC_EV_STDOUT;
                if (cap == 0) {
                    s->pending_buf = malloc(flen);
                    if (s->pending_buf == NULL) {
                        set_end_locked(s, UN_PROC_END_ERROR, 0, 0, 0, "kwtty: out of memory");
                        break;
                    }
                    memcpy(s->pending_buf, fpay, flen);
                    s->pending_off = 0;
                    s->pending_len = flen;
                    s->pending_type = etype;
                    ev->type = etype;
                    ev->len = flen;
                    pthread_mutex_unlock(&s->read_mu);
                    return UN_APP_OK;
                }
                size_t n = flen < cap ? flen : cap;
                memcpy(buf, fpay, n);
                if (n < flen) {
                    size_t rem = flen - n;
                    s->pending_buf = malloc(rem);
                    if (s->pending_buf == NULL) {
                        set_end_locked(s, UN_PROC_END_ERROR, 0, 0, 0, "kwtty: out of memory");
                    } else {
                        memcpy(s->pending_buf, fpay + n, rem);
                        s->pending_off = 0;
                        s->pending_len = rem;
                        s->pending_type = etype;
                    }
                }
                ev->type = etype;
                ev->len = n;
                pthread_mutex_unlock(&s->read_mu);
                return UN_APP_OK;
            }
            if (ftype == UN_KWTTY_FRAME_EXIT) {
                if (flen < 3) {
                    set_end_locked(s, UN_PROC_END_ERROR, 0, 0, 0, "kwtty: short EXIT frame");
                } else if (fpay[0] == 0) {
                    set_end_locked(s, UN_PROC_END_EXIT, (int)fpay[1], 0, 0, NULL);
                } else if (fpay[0] == 1) {
                    set_end_locked(s, UN_PROC_END_SIGNAL, 0, (int)fpay[1], fpay[2] == 1 ? 1 : 0, NULL);
                } else {
                    set_end_locked(s, UN_PROC_END_ERROR, 0, 0, 0, "kwtty: invalid EXIT how");
                }
                break;
            }
            if (ftype == UN_KWTTY_FRAME_ERROR) {
                char msg[256];
                size_t mlen = flen < sizeof(msg) - 1 ? flen : sizeof(msg) - 1;
                if (mlen > 0) memcpy(msg, fpay, mlen);
                msg[mlen] = '\0';
                set_end_locked(s, UN_PROC_END_ERROR, 0, 0, 0, msg);
                break;
            }
            if (ftype == UN_KWTTY_FRAME_OPENED) {
                set_end_locked(s, UN_PROC_END_ERROR, 0, 0, 0, "kwtty: a second OPENED");
                break;
            }
            if (fflags & 1u) {
                char msg[64];
                snprintf(msg, sizeof msg, "kwtty: unknown critical frame (type %u)", ftype);
                set_end_locked(s, UN_PROC_END_ERROR, 0, 0, 0, msg);
                break;
            }
            /* Unknown non-critical frame: ignore. */
        }

        /* 3. If ended, return EXIT immediately (repeated on subsequent calls). */
        if (s->ended) {
            *ev = s->end_ev;
            pthread_mutex_unlock(&s->read_mu);
            return UN_APP_OK;
        }
        pthread_mutex_unlock(&s->read_mu);

        /* 4. Read more raw bytes from vsock OUTSIDE read_mu. */
        size_t got = 0;
        int rrc = un_vsock_read_deadline(s->conn, tmp, sizeof tmp, deadline_ns, &got);
        if (rrc == UN_VSOCK_ETIMEDOUT) {
            ev->type = UN_PROC_EV_NONE;
            return UN_APP_OK;
        }
        pthread_mutex_lock(&s->read_mu);
        if (rrc != UN_VSOCK_OK || got == 0) {
            const char* m = (rrc == UN_VSOCK_ECONNABORTED)
                ? "kwtty: connection aborted"
                : "kwtty: connection closed before EXIT";
            set_end_locked(s, UN_PROC_END_LOST, 0, 0, 0, m);
            *ev = s->end_ev;
            pthread_mutex_unlock(&s->read_mu);
            return UN_APP_OK;
        }
        if (rx_append(s, tmp, got) != 0) {
            set_end_locked(s, UN_PROC_END_ERROR, 0, 0, 0, "kwtty: out of memory");
            *ev = s->end_ev;
            pthread_mutex_unlock(&s->read_mu);
            return UN_APP_OK;
        }
        pthread_mutex_unlock(&s->read_mu);
    }
}

void un_kwtty_free(UnKwttySession* s) {
    if (s == NULL) return;
    if (s->conn != NULL) {
        if (s->ended) {
            un_vsock_close(s->conn);
        } else {
            un_vsock_reset(s->conn);
        }
        un_vsock_conn_release(s->conn);
    }
    free(s->rx_buf);
    free(s->pending_buf);
    pthread_mutex_destroy(&s->read_mu);
    pthread_cond_destroy(&s->slot_cv);
    pthread_mutex_destroy(&s->slot_mu);
    free(s);
}
