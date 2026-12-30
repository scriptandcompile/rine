use rine_common_user32::icon as common;
use rine_types::strings::{LPCSTR, LPCWSTR};

use tracing::warn;

/// Loads the specified icon resource, returning a handle to the icon if successful.
///
/// # Arguments
/// * `hinstance` - A handle to the instance of the module whose executable file contains the icon to be loaded.
///   If this parameter is `0`, the function loads a predefined icon.
/// * `name` - The ASCII name of the icon resource to be loaded or the icon's integer identifier cast to a string.
///
/// # Safety
/// If `hinstance` is not `0`, it must be a valid handle to an instance of a module that contains the icon resource specified by `name`.
/// The caller must ensure that the module is properly loaded and that the icon resource is correctly defined within the module.
/// If `hinstance` is `0`, the caller must ensure that `name` corresponds to a valid predefined icon name or integer identifier.
/// The caller must also ensure that the returned icon handle is properly managed and released when no longer needed to avoid resource leaks.
///
/// # Returns
/// An `u32` containing the handle to the loaded icon if the operation was successful, or `0` if the function
/// fails to load the specified icon (for example, if the specified icon resource does not exist or if the module handle is invalid).
///
/// # Notes
/// Integer resource identifiers (`MAKEINTRESOURCE`) are correctly detected and forwarded as
/// `"#<id>"` to the common layer. The predefined system icons (`hinstance = 0`, `IDI_*` ids)
/// and a module's numeric icon ids answer the icon handles the guest asks for.
///
/// Missing implementation features:
/// - A module's named icon resources (a non-zero `hinstance`) still answer `0`.
///
/// This function does not set the `GetLastError` value on failure.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadIconA(hinstance: u32, name: LPCSTR) -> u32 {
    unsafe {
        if name.is_null() {
            warn!("LoadIconA received a null icon name pointer. Returning 0.");
            return 0;
        }

        let icon_name = if name.is_int_resource() {
            format!("#{}", name.to_int_resource())
        } else {
            let Some(s) = name.read_string() else {
                warn!("LoadIconA received an invalid icon name pointer. Returning 0.");
                return 0;
            };
            s
        };

        common::load_icon(hinstance, &icon_name).unwrap_or_default()
    }
}

/// Loads the specified icon resource, returning a handle to the icon if successful.
///
/// # Arguments
/// * `hinstance` - A handle to the instance of the module whose executable file contains the icon to be loaded.
///   If this parameter is `0`, the function loads a predefined icon.
/// * `name` - The wide (UTF-16) name of the icon resource to be loaded or the icon's integer identifier cast to a string.
///
/// # Safety
/// If `hinstance` is not `0`, it must be a valid handle to an instance of a module that contains the icon resource specified by `name`.
/// The caller must ensure that the module is properly loaded and that the icon resource is correctly defined within the module.
/// If `hinstance` is `0`, the caller must ensure that `name` corresponds to a valid predefined icon name or integer identifier.
/// The caller must also ensure that the returned icon handle is properly managed and released when no longer needed to avoid resource leaks.
///
/// # Returns
/// An `u32` containing the handle to the loaded icon if the operation was successful, or `0` if the function
/// fails to load the specified icon (for example, if the specified icon resource does not exist or if the module handle is invalid).
///
/// # Notes
/// Integer resource identifiers (`MAKEINTRESOURCE`) are correctly detected and forwarded as
/// `"#<id>"` to the common layer. The predefined system icons (`hinstance = 0`, `IDI_*` ids)
/// and a module's numeric icon ids answer the icon handles the guest asks for.
///
/// Missing implementation features:
/// - A module's named icon resources (a non-zero `hinstance`) still answer `0`.
///
/// This function does not set the `GetLastError` value on failure.
#[rine_dlls::partial]
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "win64" fn LoadIconW(hinstance: u32, name: LPCWSTR) -> u32 {
    unsafe {
        if name.is_null() {
            warn!("LoadIconW received a null icon name pointer. Returning 0.");
            return 0;
        }

        let icon_name = if name.is_int_resource() {
            format!("#{}", name.to_int_resource())
        } else {
            let Some(s) = name.read_string() else {
                warn!("LoadIconW received an invalid icon name pointer. Returning 0.");
                return 0;
            };
            s
        };

        common::load_icon(hinstance, &icon_name).unwrap_or_default()
    }
}
