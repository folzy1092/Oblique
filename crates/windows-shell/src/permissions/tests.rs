// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
use windows_sys::Win32::{
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, SECURITY_NT_AUTHORITY,
    },
    Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE,
};

// Use Windows' SDDL parser to build self-relative descriptors in memory.
// S-1-5-424242 is the synthetic user for every case. No account lookup.
fn accepts(sddl: &str) -> bool {
    verify_descriptor(sddl).is_ok()
}

fn verify_descriptor(sddl: &str) -> Result<(), &'static str> {
    let mut user = SID {
        Revision: 1,
        SubAuthorityCount: 1,
        IdentifierAuthority: SECURITY_NT_AUTHORITY,
        SubAuthority: [424242],
    };
    let input: Vec<_> = sddl.encode_utf16().chain([0]).collect();
    let mut sd = null_mut();
    // SAFETY: input is NUL terminated and sd receives a local allocation.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            input.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        )
    };
    assert_ne!(ok, 0, "invalid synthetic descriptor");
    let _descriptor = Descriptor(sd);
    let (mut owner, mut dacl) = (null_mut(), null_mut());
    let (mut present, mut defaulted) = (0, 0);
    // SAFETY: sd remains live, output slots are writable and the synthetic
    // SID has exactly the one subauthority declared in its header.
    unsafe {
        assert_ne!(
            GetSecurityDescriptorOwner(sd, &mut owner, &mut defaulted),
            0
        );
        assert_ne!(
            GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted),
            0
        );
        check((&raw mut user).cast(), owner, dacl)
    }
}

#[test]
fn accepts_private_explicit_and_inherited_grants() {
    assert!(accepts("O:S-1-5-424242D:P(A;;FR;;;S-1-5-424242)"));
    assert!(accepts(concat!(
        "O:S-1-5-424242D:AI(D;;WD;;;BU)",
        "(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)(A;OICIID;FA;;;S-1-5-424242)"
    )));
}

#[test]
fn rejects_missing_or_wrong_owner_and_missing_or_ineffective_dacl() {
    for descriptor in [
        "D:P(A;;FA;;;S-1-5-424242)",
        "O:S-1-5-424243D:P(A;;FA;;;S-1-5-424242)",
        "O:BAD:P(A;;FA;;;S-1-5-424242)",
        "O:S-1-5-424242",
        "O:S-1-5-424242D:P",
        "O:S-1-5-424242D:P(A;;FA;;;BA)(A;;FA;;;SY)",
        // CPython 3.13 mkdir(0700) uses OWNER RIGHTS in place of an explicit
        // token-user SID. The strict private-directory contract rejects it.
        "O:S-1-5-424242D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)",
        "O:S-1-5-424242D:P(A;;FW;;;S-1-5-424242)(A;;FA;;;BA)",
        "O:S-1-5-424242D:P(A;OICIIO;FA;;;S-1-5-424242)",
    ] {
        assert!(!accepts(descriptor), "{descriptor}");
    }
}

#[test]
fn distinguish_owner_rights_from_owner_mismatch_without_identifiers() {
    assert_eq!(
        verify_descriptor("O:S-1-5-424242D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)"),
        Err("unexpected grant principal")
    );
    assert_eq!(
        verify_descriptor("O:BAD:P(A;;FA;;;S-1-5-424242)"),
        Err("owner differs from process user")
    );
    assert_eq!(
        verify_descriptor("O:S-1-5-424242D:P(A;OICIIO;FA;;;S-1-5-424242)"),
        Err("no user read grant")
    );
}

#[test]
fn rejects_other_grants_even_after_a_valid_user_grant() {
    for extra in [
        "(A;;FR;;;WD)",
        "(A;ID;FW;;;BU)",
        "(A;OICIIO;FR;;;AU)",
        "(A;;WD;;;S-1-5-424243)",
        "(OA;;FR;00000000-0000-0000-0000-000000000001;;SY)",
    ] {
        assert!(
            !accepts(&format!("O:S-1-5-424242D:P(A;;FA;;;S-1-5-424242){extra}")),
            "{extra}"
        );
    }
}

#[test]
fn verifies_an_exclusive_recovery_file_before_any_write() {
    let name = format!("oblique-permissions-{}.tmp", std::process::id());
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(std::env::temp_dir().join(name))
        .unwrap();
    require_private(&file).expect("run with a private per-user temporary directory");
    assert_eq!(file.metadata().unwrap().len(), 0);
}

#[test]
fn drive_letters_are_not_proof_of_local_storage() {
    use std::path::Path;
    use windows_sys::Win32::System::WindowsProgramming::{
        DRIVE_NO_ROOT_DIR, DRIVE_REMOTE, DRIVE_UNKNOWN,
    };
    let root = Path::new("Z:\\");
    for bad in [DRIVE_REMOTE, DRIVE_UNKNOWN, DRIVE_NO_ROOT_DIR] {
        assert!(check_drive(root, |_| bad).is_err());
    }
    for good in [DRIVE_FIXED, DRIVE_REMOVABLE, DRIVE_RAMDISK] {
        assert!(
            check_drive(root, |name| {
                assert_eq!(*name, [90, 58, 92, 0]);
                good
            })
            .is_ok()
        );
    }
    for invalid in ["Z:", "Z:\\subdir", r"\\server\share\", r"\\?\Z:\"] {
        assert!(check_drive(Path::new(invalid), |_| panic!("unexpected query")).is_err());
    }
}
