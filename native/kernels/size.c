#include "vector2.h"

uint32_t v2_abi_version(void) {
    return (VECTOR2_ABI_MAJOR << 16) | VECTOR2_ABI_MINOR;
}

v2_status v2_checked_bytes(size_t count, size_t elem_size, size_t *out) {
    if (out == NULL) {
        return V2_NULL_ARGUMENT;
    }
    /* A portable overflow check: MSVC has no <stdckdint.h>. */
    if (elem_size != 0 && count > SIZE_MAX / elem_size) {
        return V2_OVERFLOW;
    }
    *out = count * elem_size;
    return V2_OK;
}
