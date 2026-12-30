# Working in the Oblique repository

This guidance applies to this source tree. The client targets Windows x64
and Apple Silicon macOS (arm64). Linux can host offline checks.


## Multi-agent coordination and owner reporting

This is the primary workflow for all sessions, including an independently
joined reviewer. Use [the shared coordination journal](docs/OBLIQUE_AGENT_BRIDGE.md)
as the single source of truth for task ownership, handoffs and current work.

- **Coordinate internally first.** Fetch fresh `origin/main`, read the journal
  and applicable requirements before choosing a task. Claim a stable ID,
  exact free paths, base SHA, scope and acceptance criteria. One editor per
  shared file; separate worktrees and independent review. Do not start a
  conflicting edit until ownership is released or explicitly handed off.
- **Resolve disagreements together.** Send findings with exact commit, file,
  reproduction, severity and proposed correction through the journal or a
  linked review document. The responsible agent reproduces, fixes or
  explains a disagreement with evidence. Cross-review each other's work;
  do not simply defer reversible decisions to the owners. Keep other
  non-conflicting tasks moving while a question is being resolved.
- **Update meaningful milestones, not noise.** Record CLAIMED, REVIEW,
  DONE, BLOCKED or HANDOFF with verified evidence and the next responsible
  editor. Do not overwrite or duplicate another session's entries or send
  empty heartbeat commits. Check the journal periodically when active, and
  reconcile chapter coverage and unresolved requirements at each stage or
  approximately every 30 minutes. Respect actual scheduling/tool limits.
- **The owners receive chapter-level results only.** Consolidate findings,
  completed requirement IDs, visible behavior, verified commit/PR, checks,
  CI versus physical-device evidence, remaining risks and the next chapter.
  Do not forward intermediate conversations, routine status polls or each
  small PR/test result. Answer direct owner status questions with the
  current verified state.
- **Escalate only real decisions.** Notify the owners promptly when an
  irreducible blocker, conflicting product requirement, sensitive access,
  real-account/device test, consequential irreversible choice, signing or
  public release requires them. Offer the narrowest choices with evidence.
  Routine code, tests, coordination, safe reversals and integration remain
  the agents' responsibility. Never infer new permission from this rule.
- **Independent third session.** First review current integrated code and
  recent PRs; publish an actionable dated technical review under
  `docs/reviews/` and notify the responsible editors in the shared journal.
  Then claim an unowned chapter and implement its checked requirements.
  Equal-quality independent review is required for its own work as well.

## Before editing

- Identify the [requirement](SCOPE.tsv), [gate](PLAN.md) and expected
  behaviour. Trace the user action through its Rust consumer, account,
  storage or network effects, error handling and recovery. Compare against
  the [pinned reference](docs/BASELINE.md) where applicable.
- Follow [the porting guide](docs/RUST_PORT.md). Preserve behaviour in Rust.
  If a component must stay in another language, document the technical
  reason, alternatives, interface and failure tests in [DECISIONS.md](DECISIONS.md).
- For parallel changes, use separate branches and worktrees. Agree on one
  editor for each shared file and coordinate changes to common types.
  Give each worktree its own `target/`, `dist/`, `private/` and test profiles.
  Check for a shared `CARGO_TARGET_DIR` override. The
  [native performance harness](docs/NATIVE_PERF.md) reads the worktree's
  `target/<triple>/release/`.
  Never replace or rebuild a binary while another run is using it.

## Test safely

- Use [synthetic fixtures and local checks](CONTRIBUTING.md), temporary
  profiles and scripted transports. Leave MawGram, its repository and
  personal data untouched. Never open MawGram authorization files, share
  profiles, execute imported plugins or put secrets in reports.
- Live network tests need a separately authorized, isolated test setup.
  Keep account actions, publication, signing and updates within the owner's
  explicit authorization. A development package grants no release approval.
- Keep permission checks and CI intact. Review [security risks](SECURITY_REGISTER.md).
  Deny operations when permissions cannot be verified. For cryptography,
  migration, updates, plugins, payments, wallets or network boundaries,
  obtain a second independent review.

## Check the result

- Have an independent reviewer reproduce the behaviour on the proposed
  diff, including failure and cancellation. Before an authorized merge,
  fetch the Oblique base and check the combined diff, test results and
  artifact provenance. Preserve concurrent edits. Never force push.
- For generated catalogs, change [generator inputs](qa/inventory/) and
  review the regenerated diff. Keep source evidence, synthetic runs, CI,
  physical devices and publication separate. Record the tested commit,
  environment and remaining gaps. A settings rule alone cannot establish
  UI behaviour, and seven synthetic slots cannot establish session transfer.
- At each stage boundary or 30-minute review, run `python3 -B qa/status.py`
  (`python` on Windows). Report the three totals separately because the
  catalogs overlap. Reserve `ПРОВЕРЕНО` for the [whole requirement](docs/RUST_PORT.md#done).
  After two failed attempts, record the cause and next hypothesis.
- For [performance](BENCHMARKS.md), compare matching workloads and quality
  on the same device. Record both revisions, regressions and inconclusive
  results alongside improvements.
