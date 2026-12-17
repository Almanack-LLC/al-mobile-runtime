/* The host's only memory-mapping function (design D10). It maps read/write
 * memory and guard pages, never executable memory: no PROT_EXEC, no
 * MAP_JIT. The executable-memory audit (scripts/audit-exec.sh) allows
 * references to mmap/mprotect from this object only. */
#include "un_host.h"

#include <sys/mman.h>
#include <unistd.h>

void* un_platform_map(size_t size) {
    void* p = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    return p == MAP_FAILED ? NULL : p;
}

int un_platform_guard(void* addr, size_t size) {
    return mprotect(addr, size, PROT_NONE);
}

void un_platform_unmap(void* addr, size_t size) {
    munmap(addr, size);
}

size_t un_platform_page_size(void) {
    return (size_t)sysconf(_SC_PAGESIZE);
}
