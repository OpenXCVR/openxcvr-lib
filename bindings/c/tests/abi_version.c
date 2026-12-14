#include <openxcvr/unified.h>

#include <stdio.h>

int main(void) {
    uint32_t (*get_version)(void) = openxcvr_unified_abi_version;
    uint32_t version = get_version();
    if (version != OPENXCVR_UNIFIED_ABI_VERSION) {
        fprintf(stderr, "Unified ABI version mismatch: library %lu, header %lu\n",
                (unsigned long)version, (unsigned long)OPENXCVR_UNIFIED_ABI_VERSION);
        return 1;
    }
    return 0;
}
