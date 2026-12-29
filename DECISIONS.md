# Engineering decisions

1. Independent Git history, executable `oblique`, app ID
   `io.github.folzy1092.Oblique`, per-user ProjectDirs local data folder, no
   default URI registration, no inherited update feed. The owner's existing
   Oblique repository was empty and reported fork=false. Version 0.1.0-alpha.1.
2. Rust 2024. The native UI uses eframe 0.38.1, winit, AccessKit and OpenGL
   (glow). The Linux stand has Mesa GL and no Vulkan ICD. This stack provides
   X11 and Wayland paths and avoids a mandatory C++ rasterizer. The retained
   Slint path, GPU-first GPUI and iced/wgpu remain comparison candidates until
   Windows high-DPI, IME, accessibility, effects and frame traces are available.
   This is a provisional decision. No embedded HTML or Qt launcher.
3. Oblique owns opaque records encrypted with XChaCha20-Poly1305 and random
   192-bit nonces via RustCrypto. The domain tag and local slot are authenticated.
   Each profile uses a random 128-bit salt for Argon2id v19 with 64 MiB, 3 passes
   and one lane. The local passphrase is independent of Telegram 2FA. The redb
   file uses a 4 MiB cache, single writer, immediate durable transactions and
   an 8 MiB per-record limit. File lengths, local slot numbers and modification
   times are observable. Copying an older entire profile is outside its replay
   guarantees. API credentials are read through native OS credential services.
   The database key is passphrase-derived, without an OS-bound second factor.
4. No supported contract maps an encrypted Qt account or local wallet to the
   selected Rust engine. No code for opening authorization files belongs in
   the preferences importer. Portable presets and a strict allowlist are the
   input boundary. Synthetic slots are never authorization evidence.
5. Do not load Python, native plugin libraries, HTML, installation commands,
   bot sync or media helpers from legacy profiles. Calls, codecs, Mini Apps
   and automatic updates need separate reviewed boundaries. A future updater
   must authenticate typed metadata with an owner-controlled signing key.
6. [API terms](https://core.telegram.org/api/terms),
   [content terms](https://telegram.org/tos/content-licensing) and
   [MTProto guidance](https://core.telegram.org/mtproto/security_guidelines)
   were consulted at baseline. Use a distinct app ID, retain genuine receipts,
   sponsored content and TTL semantics. Disable prohibited legacy behaviour.
   Deny unreviewed account and third-party actions. No protocol cryptography
   implemented by Oblique. A high-level SDK does not substitute for audit.
