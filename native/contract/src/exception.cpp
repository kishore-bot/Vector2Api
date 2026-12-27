#include "vector2.hpp"

namespace {
v2_answer fail_start(void *, std::uint32_t, vector2::cells) { throw 1; }
v2_answer fail_check(const v2_cell *) { throw 1; }
void *fail_open(const v2_host *, const v2_cell *, std::uint64_t) { throw 1; }
void fail_close(void *reached, std::uint64_t) {
    ++*static_cast<int *>(reached);
    throw 1;
}
}

// Returns only when the exception stayed inside.
extern "C" void fixture_cpp_throw_close(int *reached) noexcept {
    vector2::quiet<fail_close>(reached, 1);
}

extern "C" std::uint32_t fixture_cpp_throw_start(v2_answer *out) noexcept {
    return vector2::invoke<fail_start>(nullptr, 0, nullptr, 0, out);
}

extern "C" void fixture_cpp_throw_check(v2_answer *out) noexcept {
    vector2::check<fail_check>(nullptr, out);
}

extern "C" void *fixture_cpp_throw_open(v2_answer *out) noexcept {
    return vector2::open<fail_open>(nullptr, nullptr, 0, out);
}
