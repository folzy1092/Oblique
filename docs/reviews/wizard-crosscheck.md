# Independent review of the first-run wizard

Reviewed `680a94c` against MIG-03, MIG-05, MIG-06, MIG-11 and MIG-12.
All inputs were generated in disposable local directories. The review used
Rust 1.101.0 on a Linux x86-64 test host with Cargo offline. Neither target
OS was exercised here.

## Findings on the reviewed revision

| Priority | Reproduction and observed result | Required behavior |
| --- | --- | --- |
| P1 | Open the seven-slot creation form with send warnings disabled by a preset. Roll back that selection from a second window. Submitting the stale form still published `profile.redb`. The source bytes and empty journal selection survived. | Check the reviewed selection under the journal lock through publication of the new vault. Reject stale first-run imports and rollbacks after another window creates the vault. |
| P1 | Reconstruct a stop between publishing the journal and saving an existing vault's checkpoint. Unlocking restored native preferences. Repeating the identical import had no effect. Confirming rollback then replaced the user's accent, night mode, quick bar and send-warning choices with defaults. A second vault reopen confirmed the loss. The roster, active slot and source survived. | Keep encrypted settings authoritative. A rollback without a matching checkpoint must preserve them. Explain when the report and applied preferences differ. |
| P2 | Before creating a vault, import a preset with `md3=false`, `maw_glass=true` and `maw_opt_static_md3e=true`. Import a second preset setting only the latter two flags to false. The live result used Expressive mode with motion off. Cold replay used Classic with motion on. | Preview and apply the merged first-run selection with the same defaults as cold replay. Preserve existing vault overrides when applying sparse presets. |

The two P1 regressions are `stale_first_run_cannot_create_a_vault_from_rolled_back_settings`
and `interrupted_journal_publication_does_not_discard_existing_vault_choices_on_undo`.
The interruption test sets up the exact on-disk boundary. It does not simulate
hardware power loss.

## Evidence and limits

* The 28 existing focused tests passed. Six desktop tests covered setup bounds,
  cancellation, fresh-process reopen, rollback, empty slots, account isolation,
  delayed saves and sparse undo. Ten migration tests covered journal integrity,
  interruption, stale sources, cancellation and synthetic rosters. Twelve
  default-feature integration tests covered the actual settings readers,
  redaction, bounds, path checks, exports and preservation of source bytes.
* The seven-slot fixture preserves synthetic order, selected slot and generated
  view data. The ordinary first-run form creates 1–100 empty slots. A seven-slot
  run reopened with slot 7 selected and no session, owner, outbox or draft records.
  The fixture reader is opt-in. Neither route recovers a legacy identity.
* The selected MawGram 0.7.0 directory reader opens `extera.json` and optional
  `exd_presets.json` read-only. Explicit preset files use separate readers.
  Unsupported values stay in the original files. Reports retain counts by
  class. No source overwrite, network operation or authorization transfer
  was observed in the reviewed paths.
* MIG-12 remains blocked. Windows x64 and macOS on Apple Silicon M5 still need
  native installation, first-run UI, cancellation, crash recovery and rollback
  checks. Safe legacy authorization and account migration remain unverified.

## Follow-up on 9a57609 and e0045dc

The independent rerun of eleven regressions passed on the development host.
A stale first-run form can no longer publish a vault after another window
has rolled back the approved selection. A separate fresh start can proceed
without reading a damaged record while keeping the same exclusive lock.

The interrupted import and interrupted undo paths passed in both directions.
An accepted import followed by a second interrupted publication retained the
first encrypted checkpoint and all 28 synthetic records in seven slots.
The UI now warns at login and offers explicit recovery for an interrupted
undo when the preceding selection matches the encrypted checkpoint. A third
import made before resolving a missed second publication previously discarded
that checkpoint. The regression now rolls back all three revisions and
restores the original send-warning preference. A two-preset chain that
changes related appearance flags matches a fresh start.

The independent tests reconstruct process boundaries with generated inputs.
They provide no evidence for transferring active Telegram sessions.
