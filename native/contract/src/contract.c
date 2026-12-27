#include "vector2.h"

#define LAYOUT(T) sizeof(T), _Alignof(T)
#define AT(T, field) offsetof(T, field)

static const size_t layout[] = {
    LAYOUT(v2_head), AT(v2_head, version), AT(v2_head, size),
    LAYOUT(v2_text), AT(v2_text, ptr), AT(v2_text, len),
    LAYOUT(v2_cell), AT(v2_cell, kind), AT(v2_cell, len), AT(v2_cell, word),
    LAYOUT(v2_answer), AT(v2_answer, status), AT(v2_answer, shape), AT(v2_answer, ptr),
    AT(v2_answer, len), AT(v2_answer, owner), AT(v2_answer, free),
    LAYOUT(v2_done), AT(v2_done, ticket), AT(v2_done, answer),
    LAYOUT(v2_service), AT(v2_service, name), AT(v2_service, kind),
    LAYOUT(v2_use), AT(v2_use, target), AT(v2_use, kind),
    LAYOUT(v2_module_table), AT(v2_module_table, head), AT(v2_module_table, name),
    AT(v2_module_table, release), AT(v2_module_table, services), AT(v2_module_table, services_len),
    AT(v2_module_table, check), AT(v2_module_table, open), AT(v2_module_table, start), AT(v2_module_table, cancel),
    AT(v2_module_table, done), AT(v2_module_table, stopping), AT(v2_module_table, stopped),
    AT(v2_module_table, close), AT(v2_module_table, free),
    LAYOUT(v2_host), AT(v2_host, head), AT(v2_host, self), AT(v2_host, done), AT(v2_host, log),
    AT(v2_host, find), AT(v2_host, start), AT(v2_host, cancel), AT(v2_host, uses), AT(v2_host, uses_len),
    AT(v2_host, test),
    LAYOUT(v2_test), AT(v2_test, on), AT(v2_test, offset),
};
static const uint32_t constants[] = {
    V2_VERSION, V2_NULL, V2_BOOL, V2_INT, V2_FLOAT, V2_TEXT, V2_BYTES, V2_LIST,
    V2_OK, V2_FAILED, V2_REFUSED, V2_PANICKED, V2_CANCELLED,
    V2_NOTHING, V2_ANSWER_BYTES, V2_ANSWER_CELL, V2_NOW, V2_LATER,
    V2_CALL, V2_FLOW, V2_LOG_ERROR, V2_LOG_WARN, V2_LOG_INFO,
    V2_FLOW_NEXT, V2_FLOW_CLOSE, V2_NOT_FOUND,
};

const size_t *fixture_layout(size_t *len) {
    *len = sizeof(layout) / sizeof(layout[0]);
    return layout;
}

const uint32_t *fixture_constants(size_t *len) {
    *len = sizeof(constants) / sizeof(constants[0]);
    return constants;
}

static const v2_cell values[] = {
    {V2_INT, 0, {.integer = -INT64_C(123456789012345)}},
    {V2_BOOL, 0, {.integer = 1}},
    {V2_FLOAT, 0, {.real = 12.5}},
    {V2_TEXT, 3, {.ptr = "ABI"}},
    {V2_BYTES, 3, {.ptr = "\x00\x01\xff"}},
    {V2_NULL, 0, {.integer = 0}},
};
static const v2_cell list = {V2_LIST, sizeof(values) / sizeof(values[0]), {.ptr = values}};
static void release(void *owner) { ++*(int *)owner; }

v2_answer fixture_owned_answer(int *released) {
    return (v2_answer){V2_OK, V2_ANSWER_CELL, &list, 1, released, release};
}

static const char *const names[] = {V2_ENTRY, V2_FLOW_TAG, V2_GIVEN_TAG};

const char *fixture_name(size_t at) { return names[at]; }

/* Every function of the host, called the way a module calls it. */
void fixture_call_host(const v2_host *host) {
    const v2_text service = {(const uint8_t *)"db.run/1", 8};
    const v2_text entry = {(const uint8_t *)"logs", 4};
    v2_answer out = {0};
    host->log(host->self, V2_LOG_WARN, service);
    const uint32_t target = host->find(host->self, service, entry);
    host->start(host->self, target, &list, 7, &out);
    host->cancel(host->self, 8);
}
