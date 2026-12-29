#include "vector2.hpp"

#include <cstdint>

namespace {
struct Instance {
    const v2_host *host;
};

v2_answer check(const v2_cell *) noexcept { return vector2::empty(); }

void tell(const v2_host *host, std::uint64_t ticket) noexcept {
    v2_done done{ticket, vector2::empty()};
    host->done(host->self, &done, 1);
}

void *open(const v2_host *host, const v2_cell *, std::uint64_t ticket) {
    auto *instance = new Instance{host};
    tell(host, ticket);
    return instance;
}

v2_answer say(void *, std::uint32_t service, vector2::cells) {
    static constexpr char greeting[] = "\"Hello from C++\"";
    static constexpr char code[] = "no_service";
    static constexpr char message[] = "Unknown service";
    static constexpr v2_cell fields[] = {
        {V2_TEXT, sizeof(code) - 1, {.ptr = code}},
        {V2_TEXT, sizeof(message) - 1, {.ptr = message}},
    };
    static constexpr v2_cell error{V2_LIST, 2, {.ptr = fields}};
    if (service == 0) {
        return {V2_OK, V2_ANSWER_BYTES, greeting, sizeof(greeting) - 1, nullptr, vector2::release_static};
    }
    return {V2_REFUSED, V2_ANSWER_CELL, &error, 1, nullptr, vector2::release_static};
}

void cancel(void *, std::uint64_t) noexcept {}
void stopping(void *) noexcept {}
void done(void *, v2_done *items, std::size_t len) noexcept {
    for (std::size_t at = 0; at < len; ++at) {
        auto &answer = items[at].answer;
        if (answer.free) {
            answer.free(answer.owner);
        }
    }
}

void answer_lifecycle(void *instance, std::uint64_t ticket) noexcept {
    tell(static_cast<Instance *>(instance)->host, ticket);
}
void release(void *instance) noexcept { delete static_cast<Instance *>(instance); }

#define TEXT(literal) {reinterpret_cast<const std::uint8_t *>(literal), sizeof(literal) - 1}
const v2_service services[] = {{TEXT("hello_cpp.say/1"), V2_CALL}};
const v2_module_table module = {
    .head = {V2_VERSION, sizeof(v2_module_table)},
    .name = TEXT("hello_cpp"), .release = TEXT("0.1.0"),
    .services = services, .services_len = 1,
    .check = vector2::check<check>, .open = vector2::open<open>, .start = vector2::invoke<say>,
    .cancel = vector2::quiet<cancel>, .done = vector2::quiet<done>, .stopping = vector2::quiet<stopping>,
    .stopped = vector2::quiet<answer_lifecycle>, .close = vector2::quiet<answer_lifecycle>,
    .free = vector2::quiet<release>,
};
}

extern "C" V2_EXPORT const v2_module_table *v2_module(void) { return &module; }
