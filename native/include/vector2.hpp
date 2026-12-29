#ifndef VECTOR2_HPP
#define VECTOR2_HPP

#include "vector2.h"

#include <cstdint>
#include <span>

namespace vector2 {
using cells = std::span<const v2_cell>;

[[nodiscard]] inline v2_answer empty(std::uint32_t status = V2_OK) noexcept {
    return {status, V2_NOTHING, nullptr, 0, nullptr, nullptr};
}

// Every exception becomes an owned answer with an error code and message.
inline constexpr std::uint8_t panic_code[] = {'p', 'a', 'n', 'i', 'c'};
inline constexpr std::uint8_t panic_message[] = {'m', 'o', 'd', 'u', 'l', 'e', ' ', 't', 'h', 'r', 'e', 'w'};
inline constexpr v2_cell panic_fields[] = {
    {V2_TEXT, sizeof(panic_code), {.ptr = panic_code}},
    {V2_TEXT, sizeof(panic_message), {.ptr = panic_message}},
};
inline constexpr v2_cell panic_cell{V2_LIST, 2, {.ptr = panic_fields}};

extern "C" inline void release_static(void *) noexcept {}

[[nodiscard]] inline v2_answer panicked() noexcept {
    return {V2_PANICKED, V2_ANSWER_CELL, &panic_cell, 1, nullptr, release_static};
}

template <auto Handler>
std::uint32_t invoke(void *instance, std::uint32_t service, const v2_cell *args,
                     std::uint64_t, v2_answer *out) noexcept {
    try {
        const auto list = args && args->kind == V2_LIST
            ? cells{static_cast<const v2_cell *>(args->word.ptr), args->len} : cells{};
        *out = Handler(instance, service, list);
    } catch (...) {
        *out = panicked();
    }
    return V2_NOW;
}

template <auto Check>
void check(const v2_cell *settings, v2_answer *out) noexcept {
    try {
        *out = Check(settings);
    } catch (...) {
        *out = panicked();
    }
}

// For cancel, done, stopping, stopped, close and free, which answer nothing
// here: an exception ends in this function. A `stopped` or `close` that threw
// is not answered, and the engine goes on after its time limit.
template <auto Callback, class... Args>
void quiet_call(Args... args) noexcept {
    try {
        Callback(args...);
    } catch (...) {
    }
}

template <auto Callback>
inline constexpr auto quiet = nullptr;

template <class... Args, void (*Callback)(Args...)>
inline constexpr auto quiet<Callback> = &quiet_call<Callback, Args...>;

template <class... Args, void (*Callback)(Args...) noexcept>
inline constexpr auto quiet<Callback> = &quiet_call<Callback, Args...>;

// Open must finish fallible work before notifying the host.
template <auto Open>
void *open(const v2_host *host, const v2_cell *settings, std::uint64_t ticket,
           v2_answer *out) noexcept {
    try {
        return Open(host, settings, ticket);
    } catch (...) {
        *out = panicked();
        return nullptr;
    }
}
}

#endif
