# Notices

Oblique is an independent unofficial Telegram client, licensed GPL-3.0-or-later.
The Telegram Desktop Authors (2014–2026), MawGram, exDesktop, exteraGram and
AyuGram contributors retain the rights to their respective work. We use
[MawGram 0.7.0](https://github.com/folzy1092/MawGram/tree/005e8da85278b1840fb67e38e31a21a6d253cd76)
as a behavioural and settings compatibility reference. LEGAL and
docs/LICENSE.MawGram preserve its upstream notices verbatim. The upstream
OpenSSL exception concerns the covered upstream code only. No Telegram
logo, upstream application credentials, Python SDK or compiled MawGram
client is included. See docs/mawgram.gitlinks for the reference tree's
submodules. Those gitlinks are inventory data, not linked libraries.

The HSL palette in crates/desktop/src/theme.rs adapts the tonal roles from
[mawwki/lib_ui, style_core.cpp](https://github.com/mawwki/lib_ui/blob/71a6895cd9a525109865867744d6479470082fab/ui/style/style_core.cpp)
at 71a6895cd9a525109865867744d6479470082fab to Rust and egui colors.
Copyright (c) 2014–2026 The Telegram Desktop Authors. GPL-3.0-or-later.
The user interface and settings rules were written for Oblique. Their
reference is the MawGram snapshot above, including extera_config.cpp and
maw_presets_store.cpp. They do not include the original executable.

The radial meshes in `crates/desktop/src/avatar.rs` adapt the nine shapes
and eight-second rotation of MawGram contributors'
[AvatarShapePath](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_glass.cpp#L725).
GPL-3.0-or-later. The Rust implementation caches unit paths, samples arcs
and Bézier curves, draws a coverage fringe, and pauses on focus loss.
