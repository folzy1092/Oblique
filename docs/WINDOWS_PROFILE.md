# Windows profile permissions

For MIG-03, SEC-04 and SEC-11, call
`oblique_windows_shell::require_private(&handle)` on the opened Oblique
directory and each opened or newly created private file before reading or
writing data. Check recovery files, locks, stages and markers too. Keep the
handle for subsequent operations. The separate path, reparse point, object
type and hard link checks still apply. A selected legacy source remains
read-only and outside this destination policy.

The check uses [GetVolumeInformationByHandleW](https://learn.microsoft.com/windows/win32/api/fileapi/nf-fileapi-getvolumeinformationbyhandlew)
to require persistent ACLs and [GetSecurityInfo](https://learn.microsoft.com/windows/win32/api/aclapi/nf-aclapi-getsecurityinfo)
to read the owner and discretionary access control list (DACL) together.
The owner must match the process token's user SID. At least one allow entry
for that SID must grant read or list access on the object itself. The only
other permitted allow entries are for LocalSystem and the built-in
Administrators group. This includes inherited grants and grants that apply
only to descendants. A deny entry cannot cancel a disallowed grant for this
check. Unsupported entry types, missing or null DACLs and failed queries all
return `PermissionDenied` without logging names or identifiers.

The check never repairs permissions or takes ownership. Shared or redirected
directories and some enterprise policies may therefore prevent use of a
profile. This checks one point in time. It cannot protect against later
permission changes by the owner, privileged processes or code already running
as that user.

## Publication and drive selection

Use `require_local_drive` on the drive root before opening the directory.
[GetDriveTypeW](https://learn.microsoft.com/windows/win32/api/fileapi/nf-fileapi-getdrivetypew)
classifies mapped drives independently of the drive letter. Oblique accepts
fixed, removable and memory drives. The handle checks still apply.

The Windows vault and settings export publish a synced new file with one
[FileRenameInformation](https://learn.microsoft.com/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information)
request on the original file object. It uses a single UTF-16 component, a
null root and no replacement flag. It checks ownership, permissions, link
count and attributes immediately before rename. An interrupted write can
leave an unpublished stage. Oblique never tries to recover by relaxing the
single-link rule or deleting files it did not create.

## Free space before settings import

The wizard and journal use the open directory handle for
[FileFsFullSizeInformation](https://learn.microsoft.com/windows-hardware/drivers/ddi/ntddk/ns-ntddk-_file_fs_full_size_information).
The synchronous volume query counts the smaller of the caller's quota
allowance and the volume's free allocation units. The calculation rejects
incomplete replies, negative counts, zero allocation unit sizes and overflow.
A query failure stops the import. A preview cannot reserve space, so the
journal checks again on its own directory before staging. A quota or write
failure can still occur after that check.

## Native verification

Run `cargo test --locked --release -p oblique-windows-shell` on a Windows x64
test account with a private temporary directory. The permission tests use
in-memory security descriptors and one new empty file opened exclusively
with delete-on-close. The file test requires private inherited permissions.
Run the store and migration suites on the same host to cover the call sites.
Cross-compilation alone leaves runtime verification open.
