# Disabled MawGram plugin copies

This crate supports local review and storage for MIG-08, F-07 and SEC-06.
A saved file remains disabled for the lifetime of this implementation. No
startup task, interpreter, SDK bridge, installer, extractor or network client
runs here. A declaration describes what its author claims. It gives no proof
of safety, origin, compatibility or actual behavior.

## Review flow

1. Ask the owner to choose **one file** on local disk. Run `preview(&path)`
   on an I/O worker. Show `review.metadata()` as plain text in the unlocked
   profile. The preview has no destination handle and writes nothing.
2. Explain that the **entire selected file** will be copied, including any
   private content the author put in it. Show its type, byte count, ID,
   display name, versions, declared permissions and dependency indicator.
   No account is in scope. No permissions can be granted. Omitted permission
   lists are distinct from empty lists. Neither means the code is safe.
3. Drop the review on cancellation, lock or profile change. Only an explicit
   decision to save the disabled copy should call
   `review.quarantine(store.plugin_quarantine(), Consent::KeepDisabled)`.
   The operation consumes the review and checks both filesystem identity and
   SHA-256 again under a shared lock. A changed source requires a fresh review.
4. Call `list(store.plugin_quarantine())` on request. Filter the returned
   metadata locally. Confirm a removal separately, then call
   `remove(store.plugin_quarantine(), &selected)`. The selection must match
   the exact stored generation. Removal leaves the original file intact and
   makes no promise of physical erasure from database pages or backups.

Keep the selected path, source digest and metadata out of logs. Reading or
mutating stored copies requires the unlocked profile's restricted class 7
handle. A single authenticated, encrypted record holds up to 32 entries and
4 MiB including framing. Updates serialize per profile. A conflicting ID,
busy writer, invalid record or exceeded limit fails without replacement.
The stored format includes a version, item count, input kind, per-copy random
generation, digest, length and exact bytes. Listing checks every entry before
returning any metadata. Raw bytes never become standalone files.

## Compatibility

The reference is MawGram 0.7.0 at `005e8da85278b1840fb67e38e31a21a6d253cd76`,
SDK 1.4.6.2. Compare `metadata_parser.py`, `exd_elyx.py`, `extera_host.py`
and `exd_desktop_sdk.md` under `Telegram/SourceFiles/extera/python`.

| Selected data | Handling |
|---|---|
| UTF-8 `.plugin` or `.py` up to 512 KiB | Read a literal declaration header. A direct child of `tdata/plugins` is permitted. No sibling or parent files are imported. |
| Standalone UTF-8 `metainfo.json` up to 16 KiB outside `tdata` | Read a strict subset of Elyx metadata. Preserve the selected JSON alone. No references are followed. |
| `.elyx`, `.eaf`, `.elyx.zip`, `.eaf.zip`, YAML, encrypted or other containers | Unsupported. No extraction, decoding or installation. |
| Plugin settings, trust, state, dependencies or AI ports | No automatic discovery, file reads or grants. Per-plugin settings schemas have no reviewed mapping yet. |

Single-file headers allow comments, simple imports, top-level single or double
quoted literals, boolean flags and bounded literal lists. The parser recognizes
the SDK ID pattern, display name, version, SDK version, dependency presence
and the nine legacy permission names. Unknown requests appear as `unknown`.
Names and versions have a restricted character set. JSON escapes in Elyx
metadata are decoded before every check. Expressions, escapes in
Python header values, complex imports and unsupported declarations can fail
review. A successful review says nothing about body syntax, standard-library
name conflicts, native compatibility, or other SDK behavior.

Tests use generated temporary files only. Run `cargo test -p oblique-plugins`.
Native Windows x64 and Apple Silicon filesystem checks remain release gates.
Signed origin, isolated execution, capability authorization, runtime quotas,
SDK adapters and package restore are outside this implementation.
