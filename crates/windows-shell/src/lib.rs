//! Process identity for Windows taskbar grouping. Keep this value in sync with the
//! Start menu shortcut. winit's Wayland app_id does not set this Shell property.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]

use windows_sys::{Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID, core::w};

/// Call once on the startup thread, before creating any window.
///
/// # Errors
///
/// Returns the unmodified failing HRESULT from Shell32.
pub fn set_identity() -> Result<(), i32> {
    // SAFETY: w! supplies static, NUL-terminated UTF-16. The process-local
    // setter takes a read-only string, with no user input or mutable alias.
    let result =
        unsafe { SetCurrentProcessExplicitAppUserModelID(w!("io.github.folzy1092.Oblique")) };
    if result < 0 { Err(result) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree, UI::Shell::GetCurrentProcessExplicitAppUserModelID,
    };

    #[test]
    fn shell_reports_oblique_for_this_test_process() {
        set_identity().expect("set process identity");
        let mut id = std::ptr::null_mut();
        // SAFETY: id is a writable out-pointer. On success the Shell returns
        // a task-allocated, NUL-terminated wide string owned by this caller.
        let status = unsafe { GetCurrentProcessExplicitAppUserModelID(&mut id) };
        assert!(status >= 0 && !id.is_null());
        let mut matches = true;
        for (i, expected) in "io.github.folzy1092.Oblique\0".encode_utf16().enumerate() {
            // SAFETY: stop at the first mismatch, including an early NUL.
            if unsafe { *id.add(i) } != expected {
                matches = false;
                break;
            }
        }
        // SAFETY: release the allocation returned above exactly once.
        unsafe { CoTaskMemFree(id.cast()) };
        assert!(matches);
    }
}
