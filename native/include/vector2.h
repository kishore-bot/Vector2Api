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
#define VECTOR2_EXTENSION_ABI ((VECTOR2_ABI_MAJOR << 16) | VECTOR2_ABI_MINOR)

#ifdef __cplusplus
extern "C" {
#define V2_NOEXCEPT noexcept
#else
#define V2_NOEXCEPT
#endif

/* Portable C11 and C++20, so GCC, Clang and MSVC all accept this header. */
#if defined(__cplusplus)
#define V2_NODISCARD [[nodiscard]]
#elif defined(__GNUC__) || defined(__clang__)
#define V2_NODISCARD __attribute__((warn_unused_result))
#else
#define V2_NODISCARD
#endif

/* Always 32 bits wide: the ABI fixes the type, not the compiler. */
typedef int32_t v2_status;
enum {
    V2_OK = 0,
    V2_OVERFLOW = 1,
    V2_NULL_ARGUMENT = 2,
    V2_EXTENSION_FAILED = 3,
    V2_OUTPUT_LIMIT = 4
};

/* Borrowed output, copied by the host before returning. Any-thread.
 * The callback, user pointer and input span are live only during run. */
typedef v2_status (*v2_emit_fn)(void *user, const uint8_t *data, size_t len);
typedef v2_status (*v2_run_fn)(const uint8_t *data, size_t len, void *user, v2_emit_fn emit);

typedef struct v2_extension {
    uint32_t abi_version;
    uint32_t size;
    v2_run_fn run;
} v2_extension;

/* Export a descriptor that lives until unloading. Any-thread. */
const v2_extension *v2_extension_entry(void) V2_NOEXCEPT;

/* Returns (major << 16) | minor. */
uint32_t v2_abi_version(void);

/* Writes count * elem_size to *out. Returns V2_OVERFLOW if it does not fit in size_t. */
V2_NODISCARD v2_status v2_checked_bytes(size_t count, size_t elem_size, size_t *out);

/* Writes to *out the index of the first byte that JSON must escape: a control
 * byte below 0x20, '"' or '\\'. Writes len when there is none.
 * data may be NULL only when len is 0. */
V2_NODISCARD v2_status v2_json_first_escape(const uint8_t *data, size_t len, size_t *out);

#ifdef __cplusplus
}
#endif
#undef V2_NOEXCEPT
#undef V2_NODISCARD

#endif /* VECTOR2_H */
