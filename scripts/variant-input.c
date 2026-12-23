// SPDX-License-Identifier: MIT
// Standalone probe. Run each type in a separate process with a timeout.
// cc -I"$DUCKDB_LIB_DIR" scripts/variant-input.c -L"$DUCKDB_LIB_DIR" -lduckdb -o probe
// LD_LIBRARY_PATH="$DUCKDB_LIB_DIR" timeout 10 ./probe ANY
// LD_LIBRARY_PATH="$DUCKDB_LIB_DIR" timeout 10 ./probe VARIANT
#include <duckdb.h>
#include <stdio.h>
#include <string.h>

static void answer(duckdb_function_info info, duckdb_data_chunk input, duckdb_vector output) {
    (void)info;
    int32_t *values = duckdb_vector_get_data(output);
    for (idx_t i = 0; i < duckdb_data_chunk_get_size(input); ++i) values[i] = 42;
}

int main(int argc, char **argv) {
    if (argc != 2 || (strcmp(argv[1], "ANY") && strcmp(argv[1], "VARIANT"))) return 2;
    duckdb_database db = NULL;
    duckdb_connection con = NULL;
    if (duckdb_open(NULL, &db) || duckdb_connect(db, &con)) return 3;
    duckdb_scalar_function fn = duckdb_create_scalar_function();
    duckdb_logical_type arg = duckdb_create_logical_type(
        strcmp(argv[1], "ANY") ? DUCKDB_TYPE_VARIANT : DUCKDB_TYPE_ANY);
    duckdb_logical_type ret = duckdb_create_logical_type(DUCKDB_TYPE_INTEGER);
    duckdb_scalar_function_set_name(fn, "variant_probe");
    duckdb_scalar_function_add_parameter(fn, arg);
    duckdb_scalar_function_set_return_type(fn, ret);
    duckdb_scalar_function_set_function(fn, answer);
    int status = duckdb_register_scalar_function(con, fn);
    duckdb_destroy_scalar_function(&fn);
    duckdb_destroy_logical_type(&arg);
    duckdb_destroy_logical_type(&ret);
    if (!status) {
        duckdb_result result;
        status = duckdb_query(con, "SELECT variant_probe({'a':1}::VARIANT), variant_probe(NULL::VARIANT)", &result);
        if (status) fprintf(stderr, "%s\n", duckdb_result_error(&result));
        else if (duckdb_row_count(&result) != 1 || duckdb_column_count(&result) != 2 ||
                 duckdb_value_int32(&result, 0, 0) != 42 || !duckdb_value_is_null(&result, 1, 0)) status = 4;
        duckdb_destroy_result(&result);
    }
    duckdb_disconnect(&con);
    duckdb_close(&db);
    printf("%s %s status=%d\n", duckdb_library_version(), argv[1], status);
    return status;
}
