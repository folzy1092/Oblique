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
- **Coordinator failover (15 minutes).** If a blocking decision or handoff
  is explicitly requested in the shared journal and the coordinator fails
  to respond for 15 minutes, Claude review assumes temporary coordination.
  The other active lead (Rust/Astra) continues directly with Claude. If either
  is unavailable, the remaining responsive lead coordinates. Verify fresh
  main, open PRs and last real work; silence is an unconfirmed availability
  status, not proof of exhausted limits. Record the UTC deadline, takeover,
  current owners, next priorities and evidence in the shared journal.
  Unblock independent work immediately; transfer a stale task only after
  checking its branch/PR and fencing off concurrent edits. Never overwrite
  private/uncommitted work, force-push, undo an active owner's changes,
  relax review/CI or infer release/secret permissions. On return, reread the
  journal and explicitly acknowledge new ownership before taking work.
  Keep owner notifications to consequential blockers or chapter milestones.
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


**Worker capacity reporting.** In each meaningful bridge update, and at least every 15–30 minutes while actively working, publish a machine-readable current-wave count: `AGENTS total=N active=N completed=N blocked=N`. Use actual unique launched workers only; categories are mutually exclusive and sum to total (use `?` for truly unknown, not invented numbers). Do not combine lifetime counts, separate projects or model guesses. Include active chapter IDs, exact source/PR, evidence and next free work. When an independent worker finishes, claim the next genuinely free useful task, while other branches await CI. Assign independent coding and review roles as capacity permits, but never fabricate activity or duplicate ownership. The coordinator's local dashboard consumes the count; preserve the one shared bridge and do not write empty heartbeat commits.

## Authorized local compute and build acceleration

- When a suitable owner-authorized computer is connected, use it for native
  builds and tests instead of waiting idly for GitHub Actions. Cloud work,
  independent reviews, local native tests and hosted CI may run concurrently.
  Keep hosted required checks intact; a local pass is not a hosted CI result
  or a real-account/device acceptance claim.
- Verify the actual OS/toolchain, available RAM, disk type and free space.
  Prefer the owner's authorized fast NVMe for uniquely named, isolated
  checkouts and build targets; preserve existing files, use existing
  dependency caches, and avoid re-downloading or recompiling unrelated work.
  Never let parallel checkouts write the same build target.
- On the owner's Windows PC, use Normal or AboveNormal for the build process
  only; start with four jobs when about 8 GiB is available, scale toward six
  when measurements show memory/CPU headroom, reduce load if paging or
  available memory below roughly 2.5–3 GiB. Never use Realtime, change
  unrelated process priorities, alter system/security settings, or install
  large toolchains without authorization. Report measured time, exact SHA,
  platform, test counts and resource constraints rather than claimed speedup.
- After each completed local job, remove only that job's explicitly owned
  generated target and disposable test directories after child processes exit;
  retain exact source and logs. Verify paths/ownership markers and never touch
  active builds, shared Cargo/toolchain caches or user data. Preserve strict
  per-run private test directories using the repository CI recipe.
- Use synthetic data and separate test profiles; do not read credentials,
  personal files or production account data. Never weaken a security gate to
  fit the execution environment. Use the existing shared review queue and
  commit only fully checked work; keep independent tasks moving.
- Product branding is Oblique. Ordinary commit messages and PR descriptions
  describe the implemented Oblique behavior; preserve required copyright,
  license and technical source attribution. Do not rewrite history.

## Scope and evidence-driven execution

- The newest explicit owner request defines scope, priorities and release
  authority. An audit, explanation or plan is read-only unless implementation
  is explicitly requested. Do not revive historical tasks merely because
  they remain in a file. State limitations honestly; never claim an agent,
  test, commit or device check ran when it did not.
- Before a multi-step assignment, read the full applicable specification.
  Verify Git root, branch, HEAD, fetched base, divergence, local changes
  and concurrent worktrees. Maintain one durable checklist of unique IDs:
  dependencies, expected user-visible result, status, file/SHA, actual
  checks and remaining evidence. A placeholder, isolated component or test
  file is not a completed user path. Do not count partial items as accepted.
- Before interruption, handoff or context compression, save the current
  base, open IDs, exact checks and blockers; after resuming, reread the
  checklist and new owner decisions. Do not redo completed work absent new
  evidence. Keep historical and current policy distinct.
- Work on the highest-priority unblocked requirements. Avoid polishing one
  area while equally important chapters stand idle; redistribute independent
  work during build queues. After two failed attempts, preserve reproduction
  and a distinct next hypothesis, then continue independent work. Repeat
  unchanged tests only for a stated reason, such as integration, dependency
  changes or an intermittent failure.
- Before pushing, inspect the diff and automatic build/publication effects.
  Use targeted checks while developing, followed by full relevant checks on
  integrated code. Keep unapproved experiments isolated; never disable CI.
  Documentation-only [skip ci] is permitted only under the journal agreement.
  Verify exact source SHA and artifact provenance before an owner-approved
  release. Record code, synthetic checks, exact CI, native/device acceptance
  and actual availability separately.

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


## Visual parity and native evidence

- Use the pinned MawGram reference, approved captures and existing Oblique
  components, not a reconstruction from memory. Before a substantial redesign,
  compare current and proposed native screens at matched size, scale, theme
  and state; preserve recognizable geometry, hierarchy, product icons and
  keyboard actions. Reuse shared components/tokens. Keep settings independent,
  do not silently remove or relocate actions, and do not add redundant controls
  with only one available choice.
- Verify affected scenarios on Windows x64 and macOS arm64, including normal
  and compact windows, scale, long translations, dark/light and the available
  reference styles, empty/loading/error states, keyboard focus, non-hover
  access, dismissal and reduced motion. Log intentional platform differences
  and missing native evidence; do not claim parity from common Rust source.
  Use synthetic profiles and redact private information from captures.
- For motion changes, write expected direction, duration, synchronized
  elements and settling before testing. Record the full real-speed gesture
  with rest before and after; inspect timestamped frames and relevant regions.
  Use actual timestamps rather than frame indices or resampled frame rates.
  Compare repeated captures before attributing stalls to the application, and
  cite frame/time ranges and revision in findings. Passing model tests and a
  static screenshot do not establish native animation or physical frame pacing.
- Keep changing text readable in motion: lay out its new size at its anchor,
  animate position or crossfade rather than stretching glyphs. Inspect
  intermediate frames for clipping, layout jumps, flashes, focus loss,
  doubled rendering or rewrapping. If recording or physical measurement is
  unavailable, keep the affected visual acceptance open.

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
