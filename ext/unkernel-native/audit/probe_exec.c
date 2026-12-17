/* Positive control for the executable-memory audit (design D10, task
 * 2.5). Built only with UN_AUDIT_PROBE=1; never called. */
#include <stddef.h>
#include <sys/mman.h>

int un_audit_probe_exec(void* addr, size_t len) {
    return mprotect(addr, len, PROT_READ | PROT_EXEC);
}
