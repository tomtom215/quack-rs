// SPDX-License-Identifier: MIT
use quack_rs::{appender::AppendError, error::ExtensionError};
use quack_rs_tools::testing::MockRegistrar;

fn portable(error: AppendError) -> ExtensionError {
    error.into()
}

fn main() {
    fn is_send<T: Send>() {}
    is_send::<ExtensionError>();
    let _: fn(AppendError) -> ExtensionError = portable;
    #[cfg(not(any(feature = "sdk", feature = "tools")))]
    is_send::<AppendError>();
    let mock = MockRegistrar::new();
    assert_eq!(mock.total_registrations(), 0);
    #[cfg(any(feature = "sdk", feature = "tools"))]
    {
        use quack_rs::{
            config_option::ConfigOptionBuilder, connection::Registrar,
            copy_function::CopyFunctionBuilder, types::TypeId,
        };
        unsafe extern "C" fn bind(_: libduckdb_sys::duckdb_copy_function_bind_info) {}
        unsafe extern "C" fn sink(
            _: libduckdb_sys::duckdb_copy_function_sink_info,
            _: libduckdb_sys::duckdb_data_chunk,
        ) {
        }
        unsafe extern "C" fn finalize(_: libduckdb_sys::duckdb_copy_function_finalize_info) {}
        let copy = CopyFunctionBuilder::try_new("example")
            .unwrap()
            .bind(bind)
            .sink(sink)
            .finalize(finalize);
        let option = ConfigOptionBuilder::try_new("setting")
            .unwrap()
            .option_type(TypeId::Varchar)
            .default_value("ok")
            .unwrap();
        // SAFETY: the mock never uses a connection.
        let results = unsafe {
            [
                mock.register_copy_function(copy),
                mock.register_config_option(option),
            ]
        };
        for result in results {
            if cfg!(feature = "tools") {
                result.unwrap();
            } else {
                assert!(result.unwrap_err().as_str().contains("unsupported"));
            }
        }
        assert_eq!(
            mock.total_registrations(),
            if cfg!(feature = "tools") { 2 } else { 0 }
        );
    }
}
