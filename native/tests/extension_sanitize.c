/* Run the SDK's C and C++ examples under ASan and UBSan. */
#define _GNU_SOURCE
#include "vector2.h"

#include <assert.h>
#include <dlfcn.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>

typedef const v2_extension *(*entry_fn)(void);

typedef struct {
    uint8_t bytes[32];
    size_t used;
} buffer;

static v2_status collect(void *user, const uint8_t *data, size_t len) {
    buffer *output = user;
    if (len > sizeof(output->bytes) - output->used)
        return V2_OUTPUT_LIMIT;
    if (len)
        memcpy(output->bytes + output->used, data, len);
    output->used += len;
    return V2_OK;
}

int main(int argc, char **argv) {
    assert(argc == 3);
    const char *prefixes[] = {"C:fixture", "C++:fixture"};
    for (int i = 0; i < 2; ++i) {
        void *handle = dlopen(argv[i + 1], RTLD_NOW | RTLD_LOCAL);
        assert(handle);
        entry_fn entry = (entry_fn)dlsym(handle, "v2_extension_entry");
        assert(entry);
        const v2_extension *ops = entry();
        assert(ops->abi_version == VECTOR2_EXTENSION_ABI);
        assert(ops->size == sizeof(v2_extension));
        buffer output = {};
        assert(ops->run((const uint8_t *)"fixture", 7, &output, collect) == V2_OK);
        assert(output.used == strlen(prefixes[i]));
        assert(memcmp(output.bytes, prefixes[i], output.used) == 0);
        if (i == 1) {
            assert(ops->run((const uint8_t *)"!", 1, &output, collect) == V2_EXTENSION_FAILED);
            assert(ops->run(NULL, 1, &output, collect) == V2_NULL_ARGUMENT);
        }
        output.used = sizeof(output.bytes);
        assert(ops->run((const uint8_t *)"a", 1, &output, collect) == V2_OUTPUT_LIMIT);
        assert(dlclose(handle) == 0);
    }
    puts("native extension sanitizer driver: all checks passed");
}
