//! Window class registration — shared logic for RegisterClass(Ex)A/W.

use std::sync::Once;

use rine_types::errors::BOOL;
use rine_types::windows::*;
use text::{read_cstr, read_wstr};

pub(crate) const INTERNAL_DEFAULT_WND_PROC: usize = usize::MAX;

const BUILTIN_CONTROL_CLASS_ALIASES: &[&str] = &[
    "STATIC", "static", "Static", "BUTTON", "button", "Button", "EDIT", "edit", "Edit",
];

pub(crate) fn is_internal_default_wnd_proc(proc_fn: usize) -> bool {
    proc_fn == INTERNAL_DEFAULT_WND_PROC
}

// Owner: the window class registry's built-in classes, registered into
// it once. The guard addresses no handle space itself; it travels with
// the registry, and the run's session state bundle owns it — a fresh
// bundle re-registers its own built-in classes (issue #91, roadmap R10d;
// docs/singleton-inventory.md).
#[derive(Default)]
struct ClassRegistrationGuard(Once);

fn class_registration_guard() -> &'static ClassRegistrationGuard {
    rine_types::session_state::state_cell(ClassRegistrationGuard::default)
}

pub(crate) fn ensure_builtin_classes_registered() {
    class_registration_guard()
        .0
        .call_once(register_builtin_control_classes);
}

fn register_builtin_control_classes() {
    for &alias in BUILTIN_CONTROL_CLASS_ALIASES {
        window_class_registry().register(
            alias.to_string(),
            WindowClass {
                name: alias.to_string(),
                style: 0,
                wnd_proc: INTERNAL_DEFAULT_WND_PROC,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: None,
                icon_sm: 0,
            },
        );
    }
}

/// Read a `WNDCLASS.lpszMenuName` field that may carry a `MAKEINTRESOURCE`
/// integer menu resource id: the small pointer answers a `"#<id>"` name so
/// the menu id survives, distinct from a named menu resource, without the
/// integer ever being dereferenced as a string pointer.
unsafe fn read_menu_cstr(ptr: *const u8) -> Option<String> {
    if !ptr.is_null() && (ptr as usize) < 0x10000 {
        return Some(format!("#{}", (ptr as usize) as u16));
    }
    read_cstr(ptr)
}

/// Read a `WNDCLASSW.lpszMenuName` field the way [`read_menu_cstr`] reads
/// its ANSI sibling.
unsafe fn read_menu_wstr(ptr: *const u16) -> Option<String> {
    if !ptr.is_null() && (ptr as usize) < 0x10000 {
        return Some(format!("#{}", (ptr as usize) as u16));
    }
    read_wstr(ptr)
}

/// Window class registration
///
/// # Arguments
/// * `wc` - Pointer to a `WndClassA` structure containing the window class information.
///
/// # Safety
/// * The caller must ensure that `wc` is a valid pointer to a properly initialized `WndClassA` structure.
/// * The caller must ensure that the window class name is unique and not already registered,
///   or that it matches an existing class if intended to be reused.
///
/// # Returns
/// * `ATOM` - Atom of the registered class on success, 0 on failure.
///  
/// # Notes
/// Missing implementation features:
/// - No Win32-style atom allocation table is maintained (success always returns 1).
/// - No detailed validation of class fields/styles is performed.
/// - No Win32-accurate `GetLastError` mapping is provided on failure.
/// - Instance/namespace semantics are simplified compared with Windows.
pub unsafe fn register_class_a(wc: *const WndClassA) -> ATOM {
    ensure_builtin_classes_registered();

    if wc.is_null() {
        return 0;
    }

    let wc = &*wc;
    let class_name = read_cstr(wc.lpsz_class_name).unwrap_or_default();
    let menu_name = read_menu_cstr(wc.lpsz_menu_name);
    let class = WindowClass {
        name: class_name.clone(),
        style: wc.style,
        wnd_proc: wc.lpfn_wnd_proc,
        cls_extra: wc.cb_cls_extra,
        wnd_extra: wc.cb_wnd_extra,
        instance: wc.h_instance,
        icon: wc.h_icon,
        cursor: wc.h_cursor,
        background: wc.hbr_background,
        menu_name,
        icon_sm: 0,
    };

    register_class(class_name, class)
}

/// Window class registration
///
/// # Arguments
/// * `wc` - Pointer to a `WndClassW` structure containing the window class information.
///
/// # Safety
/// * The caller must ensure that `wc` is a valid pointer to a properly initialized `WndClassW` structure.
/// * The caller must ensure that the window class name is unique and not already registered,
///   or that it matches an existing class if intended to be reused.
///
/// # Returns
/// * `ATOM` - Atom of the registered class on success, 0 on failure.
///  
/// # Notes
/// Missing implementation features:
/// - No Win32-style atom allocation table is maintained (success always returns 1).
/// - No detailed validation of class fields/styles is performed.
/// - No Win32-accurate `GetLastError` mapping is provided on failure.
/// - Instance/namespace semantics are simplified compared with Windows.
pub unsafe fn register_class_w(wc: *const WndClassW) -> ATOM {
    ensure_builtin_classes_registered();

    if wc.is_null() {
        return 0;
    }

    let wc = &*wc;
    let class_name = read_wstr(wc.lpsz_class_name).unwrap_or_default();
    let menu_name = read_menu_wstr(wc.lpsz_menu_name);
    let class = WindowClass {
        name: class_name.clone(),
        style: wc.style,
        wnd_proc: wc.lpfn_wnd_proc,
        cls_extra: wc.cb_cls_extra,
        wnd_extra: wc.cb_wnd_extra,
        instance: wc.h_instance,
        icon: wc.h_icon,
        cursor: wc.h_cursor,
        background: wc.hbr_background,
        menu_name,
        icon_sm: 0,
    };

    register_class(class_name, class)
}

/// Window class registration
///
/// # Arguments
/// * `wc` - Pointer to a `WndClassExA` structure containing the window class information.
///
/// # Safety
/// * The caller must ensure that `wc` is a valid pointer to a properly initialized `WndClassExA` structure.
/// * The caller must ensure that the window class name is unique and not already registered,
///   or that it matches an existing class if intended to be reused.
///
/// # Returns
/// * `ATOM` - Atom of the registered class on success, 0 on failure.
///  
/// # Notes
/// Missing implementation features:
/// - No Win32-style atom allocation table is maintained (success always returns 1).
/// - No detailed validation of class fields/styles is performed.
/// - No Win32-accurate `GetLastError` mapping is provided on failure.
/// - Instance/namespace semantics are simplified compared with Windows.
pub unsafe fn register_class_ex_a(wc: *const WndClassExA) -> ATOM {
    ensure_builtin_classes_registered();

    if wc.is_null() {
        return 0;
    }

    let wc = &*wc;
    let class_name = read_cstr(wc.lpsz_class_name).unwrap_or_default();
    let menu_name = read_menu_cstr(wc.lpsz_menu_name);
    let class = WindowClass {
        name: class_name.clone(),
        style: wc.style,
        wnd_proc: wc.lpfn_wnd_proc,
        cls_extra: wc.cb_cls_extra,
        wnd_extra: wc.cb_wnd_extra,
        instance: wc.h_instance,
        icon: wc.h_icon,
        cursor: wc.h_cursor,
        background: wc.hbr_background,
        menu_name,
        icon_sm: wc.h_icon_sm,
    };

    register_class(class_name, class)
}

/// Window class registration
///
/// # Arguments
/// * `wc` - Pointer to a `WndClassExW` structure containing the window class information.
///
/// # Safety
/// * The caller must ensure that `wc` is a valid pointer to a properly initialized `WndClassExW` structure.
/// * The caller must ensure that the window class name is unique and not already registered,
///   or that it matches an existing class if intended to be reused.
///
/// # Returns
/// * `ATOM` - Atom of the registered class on success, 0 on failure.
///  
/// # Notes
/// Missing implementation features:
/// - No Win32-style atom allocation table is maintained (success always returns 1).
/// - No detailed validation of class fields/styles is performed.
/// - No Win32-accurate `GetLastError` mapping is provided on failure.
/// - Instance/namespace semantics are simplified compared with Windows.
pub unsafe fn register_class_ex_w(wc: *const WndClassExW) -> ATOM {
    ensure_builtin_classes_registered();

    if wc.is_null() {
        return 0;
    }

    let wc = &*wc;
    let class_name = read_wstr(wc.lpsz_class_name).unwrap_or_default();
    let menu_name = read_menu_wstr(wc.lpsz_menu_name);
    let class = WindowClass {
        name: class_name.clone(),
        style: wc.style,
        wnd_proc: wc.lpfn_wnd_proc,
        cls_extra: wc.cb_cls_extra,
        wnd_extra: wc.cb_wnd_extra,
        instance: wc.h_instance,
        icon: wc.h_icon,
        cursor: wc.h_cursor,
        background: wc.hbr_background,
        menu_name,
        icon_sm: wc.h_icon_sm,
    };

    register_class(class_name, class)
}

/// Register a window class by name.
///
/// Returns 1 on success, 0 if the name is empty.
fn register_class(name: String, class: WindowClass) -> ATOM {
    if name.is_empty() {
        return 0;
    }
    window_class_registry().register(name, class);
    1
}

/// Unregister a previously registered window class.
///
/// # Arguments
/// * `name` - The name of the window class to unregister.
///
/// # Returns
/// * `BOOL::TRUE` if the class was successfully unregistered, `BOOL::FALSE` if the class was not found.
pub fn unregister_class(name: &str) -> BOOL {
    if window_class_registry().unregister(name) {
        BOOL::TRUE
    } else {
        BOOL::FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_control_classes_are_registered() {
        ensure_builtin_classes_registered();

        assert!(window_class_registry().get("STATIC").is_some());
        assert!(window_class_registry().get("BUTTON").is_some());
        assert!(window_class_registry().get("EDIT").is_some());

        let static_class = window_class_registry()
            .get("STATIC")
            .expect("STATIC class should exist");
        assert!(is_internal_default_wnd_proc(static_class.wnd_proc));
    }
}
