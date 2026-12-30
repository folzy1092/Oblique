# Oblique

Независимый неофициальный клиент Telegram на Rust. Авторы порта и
сопровождающие — **@matveykurtov и @cocainemodel**. Лицензия GPL-3.0-or-later.
[English](#english) · [План](PLAN.md) · [Объём и проверки](SCOPE.tsv)
· [Сборка](docs/PACKAGING.md) · [Защита данных](SECURITY_REGISTER.md)

**Альфа-версия для изолированного тестирования.** Сохраните MawGram и его
профиль. Подключение семи действующих сеансов без повторного входа
заблокировано. Не используйте личные данные, не копируйте файлы авторизации
и не запускайте оба приложения с одним профилем.

[Какие сеансы сохраняются и как это проверено](docs/reviews/session-compatibility.md).
В разделе «Аккаунты» видны только локальные записи Oblique. Список можно
переупорядочить без смены активного аккаунта. Для новых подключений нужен
отдельный вход в Telegram.

## Проверка установщика без входа

После [проверки архива](docs/PACKAGING.md#check-a-download-before-opening-it)
выберите один из двух сценариев. Для каждого используйте новую тестовую
учётную запись ОС. Если профиль уже создан, Oblique откроет экран разблокировки.

* **Новый профиль.** Выберите «Начать с нуля», дважды введите локальную фразу
  длиной от 12 символов и нажмите «Создать локальный профиль». Без подключения
  доступны «Настройки», «Аккаунты», «Локальный плеер» и «Заблокировать».
  Для доступа к чатам нужна авторизация.
* **Перенос и откат.** Начните с «Перенести из MawGram» по
  [инструкции с тестовым пресетом](docs/FIRST_RUN.md). Для проверки семи
  пустых мест не нужны MawGram, данные Telegram или ключи API.

## Стенд из исходного кода

На Apple Silicon, включая M5, собирайте нативный arm64. На Windows используйте
x64 и инструменты MSVC. Установите Git, rustup и средства разработки своей ОС
из [инструкции по сборке](docs/PACKAGING.md). Версия Rust закреплена в
`rust-toolchain.toml`. Из корня свежей рабочей копии выполните

```sh
cargo run --locked -p oblique --features lab -- --lab-wizard
```

1. Нажмите «Перенести из MawGram» и выберите «Тестовый профиль • 7 аккаунтов».
   Изучите список перед записью. Для проверки отмены нажмите «Отменить» и
   снова выберите тестовый профиль.
2. Нажмите «Перенести настройки», затем «Продолжить». В стенде активен
   седьмой слот с диалогом 601. Убедитесь, что черновики разделены между
   аккаунтами. Можно изменить стиль в настройках или клавишами F1–F4.
3. Для повторяемой проверки отката и восстановления используйте
   [сценарий с окнами](docs/NATIVE_CAPTURES.md) и
   [тесты с перезапуском процесса](crates/migration/README.md).
   Стенд хранит данные во временной папке и отключает сеть. Закрытие окна
   завершает временный сеанс.

Для просмотра чатов без мастера используйте `--lab` вместо `--lab-wizard`.
Обычная сборка запускается командой `cargo run --locked -p oblique`.
В установщиках все режимы стенда отключены. Рабочий язык интерфейса — русский.

## Что переносится

| Вход | Текущее поведение |
|---|---|
| Выбранная тестовая папка `tdata` MawGram 0.7.0 | Чтение только `extera.json` и необязательного `exd_presets.json` после подтверждения закрытия MawGram |
| Файл `.mawpreset` или `.obliquepreset` | Проверка формата, предварительный отчёт, сохранение совместимых параметров, возможность отката |
| Активные сеансы, ключи, аккаунты и личные чаты | Доступ к этим данным старого клиента отсутствует. Синтетический сценарий работает отдельно |
| Плагины | Можно выбрать один файл для проверки описания. Сохранение отключённой копии в зашифрованном карантине требует отдельного согласия |

В [таблице совместимости](MIGRATION_MATRIX.tsv) собраны ключи и форматы.
При экспорте основного набора в `.obliquepreset` Oblique сохраняет, какие
стандартные значения использовать для пропущенных полей. Файлы v1 используют
стандартные настройки MawGram, v2 — Oblique. В старых файлах v1 исходный
выбор мог быть утрачен. Сверьте оформление в предпросмотре. Если перенесены
только сохранённые наборы, для экспорта сначала примените нужный набор.

Определены правила для 222 настроек. Интерфейс применяет часть из них, включая
режим, цвет, некоторые размеры и прозрачность, форму аватара и параметры
анимированных обоев. У входящих и исходящих сообщений есть отдельные действия
по двойному щелчку. На обычном тексте в доступном чате можно открыть ответ,
скопировать текст или начать правку своего сообщения. Для отправки нужна
отдельная команда. Реакции, пересылка и правка входящих сообщений при таком
выборе остаются отключёнными. Число сохранённых параметров в мастере может превышать
число видимых изменений. Откат восстанавливает предыдущую версию локального
импорта. Для возвращения к прежнему клиенту закройте Oblique и откройте
сохранённый MawGram. Не удаляйте профили, если мастер просит проверить
состояние после сбоя.

## Проверка сообщений

По умолчанию Oblique локально проверяет ввод и вставку текста. Если сообщение
похоже на пароль, ключ или токен, перед отправкой нужно подтвердить чат.
«Вернуть черновик» восстанавливает текст до предупреждения. Изменения, которые
вызвали предупреждение, остаются только в памяти до отправки и теряются при
блокировке, смене аккаунта или отключении. В настройках можно отключить запрос
подтверждения. Тогда такие изменения по-прежнему не попадут в локальные
черновики. Проверка может ошибаться. Всегда проверяйте текст и адресата.

## Подключение и ограничения

* Для сетевой проверки нужна самостоятельная регистрация Oblique через
  [Telegram API](https://core.telegram.org/api/obtaining_api_id) и согласованный
  отдельный тестовый аккаунт. Клиент читает `api_id` и `api_hash` службы
  `io.github.folzy1092.Oblique` через системное хранилище учётных данных.
  Этих значений нет в пакете. Не отправляйте их в отчётах, чатах или CI.
* Локальная фраза разблокирует хранилище Oblique. Код входа, QR и пароль
  двухэтапной проверки относятся к Telegram. У движка нет поддерживаемого
  способа открыть авторизацию Qt из MawGram. Вход через QR или телефон
  создаёт новый сеанс. Проверки транспорта здесь используют локальные ответы.
* При ошибках сети проверьте доступность соединения, IPv6 и адрес SOCKS5 в
  настройках. Изменения сети применяются при следующем подключении.
  После тайм-аута проверьте результат операции до повтора. При ошибке прав
  используйте отдельную личную папку на локальном диске.
* Локальный проигрыватель поддерживает WAV, MP3 и FLAC в пределах
  [поддерживаемых форматов](crates/media/README.md). Проверяйте тип файла и
  доступность аудиоустройства. Передача медиа, звонки, Mini Apps,
  расширенное администрирование и выполнение старых плагинов остаются
  незавершёнными. [Каталог функций](PARITY_MATRIX.tsv) и
  [методика замеров](BENCHMARKS.md) описывают объём предстоящих проверок.
* Сборки для разработки не подписаны владельцем. На Mac используется
  локальная подпись ad hoc без нотариального заверения. Сохраняйте проверки
  Gatekeeper, SmartScreen и антивируса включёнными. Публичного выпуска нет.

## English

Oblique is an independent, unofficial Telegram client in development for
Apple Silicon macOS (arm64, including M5) and Windows x64. Rust port authors
and maintainers are **@matveykurtov and @cocainemodel**. The UI currently uses
Russian. Use only synthetic profiles in an isolated OS account.

For a [verified development package](docs/PACKAGING.md#check-a-download-before-opening-it),
open Oblique without arguments. Use a new disposable OS account for each
of the following tests. An existing profile opens the unlock screen.

* **New profile.** Choose **Начать с нуля**, enter a new local passphrase of
  at least 12 characters twice and select **Создать локальный профиль**.
  Settings, empty account slots, the local player and locking work offline.
  Chat access requires authorization.
* **Import and rollback.** Start with **Перенести из MawGram** and follow
  the [installer checklist](docs/FIRST_RUN.md#english) to check seven empty
  slots without a Telegram account, project credentials or MawGram.

For the separate lab, install Git, rustup and the [native build tools](docs/PACKAGING.md). Run
`cargo run --locked -p oblique --features lab -- --lab-wizard` from a clean
checkout. Select the first-run import button, the seven-account test profile
and the transfer button. Continuing opens slot seven and dialog 601.
The lab disables networking and uses a disposable directory. Use
[the capture harness](docs/NATIVE_CAPTURES.md) to repeat cancel, reopen
and rollback. Use `--lab` for the chat fixture and F1–F4 to change styles.
Distribution builds reject lab flags. Standard builds run with
`cargo run --locked -p oblique`.

Keep your existing installation and data intact. The [importer](crates/migration/README.md)
accepts a selected MawGram 0.7.0 test folder containing `extera.json` and
optional `exd_presets.json`, a `.mawpreset` or an `.obliquepreset`.
Check the preview before committing. Undo restores the preceding Oblique
import. **Live authorization transfer is blocked.** The backend has no safe
supported reader for existing Qt sessions. Account rosters, messages, media
and drafts in migration tests are generated. Never place Oblique in a real
profile or copy authorization files. To return to MawGram, close Oblique and
use the unchanged original installation.

The [transport](crates/telegram/ADR.md) needs the project's own API identity
in the OS credential store under the service and entry names above. Owner
provisioning and an approved test account are required for live verification.
QR or phone login creates a new session. The local vault passphrase is
separate from Telegram two-step verification. If offline, check the network,
IPv6 and the SOCKS5 endpoint, then reconnect. Check the outcome before
retrying an uncertain operation. If local playback fails, check the output
device and WAV, FLAC or MP3 type. Media transfer, calls, Mini Apps, group
administration, plugin execution and device parity remain open. See
[security](SECURITY_REGISTER.md), [the feature inventory](PARITY_MATRIX.tsv)
and [benchmarks](BENCHMARKS.md). Keep OS security checks enabled.
There is no owner signature, Apple notarization or public release.

## License and attribution

[GPL-3.0-or-later](LICENSE) · [Authors](AUTHORS.md) · [LEGAL](LEGAL)
· [Third-party notices](THIRD_PARTY_NOTICES.md) · [Original notices](docs/LICENSE.MawGram)
· [Reference revision](docs/BASELINE.md) · [Design decisions](DECISIONS.md)
