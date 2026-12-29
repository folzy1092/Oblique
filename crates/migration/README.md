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
* Portable and installed builds share the working directory layout. The
  version-gated directory reader accepts an explicitly chosen `tdata` folder.
  `extera/extera_config.cpp` stores sparse overrides in `extera.json`
  (1 MiB limit here). The file does not identify the source build. Only offer
  this route after explicit confirmation of version 0.7.0 and closing the old
  app. `extera/exd_settings_sync.cpp` stores optional local settings collections
  in `exd_presets.json` (4 MiB and 64 presets). Retain each compatible settings
  set anonymously. No searches for other files, account hashes or OS profiles.
* The Oblique interchange extension is `.obliquepreset`, format
  `oblique-preferences-v1`. The SHA-256 covers canonical JSON of the explicit
  settings object. This detects accidental corruption, and conveys no trust.
  Export omits accounts, source path, report and named presets.
  Use `export_settings_to` for exclusive creation. The selected file must
  be new and outside tdata. Windows publishes the checked stage using a
  same-directory rename through its handle. Linux and macOS use exclusive
  rename relative to the directory. None of these paths replaces a file.
* `src/rules.rs` defines 222 typed preferences. The rules are derived from
  MawGram's defaults, preset schema and actual UI consumers, with stricter
  navigation and color validation. Values remain inert until an Oblique
  consumer implements them. A successful import does not guarantee a UI
  control exists. Use `Preferences::differences` before confirmation.
  Unknown and excluded values are left in the source. The only retained
  metadata for these fields is an aggregate skip count. The reader skips
  their JSON values without materializing them as settings. The bounded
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

Preview is read-only. The worker compares source directory and file identities
and SHA-256 again under shared locks at commit and immediately before publication.
These are advisory locks on Unix. They do not replace closing the old app.
The private destination must be a dedicated directory inside a trusted user
app-data path with an existing parent. Unix directories use mode 0700 and files
0600. Component-wise capability opens disallow symlinks, reparse points, parent
traversal, special files and multiply linked inputs. Windows checks the
drive type before opening a root. It checks inherited permissions and owner
on private handles. Native DACL and power-loss durability checks remain open.

The append-only journal stages one complete verified record and fsyncs it.
An exclusively created zero-length marker carrying the sanitized record's
checksum is the publication boundary. Prior records remain unchanged. Cancel
before publication drops only the staging file. A crashed writer may leave
an incomplete record that readers ignore. `Error::CheckAfterRestart` means
publication may have succeeded and callers should first call `reopen`.
`rollback` appends the preceding revision or restores an empty selection.
The bound is 1,024 revision numbers, each up to 1 MiB. This journal holds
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
