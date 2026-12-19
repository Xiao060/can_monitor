fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        // Export `can_monitor_driver::tsmaster` Linux shims so `dlopen`'d TOSUN `libTSH.so`:
        // 1) hits our `pthread_setschedparam(0, ...)` SIGSEGV guard on glibc >= 2.34, and
        // 2) routes `hid_*` calls to `libTSH.so` instead of WebKitGTK's `libhidapi-hidraw.so.0`.
        for sym in [
            "pthread_setschedparam",
            "hid_init",
            "hid_exit",
            "hid_enumerate",
            "hid_free_enumeration",
            "hid_open",
            "hid_open_path",
            "hid_write",
            "hid_read_timeout",
            "hid_read",
            "hid_set_nonblocking",
            "hid_send_feature_report",
            "hid_get_feature_report",
            "hid_close",
            "hid_get_manufacturer_string",
            "hid_get_product_string",
            "hid_get_serial_number_string",
            "hid_get_indexed_string",
            "hid_error",
        ] {
            println!("cargo:rustc-link-arg=-Wl,--undefined={sym}");
            println!("cargo:rustc-link-arg=-Wl,--export-dynamic-symbol={sym}");
        }
    }
    tauri_build::build()
}
