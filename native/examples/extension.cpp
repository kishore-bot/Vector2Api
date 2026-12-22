#include "vector2.hpp"

#include <stdexcept>

static v2_status transform(std::span<const uint8_t> data, vector2::output result) {
    if (data.size() == 1 && data[0] == '!')
        throw std::runtime_error("fixture error");
    const uint8_t prefix[] = {'C', '+', '+', ':'};
    auto status = result.write(prefix);
    return status == V2_OK ? result.write(data) : status;
}

extern "C" const v2_extension *v2_extension_entry() noexcept {
    static const v2_extension extension{
        VECTOR2_EXTENSION_ABI, sizeof(v2_extension), vector2::invoke<transform>
    };
    return &extension;
}
