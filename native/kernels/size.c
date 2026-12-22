#include <stdckdint.h>

#include "vector2.h"

uint32_t v2_abi_version(void) {
    return (VECTOR2_ABI_MAJOR << 16) | VECTOR2_ABI_MINOR;
}

v2_status v2_checked_bytes(size_t count, size_t elem_size, size_t *out) {
    if (out == NULL) {
        return V2_NULL_ARGUMENT;
    }
    size_t bytes;
    if (ckd_mul(&bytes, count, elem_size)) {
        return V2_OVERFLOW;
    }
    *out = bytes;
    return V2_OK;
}
