# Security review register

|Severity|Trust boundary|Mitigation or evidence|Remaining acceptance|
|---|---|---|---|
|P0|Legacy authorization, lock and wallet|Exclude credential files and old trust lists. Never share an authorization profile.|No supported state-preserving path. MIG-12 blocked.|
|P0|Account switch during RPC|Per-slot lease, generation check and separate encrypted records|Independent delayed completion, live revocation and cancellation tests|
|P0|Local storage|Authenticated records, bounded writes, no plaintext fallback. Review found linked ancestors and writable open before unlock. Added handle-based traversal, pre-auth read and regression tests.|Native ACL and keychain tests, interrupted writes and hardware acceptance|
|P0|Unknown messages, files and URLs|Bounded parsing and explicit actions. No automatic file execution or third-party requests.|TL, compressed file, media and content restrictions review|
|P0|Updater / package origin|No silent updater, no release secrets in development, no old feed|Owner key custody, signature, replay and atomic rollback tests|
|P0|Python, JS, Mini Apps, SDK calls, payments|No legacy code execution or grants, no payment actions|Isolated runtime, consent, quotas and origin verification|
|P1|Application API credentials|OS credential service only, no telemetry, no request to share secrets|Owner-provisioned test identity and real platform store checks|
|P1|Supply chain|Cargo.lock, signed registry sources where available and license inventory|Review advisories and FFI reachability on all platforms|
|P1|Legacy Ghost / protection bypass, impersonation, AI export|Intentionally excluded under Telegram API rules|Verify all normal read, typing and sponsored-message paths before production|
|P2|Rendering and input|Bounded visible rows, explicit theme state|Matched native capture, screen reader, IME and frame measurements|

## Desktop review

* A queued save could fail after switching accounts. A FIFO barrier now
  precedes switching, locking and closing. The UI keeps the old model during
  the barrier and keeps its draft after a failed write. An unavailable draft
  remains read-only. The worker drains accepted writes on shutdown.
* A masked input retained an undo snapshot. The form now clears the input
  undoer after each frame. A lock or account switch drops edit states and
  focus. This provides no guarantee about operating system swap or copies in
  underlying input and graphics libraries.
* Logout removes the session and outbox. An encrypted owner association stays
  with the local slot to prevent another identity from using its drafts. Use
  another slot for a different account. Device testing remains open.

If a slot already contains a session or drafts and has no verified owner
record, opening a fresh identity fails. A failed save during lock or close
hides conversations, releases the active transport and preserves unsaved
drafts in process memory pending a retry. Closing without saving requires a
separate warning and confirmation. The data is not durably saved until the
write succeeds. Use the OS lock for system-wide protection.

## Interrupted profile creation

Opening or creating a store in a validated private directory can clean up
an unpublished creation stage before passphrase verification. This operation
does not authenticate the profile or grant access to its records. It uses
one fixed marker, `oblique-create-v1.lock`, and derives the stage name from
its nonce. It never scans the directory for files ending in `.part`.

Recovery requires a valid marker and matching file identities, exclusive
access, private permissions and single-link regular files. It leaves busy
files, links, unknown entries and legacy stages without a marker in place.
A verified marker whose stage is already gone can be removed on its own.
A leftover marker can prevent new creation without preventing an existing
profile from opening. A crash before marker publication may leave files
that cannot be identified for cleanup.

Windows removes the checked object by handle. On Unix, persistent identity
also requires a nonzero file birth time. Where that is unavailable, creation
can proceed without a marker and interrupted stages remain on disk. Unix
locks coordinate cooperating processes in a private directory. Checking the
entry against the open file and removing or renaming it are separate operations.
Another process running as the same user or with elevated privileges can
change the directory between those operations. This protocol provides no
protection against that case.

## Interrupted profile recovery

A forced shutdown can leave redb unable to open a read-only handle. Oblique
checks the header of an encrypted scratch copy under the private directory,
then permits repair of the original only after successful authentication.
The copy needs space for approximately one additional database. The defensive
upper bound is 16 GiB. The worker fails closed if space is unavailable. Tests
force a process exit after committing seven synthetic slots and an outbox,
check byte equality after a wrong passphrase and reopen the profile twice.

## Dependency review on 2026-12-29

[RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543)
flags unmaintained chrono versions. The desktop clock now uses the Jiff
version already linked by the transport. Cargo.lock can retain an optional
chrono resolution through serde_with. Inspect the enabled graph and packaged
SBOM for each native target. No advisory exception is configured.

## Interrupted import and content protection

* [Independent migration follow-up](docs/reviews/wizard-crosscheck.md) covers
  stale windows, sparse settings replay, report-only undo and recovery after
  an interrupted save. The two stores still publish separately. The app
  reports differences and requests a decision before restoring settings.
* At `58b3cb3` search results, deletion previews and the outgoing editor
  respect known group restrictions. Replacement starts empty for protected
  chats. At `528ca6f` the worker tightens permissions on overlapping dialog,
  history and search responses before making new rows visible. No extra
  permission is inferred from a missing peer. At `5473d07` logout and account
  changes clear stale egui selections, popups and display searches. These
  checks leave existing system clipboard contents untouched. Per-message
  Telegram flags still govern private chats. Live revocations need testing.
* `80e94d6` displays a short anonymous incoming call notice only in an
  authorized chat view. It does not answer calls, request device access or
  retain a call log. Real media and device support remain open.
