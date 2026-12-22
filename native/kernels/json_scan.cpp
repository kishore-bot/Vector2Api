#include <array>
#include <cstddef>
#include <cstdint>

#include "vector2.h"

namespace {

constexpr std::array kSpecial{'"', '\\'};

// Built at compile time: the control range plus the two bytes that need a
// backslash. Plain C++20, so GCC, Clang and MSVC all build it.
consteval std::array<bool, 256> make_escape_table() {
    std::array<bool, 256> table{};
    for (std::size_t b = 0; b < 0x20; ++b) {
        table[b] = true;
    }
    for (const char c : kSpecial) {
        table[static_cast<unsigned char>(c)] = true;
    }
    return table;
}

constexpr auto kNeedsEscape = make_escape_table();

}  // namespace

// Cannot throw: no allocation and only bounds-checked indexing.
extern "C" v2_status v2_json_first_escape(const std::uint8_t *data, std::size_t len, std::size_t *out) {
    if (out == nullptr || (data == nullptr && len != 0)) {
        return V2_NULL_ARGUMENT;
    }
    std::size_t index = 0;
    while (index < len && !kNeedsEscape[data[index]]) {
        ++index;
    }
    *out = index;
    return V2_OK;
}
