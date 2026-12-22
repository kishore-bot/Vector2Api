/* Vector2API native ABI, version 1.0.
 *
 * Every function returns a v2_status and never throws. Callers must check the
 * status before using an output value. Compatible changes add functions and
 * keep the major version; a changed signature bumps VECTOR2_ABI_MAJOR.
 */
#ifndef VECTOR2_H
#define VECTOR2_H

#include <stddef.h>
#include <stdint.h>

#define VECTOR2_ABI_MAJOR 1
#define VECTOR2_ABI_MINOR 0

#ifdef __cplusplus
extern "C" {
#endif

typedef enum v2_status : int32_t {
    V2_OK = 0,
    V2_OVERFLOW = 1,
    V2_NULL_ARGUMENT = 2,
} v2_status;

/* Returns (major << 16) | minor. */
uint32_t v2_abi_version(void);

/* Writes count * elem_size to *out. Returns V2_OVERFLOW if it does not fit in size_t. */
[[nodiscard]] v2_status v2_checked_bytes(size_t count, size_t elem_size, size_t *out);

/* Writes to *out the index of the first byte that JSON must escape: a control
 * byte below 0x20, '"' or '\\'. Writes len when there is none.
 * data may be NULL only when len is 0. */
[[nodiscard]] v2_status v2_json_first_escape(const uint8_t *data, size_t len, size_t *out);

#ifdef __cplusplus
}
#endif

#endif /* VECTOR2_H */
