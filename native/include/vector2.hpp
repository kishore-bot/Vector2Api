#ifndef VECTOR2_HPP
#define VECTOR2_HPP

#include "vector2.h"

#include <span>

namespace vector2 {
class output {
public:
    output(void *user, v2_emit_fn emit) noexcept : user_(user), emit_(emit) {}
    [[nodiscard]] v2_status write(std::span<const uint8_t> value) const noexcept {
        return emit_(user_, value.data(), value.size());
    }

private:
    void *user_;
    v2_emit_fn emit_;
};

template <auto Function>
v2_status invoke(const uint8_t *data, size_t len, void *user, v2_emit_fn emit) noexcept {
    if ((!data && len) || !emit)
        return V2_NULL_ARGUMENT;
    try {
        return Function(std::span(data, len), output(user, emit));
    } catch (...) {
        return V2_EXTENSION_FAILED;
    }
}
} // namespace vector2

#endif
