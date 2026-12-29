// SPDX-License-Identifier: GPL-3.0-or-later
//! Read the owner and DACL together from the exact directory or file handle
//! that will be used. This module never changes ownership or permissions.

use std::{
    io,
    mem::offset_of,
    os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, GENERIC_ALL, GENERIC_READ, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetTokenInformation, INHERIT_ONLY_ACE,
        IsValidAcl, IsValidSid, IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID, SECURITY_MAX_SID_SIZE, SID, TOKEN_QUERY, TOKEN_USER, TokenUser,
        WinBuiltinAdministratorsSid, WinLocalSystemSid,
    },
    Storage::FileSystem::{FILE_READ_DATA, GetDriveTypeW, GetVolumeInformationByHandleW},
    System::{
        SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE, FILE_PERSISTENT_ACLS},
        Threading::{GetCurrentProcess, OpenProcessToken},
        WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
    },
};

/// Check a drive root before opening it. A drive letter can map to a remote
/// share, including when the picker gave us a normal DOS path.
///
/// # Errors
///
/// Deny unknown, remote and non-drive roots before accessing profile files.
pub fn require_local_drive(root: &std::path::Path) -> io::Result<()> {
    check_drive(root, |name| {
        // SAFETY: name is a NUL-terminated drive root on this stack.
        unsafe { GetDriveTypeW(name.as_ptr()) }
    })
}

fn check_drive(root: &std::path::Path, kind: impl FnOnce(&[u16; 4]) -> u32) -> io::Result<()> {
    use std::path::{Component, Prefix};
    let mut parts = root.components();
    if let (Some(Component::Prefix(prefix)), Some(Component::RootDir), None) =
        (parts.next(), parts.next(), parts.next())
        && let Prefix::Disk(letter) = prefix.kind()
        && matches!(
            kind(&[letter.into(), b':'.into(), b'\\'.into(), 0]),
            DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK
        )
    {
        return Ok(());
    }
    Err(io::ErrorKind::PermissionDenied.into())
}

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: the descriptor is a single local allocation. The owner
        // and DACL point inside it and are never freed separately.
        unsafe { LocalFree(self.0) };
    }
}

#[repr(C)]
struct UserBuffer {
    token: TOKEN_USER,
    sid: [u8; SECURITY_MAX_SID_SIZE as usize],
}

/// Require a private profile directory or file before using its contents.
/// The caller must check type, reparse points and link count separately.
///
/// # Errors
///
/// Any failed query, unverifiable owner or unsupported permission returns
/// PermissionDenied without disclosing the path, SID or security descriptor.
pub fn require_private(file: &impl AsHandle) -> io::Result<()> {
    check_private(file).map_err(|_| io::ErrorKind::PermissionDenied.into())
}

/// The lab can report a fixed check name and OS error code only. Production
/// callers receive PermissionDenied for every failure of these same checks.
pub fn check_private(file: &impl AsHandle) -> Result<(), (&'static str, Option<i32>)> {
    let handle = file.as_handle();
    let mut flags = 0;
    // SAFETY: borrow a live handle, requesting only the volume flags.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            handle.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    };
    if ok == 0 {
        return Err((
            "volume information",
            io::Error::last_os_error().raw_os_error(),
        ));
    }
    if flags & FILE_PERSISTENT_ACLS == 0 {
        return Err(("persistent ACLs unavailable", None));
    }

    let mut token = null_mut();
    // SAFETY: the current process pseudo-handle is valid for this call.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err((
            "open process token",
            io::Error::last_os_error().raw_os_error(),
        ));
    }
    // SAFETY: OpenProcessToken transferred one CloseHandle-owned token.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut user = UserBuffer {
        token: TOKEN_USER::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut len = 0;
    // SAFETY: aligned storage for TOKEN_USER plus a maximum-size SID. The
    // returned SID borrows this buffer, which stays in place through check().
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            (&raw mut user).cast(),
            size_of::<UserBuffer>() as u32,
            &mut len,
        )
    };
    if ok == 0 || user.token.User.Sid.is_null() {
        return Err(("token user", io::Error::last_os_error().raw_os_error()));
    }

    let (mut owner, mut dacl, mut sd) = (null_mut(), null_mut(), null_mut());
    // SAFETY: only the requested out-pointers and the descriptor are needed.
    let status = unsafe {
        GetSecurityInfo(
            handle.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut sd,
        )
    };
    if status != ERROR_SUCCESS || sd.is_null() {
        return Err(("security descriptor", Some(status as i32)));
    }
    let _descriptor = Descriptor(sd);
    // SAFETY: the descriptor and TokenUser buffer outlive the check.
    unsafe { check(user.token.User.Sid, owner, dacl) }.map_err(|stage| (stage, None))
}

// SAFETY: user is a valid SID. Non-null owner and dacl must come from a
// live Windows security descriptor. An absent or null DACL grants all.
unsafe fn check(user: PSID, owner: PSID, dacl: *const ACL) -> Result<(), &'static str> {
    if owner.is_null() || dacl.is_null() {
        return Err("missing owner or DACL");
    }
    // SAFETY: the SIDs and the ACL belong to the caller's live buffers.
    if unsafe { IsValidSid(owner) == 0 || IsValidAcl(dacl) == 0 } {
        return Err("invalid owner or DACL");
    }
    // SAFETY: both SIDs are valid and their buffers remain live.
    if unsafe { EqualSid(user, owner) == 0 } {
        return Err("owner differs from process user");
    }
    let mut user_grant = false;
    // SAFETY: the validated ACL contains its header and all indexed entries.
    let count = unsafe { (*dacl).AceCount };
    for index in 0..u32::from(count) {
        let mut ace = null_mut();
        // SAFETY: the output points into the validated ACL on success.
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
            return Err("unreadable ACE");
        }
        // SAFETY: GetAce returns a DWORD-aligned ACE with a common header.
        let header = unsafe { *ace.cast::<ACE_HEADER>() };
        match u32::from(header.AceType) {
            ACCESS_DENIED_ACE_TYPE => continue,
            ACCESS_ALLOWED_ACE_TYPE => (),
            // Never ignore a grant with an unfamiliar layout or condition.
            _ => return Err("unsupported ACE type"),
        }
        const PREFIX: usize = offset_of!(ACCESS_ALLOWED_ACE, SidStart);
        let bytes = usize::from(header.AceSize);
        if bytes < PREFIX + size_of::<SID>() {
            return Err("truncated ACE");
        }
        // SAFETY: a basic allow ACE has a fixed prefix and the SID starts at
        // SidStart. Bound the variable tail before passing it to SID APIs.
        let (sid, parts, mask) = unsafe {
            let sid = ace.byte_add(PREFIX);
            let parts = (*sid.cast::<SID>()).SubAuthorityCount;
            (
                sid,
                usize::from(parts),
                (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask,
            )
        };
        if bytes != PREFIX + offset_of!(SID, SubAuthority) + parts * size_of::<u32>() {
            return Err("unexpected ACE length");
        }
        // SAFETY: the SID fits the ACE. Check validity before comparison.
        unsafe {
            if IsValidSid(sid) == 0 {
                return Err("invalid grant SID");
            }
            if EqualSid(sid, user) != 0 {
                // FILE_READ_DATA is also FILE_LIST_DIRECTORY.
                user_grant |= mask & (GENERIC_ALL | GENERIC_READ | FILE_READ_DATA) != 0
                    && u32::from(header.AceFlags) & INHERIT_ONLY_ACE == 0;
            } else if IsWellKnownSid(sid, WinLocalSystemSid) == 0
                && IsWellKnownSid(sid, WinBuiltinAdministratorsSid) == 0
            {
                // Includes inherited and inherit-only grants to other principals.
                return Err("unexpected grant principal");
            }
        }
    }
    user_grant.then_some(()).ok_or("no user read grant")
}

#[cfg(test)]
mod tests;
