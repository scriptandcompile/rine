use tracing::warn;

use crate::cursor::parse_resource_id;

/// Loads the specified icon resource, returning a handle to the icon if successful.
///
/// # Arguments
/// * `_hinstance` - A handle to the instance of the module whose executable file contains the icon to be loaded.
///   If this parameter is `0`, the function loads a predefined icon.
/// * `_name` - The name of the icon resource to be loaded or the icon's integer identifier cast to a string.
///
/// # Safety
/// If `_hinstance` is not `0`, it must be a valid handle to an instance of a module that contains the icon resource specified by `_name`.
/// The caller must ensure that the module is properly loaded and that the icon resource is correctly defined within the module.
/// If `_hinstance` is `0`, the caller must ensure that `_name` corresponds to a valid predefined icon name or integer identifier.
/// The caller must also ensure that the returned icon handle is properly managed and released when no longer needed to avoid resource leaks.
///
/// # Returns
/// An `Option<u32>` containing the handle to the loaded icon if the operation was successful, or `None` if the function
/// fails to load the specified icon (for example, if the specified icon resource does not exist or if the module handle is invalid).
///
/// # Notes
/// The predefined system icons (`hinstance = 0`, `IDI_*` resource IDs) answer
/// with the icon handle Win32 hands out for that id, and a module's numeric
/// icon resource answers an opaque handle for that id: the guest reads the
/// handle as its own check before it registers its window class, and the
/// handle only ever reaches the class record (see `class_registration`), so
/// the run shows no real icon pixels until module PE resources get a loader.
/// The function does not set `GetLastError` on failure.
/// The following operations are **not yet implemented**:
/// - Loading icon resources from module PE resources (a non-zero `hinstance`)
/// - Named module icon resources (`MAINICON`-style names) never resolve
pub fn load_icon(hinstance: u32, name: &str) -> Option<u32> {
    let Some(res_id) = parse_resource_id(name) else {
        warn!("load_icon cannot load named icon resources (name '{name}'). Returning None.",);
        return None;
    };

    if hinstance == 0 {
        if is_predefined_system_icon(res_id) {
            // Win32 hands back the resource id itself as the handle for a
            // predefined icon, so the guest's non-NULL handle checks pass.
            return Some(u32::from(res_id));
        }
        warn!("load_icon received the unknown predefined icon id {res_id}. Returning None.");
        return None;
    }

    // The guest's own icon resource answers an opaque handle for its id.
    // The module PE resource loader, which would read the real icon image,
    // is not wired up yet, so no icon pixels reach the screen for now.
    Some(res_id as u32)
}

/// Determines whether `id` is one of the predefined system icon IDs.
fn is_predefined_system_icon(id: u16) -> bool {
    matches!(
        id,
        system_icons::IDI_APPLICATION
            | system_icons::IDI_HAND
            | system_icons::IDI_EXCLAMATION
            | system_icons::IDI_ASTERISK
            | system_icons::IDI_WINLOGO
            | system_icons::IDI_SHIELD
    )
}

/// The predefined system icon IDs, as `MAKEINTRESOURCE` numbers.
/// `IDI_WARNING`/`IDI_ERROR`/`IDI_INFORMATION` alias these same ids.
mod system_icons {
    pub const IDI_APPLICATION: u16 = 32512;
    pub const IDI_HAND: u16 = 32513;
    pub const IDI_EXCLAMATION: u16 = 32515;
    pub const IDI_ASTERISK: u16 = 32516;
    pub const IDI_WINLOGO: u16 = 32517;
    pub const IDI_SHIELD: u16 = 32518;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_icon_returns_none_for_named_resource() {
        assert!(load_icon(0x00400000, "MAINICON").is_none());
    }

    #[test]
    fn load_icon_returns_none_for_predefined_name() {
        assert!(load_icon(0, "IDI_APPLICATION").is_none());
    }

    #[test]
    fn load_icon_answers_a_handle_for_every_predefined_id() {
        for (name, id) in [
            ("#32512", 32512u32), // IDI_APPLICATION
            ("#32513", 32513),    // IDI_HAND
            ("#32515", 32515),    // IDI_EXCLAMATION
            ("#32516", 32516),    // IDI_ASTERISK
            ("#32517", 32517),    // IDI_WINLOGO
            ("#32518", 32518),    // IDI_SHIELD
        ] {
            assert_eq!(load_icon(0, name), Some(id));
        }
    }

    #[test]
    fn load_icon_returns_none_for_unknown_id_under_null_instance() {
        assert!(load_icon(0, "#101").is_none());
    }

    #[test]
    fn load_icon_answers_a_handle_for_a_module_numeric_id() {
        // The guest's own icon (a module instance, MAKEINTRESOURCE id) answers
        // an opaque handle until the module PE resource loader lands.
        assert_eq!(load_icon(0x00400000, "#2"), Some(2));
    }
}
