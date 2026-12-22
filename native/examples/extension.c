#include "vector2.h"

#ifndef TEST_ABI
#define TEST_ABI VECTOR2_EXTENSION_ABI
#endif
#ifndef TEST_SIZE
#define TEST_SIZE sizeof(v2_extension)
#endif
#ifndef TEST_RUN
#define TEST_RUN copy
#endif

#ifndef TEST_NULL_RUN
static v2_status copy(const uint8_t *data, size_t len, void *user, v2_emit_fn emit) {
    v2_status status = emit(user, (const uint8_t *)"C:", 2);
    if (status != V2_OK)
        return status;
    return emit(user, data, len);
}
#endif

const v2_extension *v2_extension_entry(void) {
    static const v2_extension extension = {TEST_ABI, TEST_SIZE, TEST_RUN};
    return &extension;
}
