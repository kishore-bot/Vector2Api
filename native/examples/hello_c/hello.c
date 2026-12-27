#include "vector2.h"

#include <stdlib.h>

typedef struct {
    const v2_host *host;
} instance;

static const uint8_t greeting[] = "\"Hello from C\"";
static const uint8_t code[] = "no_service";
static const uint8_t message[] = "Unknown service";
static const v2_cell error_fields[] = {
    {V2_TEXT, sizeof(code) - 1, {.ptr = code}},
    {V2_TEXT, sizeof(message) - 1, {.ptr = message}},
};
static const v2_cell error = {V2_LIST, 2, {.ptr = error_fields}};
static const v2_cell memory_error = {V2_LIST, 2, {.ptr = (const v2_cell[]){
    {V2_TEXT, 9, {.ptr = "no_memory"}},
    {V2_TEXT, sizeof("Cannot allocate an instance") - 1, {.ptr = "Cannot allocate an instance"}},
}}};

static v2_answer empty(void) {
    return (v2_answer){.status = V2_OK, .shape = V2_NOTHING};
}

static void release_static(void *p) { (void)p; }

static void tell(const v2_host *host, uint64_t ticket, v2_answer answer) {
    v2_done done = {.ticket = ticket, .answer = answer};
    host->done(host->self, &done, 1);
}

static void check(const v2_cell *settings, v2_answer *out) {
    (void)settings;
    *out = empty();
}

static void *open_instance(const v2_host *host, const v2_cell *settings, uint64_t ticket, v2_answer *out) {
    (void)settings;
    instance *self = malloc(sizeof(*self));
    if (!self) {
        *out = (v2_answer){V2_FAILED, V2_ANSWER_CELL, &memory_error, 1, NULL, release_static};
        return NULL;
    }
    self->host = host;
    tell(host, ticket, empty());
    return self;
}

static uint32_t start(void *self, uint32_t service, const v2_cell *args, uint64_t ticket, v2_answer *out) {
    (void)self;
    (void)args;
    (void)ticket;
    if (service == 0) {
        *out = (v2_answer){V2_OK, V2_ANSWER_BYTES, greeting, sizeof(greeting) - 1, NULL, release_static};
    } else {
        *out = (v2_answer){V2_REFUSED, V2_ANSWER_CELL, &error, 1, NULL, release_static};
    }
    return V2_NOW;
}

static void answer_lifecycle(void *self, uint64_t ticket) {
    tell(((instance *)self)->host, ticket, empty());
}

static void cancel(void *self, uint64_t ticket) { (void)self; (void)ticket; }
static void stopping(void *self) { (void)self; }
static void done(void *self, v2_done *answers, size_t len) {
    (void)self;
    for (size_t at = 0; at < len; ++at) {
        const v2_answer *answer = &answers[at].answer;
        if (answer->free) {
            answer->free(answer->owner);
        }
    }
}

#define TEXT(literal) {(const uint8_t *)(literal), sizeof(literal) - 1}
static const v2_service services[] = {{TEXT("hello_c.say/1"), V2_CALL}};
static const v2_module_table module = {
    .head = {V2_VERSION, sizeof(v2_module_table)},
    .name = TEXT("hello_c"), .release = TEXT("0.1.0"),
    .services = services, .services_len = 1,
    .check = check, .open = open_instance, .start = start, .cancel = cancel,
    .done = done, .stopping = stopping, .stopped = answer_lifecycle,
    .close = answer_lifecycle, .free = free,
};

V2_EXPORT const v2_module_table *v2_module(void) { return &module; }
