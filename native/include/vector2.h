/* Vector2API module ABI. Layout and callback declarations match v2-abi. */
#ifndef VECTOR2_H
#define VECTOR2_H

#include <stddef.h>
#include <stdint.h>

#if defined(_WIN32)
#define V2_EXPORT __declspec(dllexport)
#else
#define V2_EXPORT __attribute__((visibility("default")))
#endif

#ifdef __cplusplus
extern "C" {
#endif

#define V2_VERSION UINT32_C(3)
/* The one function a module exports. */
#define V2_ENTRY "v2_module"
#define V2_FLOW_NEXT (UINT32_MAX - UINT32_C(1))
#define V2_FLOW_CLOSE (UINT32_MAX - UINT32_C(2))
#define V2_NOT_FOUND UINT32_MAX
#define V2_FLOW_TAG "flow"
#define V2_GIVEN_TAG "given"

enum {
    V2_NULL = 0, V2_BOOL = 1, V2_INT = 2, V2_FLOAT = 3,
    V2_TEXT = 4, V2_BYTES = 5, V2_LIST = 6
};
enum {
    V2_OK = 0, V2_FAILED = 1, V2_REFUSED = 2, V2_PANICKED = 3, V2_CANCELLED = 4
};
enum { V2_NOTHING = 0, V2_ANSWER_BYTES = 1, V2_ANSWER_CELL = 2 };
enum { V2_NOW = 0, V2_LATER = 1 };
enum { V2_CALL = 0, V2_FLOW = 1 };
enum { V2_LOG_ERROR = 1, V2_LOG_WARN = 2, V2_LOG_INFO = 3 };

typedef struct v2_head {
    uint32_t version;
    uint32_t size;
} v2_head;

typedef struct v2_text {
    const uint8_t *ptr;
    size_t len;
} v2_text;

typedef union v2_word {
    int64_t integer;
    double real;
    const void *ptr;
} v2_word;

typedef struct v2_cell {
    uint32_t kind;
    uint32_t len;
    v2_word word;
} v2_cell;

typedef struct v2_answer {
    uint32_t status;
    uint32_t shape;
    const void *ptr;
    size_t len;
    void *owner;
    void (*free)(void *);
} v2_answer;

typedef struct v2_done {
    uint64_t ticket;
    v2_answer answer;
} v2_done;

typedef void (*v2_done_fn)(void *, v2_done *, size_t);

typedef struct v2_service {
    v2_text name;
    uint32_t kind;
} v2_service;

typedef struct v2_use {
    uint32_t target;
    uint32_t kind;
} v2_use;

/* Set by the engine only while a test client runs the app. `on` not 0: send
   nothing out. `offset`: microseconds that the clock of the test is moved. Both
   are written by another thread, so read them as atomics. */
typedef struct v2_test {
    uint32_t on;
    int64_t offset;
} v2_test;

typedef struct v2_host {
    v2_head head;
    void *self;
    v2_done_fn done;
    void (*log)(void *, uint32_t, v2_text);
    uint32_t (*find)(void *, v2_text, v2_text);
    uint32_t (*start)(void *, uint32_t, const v2_cell *, uint64_t, v2_answer *);
    void (*cancel)(void *, uint64_t);
    const v2_use *uses;
    size_t uses_len;
    /* Added at the end: look at head.size before you read it. NULL outside a test. */
    const v2_test *test;
} v2_host;

typedef struct v2_module_table {
    v2_head head;
    v2_text name;
    v2_text release;
    const v2_service *services;
    size_t services_len;
    void (*check)(const v2_cell *, v2_answer *);
    void *(*open)(const v2_host *, const v2_cell *, uint64_t, v2_answer *);
    uint32_t (*start)(void *, uint32_t, const v2_cell *, uint64_t, v2_answer *);
    void (*cancel)(void *, uint64_t);
    v2_done_fn done;
    void (*stopping)(void *);
    void (*stopped)(void *, uint64_t);
    void (*close)(void *, uint64_t);
    void (*free)(void *);
} v2_module_table;

typedef const v2_module_table *(*v2_entry)(void);

V2_EXPORT const v2_module_table *v2_module(void);

#ifdef __cplusplus
}
#endif
#endif
