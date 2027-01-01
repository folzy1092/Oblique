# Локальный плеер Oblique

Нажмите «Добавить файлы» и выберите WAV, MP3 или FLAC. Чтобы начать
воспроизведение, нажмите кнопку пуска или выберите запись в очереди.
Стрелки меняют порядок, крестик убирает запись только из очереди. В
свёрнутом плеере нажмите название записи для возврата к полному виду.
Под кнопками свёрнутого плеера видны текущая позиция и длительность:
щелчок или перетаскивание полосы перематывает эту запись при отпускании.
Клавиши стрелок работают при фокусе именно на полосе. Если запись,
длительность, окно или допуск жеста изменились, незавершённый выбор
отменяется. Воспроизведение на паузе не начинается само.

В полном режиме пробел переключает паузу. L запускает или продолжает
воспроизведение, K ставит его на паузу. Кнопка «Остановить» и клавиша X
возвращают позицию к началу записи, сохраняя очередь и выбранный трек.
P и N переходят по очереди, Home и End выбирают начало и конец записи.
Стрелки влево и вправо перематывают на 5 секунд, с Shift на 15, с Ctrl
на 30. Эти клавиши действуют, когда фокус не занят другим элементом.
В режиме «Вразброс»
кнопка «Назад» возвращается к ранее выбранной записи. Клавиша S
переключает случайный порядок, а R меняет режим повтора.

Ctrl+F (⌘F на Mac) переводит курсор в поиск по имени файла. Поиск
фильтрует список и не меняет порядок воспроизведения. Кнопка
«Поставить следующей» доступна и в результатах поиска, и в режиме
«Вразброс». Цветной значок отмечает запись, к которой перейдёт N.
При повторе одной записи автоматический переход остаётся отключённым.
Стрелки и сочетания Alt+↑ и Alt+↓ при фокусе на имени файла меняют
местами соседние результаты. Скрытые записи остаются на своих местах.
Чтобы очистить всю очередь, сначала сбросьте поиск.

Изображение и строки с метками времени берутся только из поддерживаемых
встроенных тегов. Никто не получает запросов по названию записи. Очередь
не записывается на диск. Блокировка и смена аккаунта очищают плеер.
Если устройство недоступно, выберите рабочий системный выход и нажмите
кнопку воспроизведения снова.

## Integration and trust boundary

Own one `oblique_media::Player::default()` per unlocked session. Call
`Player::ui` in the full view and `Player::compact_ui` in the conversation
header. The latter returns true when the title is pressed. Replace the
player on lock, switch or sign-out. Dropping it invalidates the current
request and joins its worker. Worker-controlled autoplay also advances
when the player is hidden. There is no global player, initial device scan,
history file, backend credential or network client.

The native picker opens only after an explicit click. Adding files does
not start playback. Opening is read-only and handle-relative. Components
are checked for symlinks, Windows reparse points, traversal and device
names. Reject tdata paths, UNC paths, alternate streams, special files
and hard links. Before opening a Windows drive root, the playback worker
rejects mapped shares and unknown drive types. The operating system can
still mount a remote filesystem under a local path. The picker and system
audio configuration are trusted OS facilities. Do not use this boundary
for unattended remote attachments.

| Resource | Bound |
| --- | --- |
| Queue and history | 128 entries each |
| Encoded input | 512 MiB per file |
| Duration | 12 hours per file |
| Format | One or two channels, 8 to 192 kHz |
| Header reads | 2 MiB reader budget plus a separately bounded ID3 prefix |
| Codec packets | At most 65,536 decoded frames per packet |
| Device ring | Up to 16,384 stereo float frames, 128 KiB |
| Artwork | First embedded JPEG or PNG, at most 1 MiB and 1,536 pixels per side, thumbnail up to 128 pixels |
| Timed text | Up to 64 KiB of embedded LRC text and 1,000 lines, 160 display characters each |

The worker owns the decoder, resampler, native stream and file. Rendering
only touches atomics and the SPSC ring. A new seek, pause or selection
supersedes the previous generation. The audio callback emits silence on
underflow or cancellation. Seeking reopens the selected file and uses
accurate packet seeking plus frame trimming. Native sample rates pass
through. Increasing the rate uses linear interpolation. Decreasing it
uses a Hann-windowed sinc filter with fractional delays, up to 198 KiB
of coefficients and 384 frames of lookahead. End padding compensates
for this delay even on short tracks. Timing is estimated from consumed
frames and available device latency.

The worker fails playback if the stream reports a different rate or
channel count, the consumer disconnects, or queued frames stop draining
for two seconds. Retry opens the current system output again. This does
not detect a default-device change while the old stream keeps playing.
An OS read or driver call can still block startup or shutdown. No audio
permissions are requested for recording.

## Source and dependencies

The behavior was checked against MawGram commit
`005e8da85278b1840fb67e38e31a21a6d253cd76`, principally
`Telegram/SourceFiles/extera/maw_music_island.cpp`,
`extera_full_player.cpp` and `media/player/media_player_instance.cpp`.
The implementation is Rust. No original media, graphics, remote lyrics
providers or source client binaries are bundled.

Symphonia 0.6.1 (MPL-2.0) decodes local audio. Flat ID3v2.3 and 2.4 tags
in Latin-1 or UTF-8 and selected FLAC metadata provide title, artist,
artwork and timed text when supported. Unsupported metadata may be
skipped. The native audio boundary is oxideav-sysaudio 0.2.1 (MIT).
Its runtime loader and backend FFI remain inside the dependency. Oblique
forbids unsafe code in this crate. No audio development headers are needed.

| Platform | Native output | Runtime |
| --- | --- | --- |
| Windows | WASAPI shared mode | System ole32.dll and kernel32.dll |
| macOS | CoreAudio AudioQueue | System AudioToolbox framework |
| Linux | ALSA default playback PCM | System libasound.so.2 and a configured default output |

## Verification scope

```sh
cargo test -p oblique-media --locked
cargo clippy -p oblique-media --all-targets --locked -- -D warnings
cargo test -p oblique-media --release --locked
cargo test -p oblique-media --locked linux_alsa_null_native_stream -- --ignored
cargo test -p oblique-media --locked transcodes_of_generated_pcm_are_decoded_and_seekable -- --ignored
```

The last two tests are opt-in. One opens ALSA's null PCM on Linux. The
other uses a local ffmpeg with libmp3lame and FLAC to transcode generated
non-musical PCM, then checks decoding and seeking in both formats. The
application itself does not require ffmpeg. Other tests use temporary
files, inspect captured samples, test queue behavior and exercise keyboard
and pointer input in egui. The
capture device is test-only and can never substitute for the requested
system output. No captured samples are stored as project assets.

UI-12, NET-07, F-04, F-06, SEC-03 and PERF-06 remain partial. Playback
of Telegram files, protected-content policy, voice/Opus, video, calls,
remote metadata and the legacy lyrics wallpaper are outside this local
component. Additional independent codec fixtures are still desirable.
Native acceptance still requires an actual file picker, speakers or a
loopback device, seek and pause tests, output removal, sleep/resume,
closing during playback, and A/B measurements on each target OS.
