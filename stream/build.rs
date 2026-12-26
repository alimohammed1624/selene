//! Makes the declarations of the FreeRDP library from its headers.

use std::{env, path::PathBuf};

fn main() {
    let mut includes = Vec::new();
    for name in ["freerdp3", "freerdp-client3", "winpr3"] {
        let found = pkg_config::Config::new().atleast_version("3.15.0").probe(name).expect("the development files of FreeRDP 3");
        includes.extend(found.include_paths);
    }
    pkg_config::Config::new().probe("opus").expect("the development files of Opus");
    println!("cargo:rerun-if-changed=wrapper.h");
    bindgen::Builder::default()
        .header("wrapper.h")
        .clang_args(includes.iter().map(|path| format!("-I{}", path.display())))
        .allowlist_function(
            "freerdp_(abort_connect_context|check_event_handles|client_(context_(free|new)|load_channels|settings_parse_command_line_arguments)\
             |client_OnChannel(Connected|Disconnected)EventHandler|connect|disconnect|error_info|get_event_handles|get_last_error\
             |image_copy_from_pointer_data|settings_(get_bool|get_uint32|set_uint32)|shall_disconnect_context)",
        )
        .allowlist_function("freerdp_input_send_(synchronize|keyboard|unicode_keyboard|mouse|rel_mouse|extended_mouse)_event(_ex)?")
        .allowlist_function("gdi_(init|free|resize)|graphics_register_pointer|PubSub_Subscribe|WaitForMultipleObjects")
        .allowlist_function("GetVirtual(KeyCodeFromKeycode|ScanCodeFromVirtualKeyCode)")
        .allowlist_type("rdp_context|rdpClientContext|RDP_CLIENT_ENTRY_POINTS|rdpGdi|rdpPointer|HGDI_WND|GDI_WND|GDI_RGN|KBD_SYNC_FLAGS")
        .allowlist_var("PTR_.*|KBD_.*|RDP_CLIENT_INTERFACE_VERSION")
        .derive_default(true)
        .generate()
        .expect("FreeRDP's headers can be read")
        .write_to_file(PathBuf::from(env::var_os("OUT_DIR").expect("set by Cargo")).join("freerdp.rs"))
        .expect("the build directory can be written");
}
