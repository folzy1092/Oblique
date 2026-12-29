# Independent storage and update review

Review baseline `1fb3f7a`, including the Windows DACL changes in `a87e5a8`.
The acceptance criteria were MIG-01–05, MIG-09–12, SEC-04, SEC-09, SEC-11–12
and REL-02. The tests used only disposable, synthetic data. No personal
profiles, credential stores, Telegram sessions or live release feeds were used.

## Findings and corrections

| Priority | Evidence | Change and verification |
| --- | --- | --- |
| P1 | Windows profile creation and settings export linked a completed stage to its final name, then unlinked the stage. Interruption between operations left a multiply linked file that readers reject. The existing synthetic hard-link test reproduces the rejection. The Windows interruption itself was identified in source. | Publish through the held file object in one same-directory NT rename with replacement disabled. A new portable regression checks failure before publication, a single final name and successful reopen. A Windows-specific regression checks a late collision and reuse of the open handle after a Unicode rename. |
| P1 | A mapped share has ordinary drive-letter syntax. Prefix checks alone allowed the importer, vault and update reader to attempt a remote open. This was identified in source. | Check the drive class before opening the root. A Windows test injects local, unknown and remote classifications without connecting to any share. |
| P1 | Update staging trusted the directory permissions checked before confirmation. The new synthetic Unix test changed only a disposable fixture directory during confirmation. Before correction, staging returned success. | Check the held directory again at commit, on creation and before receipt publication. The regression now returns `UnsafePath` and leaves the directory empty. The development verifier still has no release pins. |

## Other boundaries checked in source

* The Windows permission check reads the owner and DACL from the same live
  handle. It requires the process user's ownership and a grant for that user.
  Missing descriptors, unsupported grants and grants to other principals
  outside SYSTEM and built-in administrators fail closed. It does not change
  ACLs or take ownership. Permission checks are point-in-time checks.
* Recovery copies a dirty encrypted database only to a bounded temporary file
  under the checked directory. A wrong local passphrase leaves the original
  bytes intact in the synthetic crash test. It takes one extra database's
  worth of free space during repair.
* The explicitly selected MawGram 0.7.0 directory reader only examines
  `extera.json` and optional `exd_presets.json`. Seven-slot previews, active
  slot, pending state and synthetic drafts use the isolated fixture schema.
  A real import cannot recover authorization, account order or private drafts.
  The source remains intact. Actual accounts need separate sign-in.
* The update verifier stages inert bytes and retains a signed receipt as a
  replay floor. Interrupted updates may require manual review. No installation,
  key rotation, owner-signed update or production rollback was tested.

## Evidence limits

Linux x86-64, Rust 1.101.0, locked dependencies. The baseline passed 41 tests.
The revised suites pass 17 migration, 12 store and 14 update tests with all
features. Clippy checked the Windows x64 MSVC shell, migration and store code
including tests from Linux. The updater's Windows cross-check stopped at
`ring` because the host lacks MSVC `lib.exe`. Linux checked the updater.

The team reported that the earlier Windows package test step in run
`52627987415` passed. Separate synthetic capture run `52628348542` rejected
its temporary directory. [CPython 3.13.17 mkdir](https://github.com/python/cpython/blob/v3.13.17/Modules/posixmodule.c#L5652)
uses the OWNER RIGHTS SID for mode 0700. That descriptor lacks the explicit
user grant required here. A new Windows test checks this descriptor in memory.
This source-level explanation awaits a rerun with a disposable directory
granting access explicitly to the runner's SID. The production DACL policy
remains unchanged.

The Windows-only tests require a native run of this revision. A previous
runner, cross-compilation or the Linux fixtures cannot establish the Windows
rename, ACL or crash behavior. Physical power loss, enterprise ACLs,
Windows hardware and Apple M5 acceptance remain open. MIG-12 and the
production release gates remain blocked.

Run the following in a disposable test account with a private temporary
directory on Windows x64 and Apple Silicon.

```sh
cargo test --locked --release --all-features -p oblique-windows-shell -p oblique-migration -p oblique-store -p oblique-update
```
