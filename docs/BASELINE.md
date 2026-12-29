# MawGram reference

GitHub was checked via the provider and a full HTTPS clone followed by
`git fetch origin --tags`. On 2026-12-29 UTC the default branch of
[folzy1092/MawGram](https://github.com/folzy1092/MawGram) resolved to
[005e8da85278b1840fb67e38e31a21a6d253cd76](https://github.com/folzy1092/MawGram/commit/005e8da85278b1840fb67e38e31a21a6d253cd76).
The tree is `a97514b84868d65e9e6fbe043add1019c16e9ae3` with 9,875 index entries.
The subject identifies MawGram 0.7.0. Telegram/build/version identifies Telegram
Desktop 7.4.4 (7004004). The repository returned no tags, releases, workflow
runs or artifacts, forks or pull requests on this check. This does not cover
any other owner's distribution, local modifications or private branches.

The only other remote branch was
[feature/ayu-extera-supporter-arrows](https://github.com/folzy1092/MawGram/compare/005e8da85278b1840fb67e38e31a21a6d253cd76...266d21cb19a2b61c7c6d47a53562ecb2e5007723).
It is one commit ahead and zero behind. Fourteen files differ, with 607 added
and 13 removed lines. The change adds an optional disabled-by-default setting,
localized rows, user/channel ID matching, a vector arrow and parser tests.
Original network requests are outside the approved integration. No entitlement
or Telegram verification may be inferred. The separate F-10 row remains open.

[mawgram.gitlinks](mawgram.gitlinks) lists all 38 top-level submodule pins.
An independent temporary build clone initialized all 38 and five nested modules.
The QuickJS test262 corpus is skipped by upstream configuration.
[The UI submodule](https://github.com/mawwki/lib_ui/tree/71a6895cd9a525109865867744d6479470082fab)
was also checked out independently for style comparison. No source refs, releases,
workflows or product data were modified on MawGram.

The reference Windows path builds the C++20 / Qt 6 Telegram target in Release
and emits out/Release/MawGram.exe. The two GitHub workflows are manually
dispatched Linux build and smoke jobs, using a centos_env image, tg_owt compat
and Xvfb. They do not establish macOS, Windows, or hardware performance.
