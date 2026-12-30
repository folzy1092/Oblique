# Oblique migration boundary

The current importer transfers nonsecret preferences. **It cannot import a
signed-in Telegram session.** Do not point development builds or tests at a
personal profile. Keep MawGram and its original directory intact. The safe
recovery option is to reopen MawGram, with Oblique closed. Never copy a live
authorization into two clients or revoke it to clean up an import.

## Input contract

Reference [MawGram 0.7.0 at 005e8da8](https://github.com/folzy1092/MawGram/tree/005e8da85278b1840fb67e38e31a21a6d253cd76).
All source paths below are relative to Telegram/SourceFiles in that revision.

* The preferred portable input is a user-selected `.mawpreset` file from
  `extera/maw_presets_store.cpp` with format `mawgram-preset-v1` and a
  settings object. Its 128 KiB limit matches the old reader. Author, title,
  description and display metadata never enter the destination.
  When a preset explicitly sets `maw_avatar_shape` to 7 or 8, the preview
  shows both results. Oblique keeps the pentagon or hexagon the writer saved.
  The 0.7.0 preset reader limits this field to 6 (Sun), even though
  `extera/maw_glass.cpp` supports 0 through 8. An inherited shape or a
  direct import of the main settings does not trigger this comparison.
  Saved sets from `exd_presets.json` also use the full range in MawGram
  (`extera/exd_settings_sync.cpp` calls `Config::importJson`).
* Portable and installed builds share the working directory layout. The
  version-gated directory reader accepts an explicitly chosen `tdata` folder.
  `extera/extera_config.cpp` stores sparse overrides in `extera.json`
  (1 MiB limit here). The file does not identify the source build. Only offer
  this route after explicit confirmation of version 0.7.0 and closing the old
  app. `extera/exd_settings_sync.cpp` stores optional local settings collections
  in `exd_presets.json` (4 MiB and 64 presets). Retain each compatible settings
  set anonymously. No searches for other files, account hashes or OS profiles.
* The Oblique interchange extension is `.obliquepreset`. All three versions
  replace the main set and preserve saved sets. `oblique-preferences-v1`
  continues to use MawGram defaults for missing keys. Its SHA-256 covers
  the canonical JSON of the explicit settings. When the reviewed set uses
  Oblique defaults, the writer uses `oblique-native-preferences-v2` instead.
  The SHA-256 covers that exact ASCII tag, one zero byte and the same
  canonical JSON. This detects accidental corruption and conveys no trust.
  Older Oblique builds reject v2. A v1 file exported from sparse overrides
  before this change cannot reveal which defaults were originally intended.
  Review the preview or re-export the original set with the current build.
  `oblique-display-v3` adds the current interface layout. Its digest covers
  the ASCII format tag, a zero byte, the canonical `Display` object in Rust
  declaration order, a zero byte and the canonical explicit preferences.
  It uses Oblique defaults. The closed display object holds system/light/dark
  selection, compact chat rows, chat details, archive visibility and optional
  player position and small radius. Those last two values are cleared when
  a later legacy preset explicitly changes the top rail or radius respectively.
  The v1 and v2 encodings are unchanged. Old readers reject v3.

  The unlocked wizard can export current choices without a previous import.
  It starts from the reviewed main preferences and overwrites only the typed
  controls supported by the client. Inactive compatible keys remain intact.
  Replaying the snapshot must reproduce the current appearance before the
  save dialog can open. Export from the journal remains a separate action.
  Export omits accounts, source path, report and named presets.
  Use `export_settings_to` for exclusive creation. The selected file must
  be new and outside tdata. Windows publishes the checked stage using a
  same-directory rename through its handle. Linux and macOS use exclusive
  rename relative to the directory. None of these paths replaces a file.
* `src/rules.rs` defines 222 typed preferences. The rules are derived from
  MawGram's defaults, preset schema and actual UI consumers, with stricter
  navigation and color validation. Unrecognised double-click or Studio
  effect IDs are adjusted to disabled, avoiding accidental actions or
  unrelated effects. Values remain inert until an Oblique
  consumer implements them. A successful import does not guarantee a UI
  control exists. The preview and reopened report distinguish explicit
  supported choices from settings retained without applying them.
  The wizard uses `Preferences::explicit_differences` for the stored
  overrides and compares the projected UI separately. The lower-level
  `Preferences::differences` applies MawGram defaults on both sides.
  A known MawGram setting with a value of the wrong type or range is dropped
  on its own and counted, as in `maw_presets_store.cpp::Sanitize`. The other
  settings stay available. The preview shows the count and the names of the
  dropped settings before confirming. The journal keeps the count alone.
  Qt reads `20.0` or `2e1` as 20, so whole numbers are accepted in any JSON
  spelling, and rail lists in any letter case. Two differences are deliberate.
  A fraction or an out-of-range number is dropped where Qt would read zero.
  A wrong type in `extera.json` is dropped and reported, although MawGram
  itself reads such a value as off or zero without a message.
  An unknown but well-formed side rail ID is skipped the same way as in
  `maw_side_rail.cpp::ActiveIds` and counts as an adjustment. An input
  without a single valid known setting is refused. For a directory this
  includes the saved collection. A `.obliquepreset` is an exact
  checksummed export, so one invalid value still refuses the whole file.
  Unknown and excluded values are left in the source. New reports retain
  counts only, grouped by plugin, connection, local, restricted and other
  fields. Earlier journals still show their aggregate count. The reader
  skips their JSON values without materializing them as settings. The bounded
  source buffer is wiped after use. There is no general string setting.
* `storage/storage_domain.cpp` lines 616–703 encrypt the roster and active
  slot. `main/main_domain.h` allows at most 100 slots, numbered 0–99.
  `storage/storage_account.h` and `storage/localstorage.h` describe separate
  account state, Qt drafts and theme assets. No authorized interoperable
  access has been established. Real previews report `AuthStatus::Unsupported`
  and no slots, meaning the real account count is unknown. Local unlock,
  QR or phone sign-in and Telegram 2FA belong to their own authorized
  flows. No credentials, plugin files or trust, private paths, wallet data,
  local message databases, downloads, video files or Qt theme assets are
  imported. Never infer that the user had zero accounts or that a canceled
  authorization deleted them.

## Transaction and recovery

Finder and Explorer can add `.DS_Store`, `desktop.ini` or `Thumbs.db` to any
folder a user opens. The journal ignores plain files with those names. It
never opens or removes them. A link or a directory with such a name and any
other unexpected entry still mean `Error::ProfileConflict`.

Preview is read-only. The worker compares source directory and file identities
and SHA-256 again under shared locks at commit and immediately before publication.
These are advisory locks on Unix. They do not replace closing the old app.
The private destination must be a dedicated directory inside a trusted user
app-data path with an existing parent. Unix directories use mode 0700 and files
0600. Component-wise capability opens disallow symlinks, reparse points, parent
traversal, special files and multiply linked inputs. Windows checks the
drive type before opening a root. It checks inherited permissions and owner
on private handles. Native DACL and power-loss durability checks remain open.

The wizard calls `Plan::review_against` before showing the diff. A MawGram
preset applies only explicit keys as in `maw_presets_store.cpp::ApplySafe`.
A complete Oblique export replaces the main settings. Both keep the existing
saved sets. A directory import uses the sparse MawGram defaults and replaces
the saved collection. If only the collection has compatible values, existing
main overrides survive. The report separates incoming and retained settings.
The journal lock guards the reviewed selection during commit and `rollback_if`.
A stale selection requires a fresh review. An identical retry adds no history.

Before displaying the confirmation button the wizard calls
`Plan::inspect_storage`. This binds the preview to the checked absolute
destination, verifies the existing journal type, roster and selection, and
compares the estimated journal growth with bytes available to the caller.
When the directory is missing, the existing parent supplies the volume.
Preview creates neither a directory nor a lock file. An identical retry
needs zero additional journal bytes. The numbers stay in memory and expire
with the plan. They do not cover a new vault, media or other applications'
future writes. The writer queries the opened directory again before staging
and checks the results of all writes and syncs. See
[Windows profile checks](../../docs/WINDOWS_PROFILE.md) and
[preview tests](tests/space_preview.rs).

The rollback dialog uses a read-only `preview_undo`. The preview binds the
current and preceding revisions under a shared lock. Before confirming, check
which style and send warnings will be restored. A profile without a matching
vault checkpoint offers to undo the report entry only. A new profile uses the
predecessor stored on disk even after the wizard has been restarted. The
worker revalidates both records and marker identities under the publication
lock. A newer revision, even with identical preferences, needs a new preview.

### Applying one imported preset

After importing a compatible collection, open the report or choose **Наборы
MawGram** in Settings before connecting to Telegram. Choose **Посмотреть
набор №…** to see the effective appearance and send warnings. Expand **Все
параметры набора** to inspect the explicit values, including overrides equal
to a MawGram default. **Отменить** discards the preview. Only **Применить
набор** publishes it. **Откатить перенос** and **Подтвердить откат** return
to the previous selection, including its appearance and warning choices.

The list contains only numbered, compatible settings sets. The original names,
excluded values and source location never enter it. As in MawGram 0.7.0
`exd_settings_sync.cpp::ApplyPreset` and `extera_config.cpp::importJson`,
only supplied keys override the main set. The existing collection stays
intact. The saved-set report counts its canonical settings bytes and accepted
keys. It performs no new file import. The worker checks the exact selection
under the journal lock, so changing the collection invalidates a preview.
Reapplying the same set after editing the affected native choices creates a
separate undo step. Retrying the same transaction creates none. Only the
merged main set enters a subsequent export from the journal. Exporting
current choices instead also includes edits made after the last import.

### Layout before first unlock

A full v3 file chooses the compact list and profile panel. Applying a
MawGram preset over it keeps that layout. Undoing only the preset leaves
later manual layout edits intact, even after an interrupted undo. The
journal records `inherited_display` only when an overlay could otherwise
be confused with a full replacement. Saved sets, adjusted or skipped
inputs, count differences and inputs shorter than their minimum v3 encoding
already identify an overlay. Neither this marker nor the account list
enters a portable export.

Older readers cannot read a record with the new marker or with a nonzero
count of invalid values. Keep profiles
separate across development builds. An older unmarked record that is
indistinguishable from a full v3 selection retains the original full-layout
undo behavior. Check the preview before confirming. Never edit the journal
to remove the marker.

An undo restores the checkpoint taken before the import. If that import did
not change the light or dark choice, a theme selected by hand after it
stays, and the dialog says so. This always holds for a MawGram preset. A
directory import and any `.obliquepreset` can change the theme, and then the
undo restores it. The dialog lists the resulting changes before confirmation.
A profile with such a checkpoint stores `keep_night`. Builds without this
field refuse to open that profile, so do not go back to an older build.

### Publication and rollback

The append-only journal stages one complete verified record and fsyncs it.
The creating handle stays open while the stage identity and bytes are checked.
Cleanup skips a replaced entry. Reopen requires the exact compact v1 encoding
so duplicate settings and omitted fields fail even with a matching checksum.
Checksums detect damage. They cannot protect against a malicious local owner
who can rewrite the directory or race filesystem operations.
An exclusively created zero-length marker carrying the sanitized record's
checksum is the publication boundary. Prior records remain unchanged. Cancel
before publication drops only the staging file. A crashed writer may leave
an incomplete record that readers ignore. `Error::CheckAfterRestart` means
publication may have succeeded and callers should first call `reopen`.
`rollback` appends the preceding revision or restores an empty selection.
New imports stop after 1,024 revision numbers, each up to 1 MiB. Undo
can use another 1,024 numbers, plus 32 for interrupted stages. This covers
even a full journal written before the reserve existed. Unpublished stages
also count against these finite limits. When the reserve is exhausted the
preview refuses the operation. Free space is still checked on each write.
Builds predating this reserve cannot read numbers above 1,024. Do not edit
or remove journal files to switch versions. This journal holds
only reviewed public preferences and optional synthetic test data. It is
not an encrypted vault and cannot store real sessions or real draft text.

## Offline validation

```sh
cargo test --locked -p oblique-migration
cargo test --locked -p oblique-migration --features fixtures
cargo clippy --locked -p oblique-migration --all-targets --all-features -- -D warnings
```

The opt-in `fixtures` feature generates a separate
`oblique-synthetic-v1.json`. It validates 1–100 unique slots and their
active slot, per-slot draft, cursor, anchor, playback position, muted,
offline and pending state. Pending state cannot submit a message.
A synthetic journal cannot accept a real settings profile or vice versa.
These tests use independent synthetic JSON, including the legacy preset
envelope. They do not demonstrate interoperability with a running Qt reader
or writer, a personal profile or live authentication. Fault tests inject
disk/permission errors and terminate a process on either side of publication.
They do not exhaust a real drive or simulate physical power failure.

### MIG-07 scale and recovery lab

Run the two scale tests on a disposable local filesystem with room for two
48 MiB archives plus filesystem overhead. There is no source path argument.

```sh
cargo test --locked -p oblique-migration --features fixtures --lib fixtures::scale -- --nocapture --test-threads=1
```

The [lab](src/fixtures/scale.rs) compiles only for tests with `fixtures`.
It creates its own temporary directories and uses the migration crate's
private file opens, shared read locks, identity checks, exclusive creation,
sync operations and real preference journal. Only the lab associates a
separate archive with a journal profile by hashing its serialization. The
two test profiles have different active slots and distinct hashes. This
scheme cannot version unrelated cache changes to an identical profile.

The [generator](src/fixtures/scale/pages.rs) produces local chat and message
IDs, draft text and cursors, inert pending rows, packed 32×32 RGB PPM
thumbnails and one 1024×1024 RGB PPM wallpaper in 16 bands per slot.
Each source also has one unsupported extension per slot, counted and left
out of staging. Only the generated page list is eligible. Each pass reads
one page at a time, checks SHA-256 against the deterministic recipe and
counts records from verified bytes. The limits are 256 KiB per page,
384 pages and 48 MiB per archive, with a 90 s budget checked between
pages per scan. The budget cannot interrupt a blocked system call.

| Slot | Chats | Messages | Media thumbs | Emoji thumbs | Drafts | Pending | Themes |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 8 | 4,100 | 41,000 | 1,025 | 1,025 | 111 | 58 | 1 |
| 0 | 2,300 | 23,000 | 575 | 575 | 63 | 33 | 1 |
| 3 | 1,200 | 12,000 | 300 | 300 | 33 | 16 | 1 |
| 4 | 1,000 | 10,000 | 250 | 250 | 28 | 15 | 1 |
| 10 | 800 | 8,000 | 200 | 200 | 22 | 12 | 1 |
| 7 | 599 | 5,990 | 150 | 150 | 17 | 8 | 1 |
| 1 | 1 | 10 | 1 | 1 | 1 | 0 | 1 |
| **All** | **10,000** | **100,000** | **2,501** | **2,501** | **275** | **142** | **7** |

The test first accepts a smaller profile. Cancellation after 140 staged
pages and a same-size bit flip in staging each preserve that selection.
The retry verifies staging and checks the source again before committing.
Repeating the journal commit leaves a single undo step. Fresh reader
processes check the previous selection, the full selection, rollback to
the previous selection and rollback to empty. Each reader regenerates
the expected hashes without opening the source and compares its own
counts with the preview. A separate test replaces an input with an
identical copy under a new file identity and exceeds the page size limit.
Both fail before publication.

The local Linux x86-64 debug run with Rust 1.101.0 verified 41,570,086
bytes across 280 files, with 197,440 bytes in the largest page and seven
skips. Slot 10 was active and slot 3 remained offline.
In one shared-host run the successful copy including both verification
passes took 7.22 s, and the full large-profile scenario took 19.81 s.
Sampling the serial scale test process's Linux `VmHWM` every 20 ms
observed 3,428 KiB, excluding child processes and filesystem cache.

The Windows x64 test target passed `cargo check`. Runtime checks on
Windows x64 and Apple Silicon M5 remain open. These observations cover
generated data and fresh reader processes only. They do not establish
legacy cache compatibility, archive encryption, concurrent-writer or
power-loss safety, lazy migration, network retries, GUI restart, sign-in
or real message delivery. No production reader gained access to history,
drafts, media, session data or any profile paths.

### First run with an empty vault

Before confirming, expand the comparison to inspect the effective appearance
and the compatible keys that differ from the previous set or from the MawGram
0.7.0 defaults. The journal records which defaults apply to a chain of sparse
presets. This preserves the native background and other unspecified choices
when the app exits after approval but before the first vault is created.
Existing encrypted preferences remain authoritative after unlocking.

Cold startup opens only the latest committed profile. On **Создать локальный
профиль** after a reviewed import, the vault worker follows the selected
undo links under the same lock. It reduces each record to an appearance
checkpoint and its selection digests before encrypting the initial
preferences. It keeps at most two history records in the iterator and up
to 1,024 compact checkpoints. The worst case is one pass over 1,024 records
of up to 1 MiB each. A corrupt ancestor stops creation. Abandoned branches
are ignored. This replay never runs when opening an existing vault or
starting fresh. A restart between selecting a preset and creating a vault
therefore preserves the ability to undo that load separately.

After a settings import, Continue opens the local vault form on first run.
The user may choose 1–100 new empty slots and a starting slot. Seven is an
explicit convenience choice. This cannot discover or connect MawGram identities.
The selection stays in memory until the user creates the new vault, with no
Telegram request. Back discards the selection and returns to the report.
Undo affects the preferences. It cannot remove or transfer a Telegram login.

### Interrupted first run and rollback

Creation of the encrypted profile holds the import lock for the whole
operation. If another window has rolled back or replaced the reviewed set,
creation stops. If it has already created a vault, a stale first-run window
cannot publish a different selection. Starting fresh deliberately ignores
the selected settings and leaves the import history intact.

The import journal and encrypted preferences are separate durable records.
A power loss can interrupt the update between those writes. On unlock the
login page and wizard warn when their selections disagree. The wizard can
remove an unpaired import from the report without resetting existing settings.
Repeat a reviewed import to apply it to the vault. When a previous encrypted
checkpoint matches an interrupted rollback, choose
**Завершить прерванный откат** to restore appearance and send warnings.
Unlock refreshes the report under the vault lock. Recovery requires the
actual undo publication, the applied source and its matching predecessor.
An absent journal is not proof of a rollback to an empty selection. A new
import of identical values does not qualify either. The worker validates
the file identities again and holds the journal read lock until the vault
writer confirms the restored preferences. Cancellation is checked before
the writer starts the transaction. This operation never changes account
sessions. Check the warning settings
before connecting. A damaged journal cannot authorize restoration.
