/* Standalone driver for the ASan and UBSan run. Built by sanitize.sh. */
#include <stdio.h>
#include <stdlib.h>

#include "vector2.h"

static unsigned long long state = 0x9e3779b97f4a7c15ull;

static unsigned long long next_random(void) {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    return state;
}

static int failures = 0;

#define EXPECT(cond)                                                    \
    do {                                                                \
        if (!(cond)) {                                                  \
            fprintf(stderr, "%s:%d: failed: %s\n", __FILE__, __LINE__, #cond); \
            failures++;                                                 \
        }                                                               \
    } while (0)

int main(void) {
    EXPECT(v2_abi_version() == ((1u << 16) | 0u));

    size_t out = 0;
    EXPECT(v2_checked_bytes(3, 4, &out) == V2_OK && out == 12);
    EXPECT(v2_checked_bytes(SIZE_MAX, 2, &out) == V2_OVERFLOW);
    EXPECT(v2_checked_bytes(1, 1, NULL) == V2_NULL_ARGUMENT);

    EXPECT(v2_json_first_escape(NULL, 0, &out) == V2_OK && out == 0);
    EXPECT(v2_json_first_escape(NULL, 3, &out) == V2_NULL_ARGUMENT);
    EXPECT(v2_json_first_escape((const uint8_t *)"ab", 2, NULL) == V2_NULL_ARGUMENT);

    /* Random buffers, each sized exactly so ASan sees any overrun. */
    for (int round = 0; round < 20000; round++) {
        size_t len = (size_t)(next_random() % 257);
        uint8_t *buffer = malloc(len == 0 ? 1 : len);
        if (buffer == NULL) {
            return 2;
        }
        size_t expected = len;
        for (size_t i = 0; i < len; i++) {
            buffer[i] = (uint8_t)next_random();
        }
        for (size_t i = 0; i < len; i++) {
            if (buffer[i] < 0x20 || buffer[i] == '"' || buffer[i] == '\\') {
                expected = i;
                break;
            }
        }
        size_t index = 0;
        EXPECT(v2_json_first_escape(buffer, len, &index) == V2_OK);
        EXPECT(index == expected);
        free(buffer);
    }

    if (failures != 0) {
        fprintf(stderr, "%d failure(s)\n", failures);
        return 1;
    }
    printf("sanitize driver: all checks passed\n");
    return 0;
}
