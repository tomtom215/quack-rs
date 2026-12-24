// SPDX-License-Identifier: MIT
// Build against each release's matching duckdb.h and shared library:
// c++ -std=c++17 -I"$dir" scripts/probe-vector-slice.cpp -L"$dir" -lduckdb -Wl,-rpath,"$dir" -o probe
// Keep potentially throwing calls entirely in C++. Do not dereference a
// dictionary's data or validity pointer even when the accessor returns.
#include <duckdb.h>
#include <cstdio>
#include <exception>

template <typename F>
void probe(const char *name, F accessor) {
    try {
        accessor();
        std::printf("%s returned\n", name);
    } catch (const std::exception &e) {
        std::printf("%s threw: %s\n", name, e.what());
    }
}

int main() try {
    std::puts(duckdb_library_version());
    auto type = duckdb_create_logical_type(DUCKDB_TYPE_INTEGER);
    auto src = duckdb_create_vector(type, 3);
    auto dst = duckdb_create_vector(type, 3);
    auto sel = duckdb_create_selection_vector(3);
    auto indices = duckdb_selection_vector_get_data_ptr(sel);
    auto input = static_cast<int32_t *>(duckdb_vector_get_data(src));
    for (int i = 0; i < 3; ++i) {
        indices[i] = 2 - i;
        input[i] = 10 + i;
    }
    duckdb_vector_ensure_validity_writable(src);
    duckdb_validity_set_row_invalid(duckdb_vector_get_validity(src), 1);
    duckdb_vector_copy_sel(src, dst, sel, 3, 0, 0);
    auto output = static_cast<int32_t *>(duckdb_vector_get_data(dst));
    auto valid = duckdb_vector_get_validity(dst);
    bool ok = valid && duckdb_validity_row_is_valid(valid, 0) &&
              !duckdb_validity_row_is_valid(valid, 1) &&
              duckdb_validity_row_is_valid(valid, 2) && output[0] == 12 && output[2] == 10;
    duckdb_slice_vector(src, sel, 3);
    probe("get_data", [&] { (void)duckdb_vector_get_data(src); });
    probe("get_validity", [&] { (void)duckdb_vector_get_validity(src); });
    duckdb_destroy_vector(&src);
    duckdb_destroy_vector(&dst);
    duckdb_destroy_selection_vector(sel);
    duckdb_destroy_logical_type(&type);
    std::puts(ok ? "copy: 12 NULL 10" : "copy mismatch");
    return ok ? 0 : 1;
} catch (...) {
    return 2;
}
