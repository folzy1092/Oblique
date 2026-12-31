# Решение проблем в Oblique

[English](#english) · [Первый запуск](FIRST_RUN.md) · [Безопасность](../SECURITY.md)

Для каждой сборки используйте отдельную временную учётную запись ОС и
вымышленные данные. Оставьте MawGram и его профиль без изменений.

## Окно не открывается

[Проверьте архив](PACKAGING.md#check-a-download-before-opening-it).
Запускайте приложение из пакета без аргументов. Если SmartScreen, антивирус
или Gatekeeper блокирует запуск, остановите тест и оставьте защиту включённой.

* **Windows x64.** У тестовой сборки нет подписи Authenticode.
  Если отсутствует `VCRUNTIME140.dll`, установите
  [Microsoft Visual C++ v14 Redistributable x64](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist).
  При ошибке OpenGL проверьте драйвер видеокарты и поддержку OpenGL в текущем
  сеансе. Драйвер в пакет не входит. MSI и ZIP одного пользователя открывают
  один профиль.
* **macOS на Apple Silicon.** Скопируйте `Oblique.app` из проверенного DMG
  или распакованного ZIP в папку приложений тестового пользователя.
  У сборки локальная подпись ad hoc, без Developer ID и нотариального заверения.
* **Профиль недоступен.** Проверьте свободное место и права на локальную
  папку без ссылок. При ошибке записи нажмите «Повторить запись» вверху окна.
  На экране «Данные скрыты» выберите «Повторить сохранение». Выход без
  сохранения грозит потерей черновиков. Не удаляйте профиль.

## Нет чатов или не удаётся войти

**Без сети.** Выберите «Начать с нуля», дважды введите новую фразу от 12
символов и нажмите «Создать локальный профиль». Доступны «Настройки»,
«Аккаунты» и «Локальный плеер». Для доступа к чатам нужен отдельный вход.
Для вымышленных диалогов есть [стенд без сети](../CONTRIBUTING.md).

**Сеансы.** Мастер переносит совместимые настройки. Сеансы MawGram остаются
в прежнем клиенте. Вход по телефону или QR-коду создаёт новый сеанс.
Локальная фраза открывает только профиль Oblique.

## Сеть и вход только на согласованном стенде

* При ошибке параметров API владелец проверяет [регистрацию Oblique](FIRST_RUN.md#project-identity-for-separately-approved-network-tests)
  в системном хранилище. При запросе регистрации, оплаты или неподдерживаемого
  способа получения кода остановите попытку. Если результат входа неизвестен,
  проверьте «Устройства» в тестовом аккаунте Telegram до повтора.
* **Параметры сети недоступны.** Нажмите «Настройки» → «Отключиться от сети»
  или остановите подключение. Затем в разделе «Сеть» нажмите «Закрыть
  подключение и изменить». Флажок IPv6 действует для нового подключения.
* **Не работает SOCKS5.** Нужны числовой адрес и порт 1–65535 в формате
  `IPv4:порт` или `[IPv6]:порт`, без URL, имени и пароля. Несохранённая
  правка скрывает кнопку подключения. Нажмите «Сохранить» или «Отменить правку».
  Сохранение пустого поля отключает прокси. При сбое прокси Oblique
  не переходит на прямое соединение.
* **Перед подключением** проверьте надпись «Через SOCKS5» или «Напрямую».
  Блокировка сбрасывает несохранённую правку прокси. «Повторить подключение»
  использует прежние параметры.
* Если Telegram просит подождать, выдержите указанный интервал. При тайм-ауте
  отправки проверьте результат в нужном чате до повторной отправки.

## Не удаётся отменить перенос

Откройте «Настройки» → «Перенос настроек» → «Откатить перенос». Если Oblique
подключён, вместо «Перенос настроек» нажмите «Закрыть подключение и открыть
перенос». Проверьте последствия до нажатия «Подтвердить откат».
Откат может затронуть ручные изменения. После сбоя нажмите «Проверить перенос»,
если эта кнопка видна. Сверьте изменения перед выбором
«Завершить прерванный откат». Не удаляйте журнал. Закройте Oblique перед
возвратом к MawGram.

## Нет звука

Выберите «Локальный плеер» → «Добавить файлы». Откройте небольшой тестовый
WAV и запустите воспроизведение. При ошибке декодирования проверьте
[формат и ограничения](../crates/media/README.md). Поддерживаются локальные
WAV, MP3 и FLAC с одним или двумя каналами, до 512 МиБ и 12 часов на файл.
При ошибке вывода проверьте «Громкость» и системное устройство воспроизведения.
Нажмите кнопку пуска ещё раз. Блокировка и смена аккаунта очищают очередь.

## English

Use a disposable OS user per build and synthetic data only. Keep MawGram
and its profile intact. Button names below match the Russian interface.

### The window does not open

[Verify the archive](PACKAGING.md#check-a-download-before-opening-it) and
launch the packaged app without arguments. If SmartScreen, antivirus or
Gatekeeper blocks launch, stop the test and keep protection enabled.

* **Windows x64.** The test build lacks an Authenticode signature.
  For a missing `VCRUNTIME140.dll`, install the
  [Microsoft Visual C++ v14 x64 Redistributable](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist).
  For OpenGL errors, check the graphics driver and OpenGL support in the
  current session. The package includes no driver. The MSI and ZIP share
  the same profile for each OS user.
* **Apple Silicon macOS.** Copy `Oblique.app` from the verified DMG or
  extracted ZIP to the test user's Applications folder. The app has an
  ad hoc seal without Developer ID signing or Apple notarization.
* **Profile unavailable.** Check free space and access to a private local
  folder without links. For write errors, choose **Повторить запись** at the
  top of the window. On **Данные скрыты**, choose **Повторить сохранение**.
  Exiting without saving can lose drafts. Keep the profile intact.

### No chats or sign-in fails

**Offline.** Choose **Начать с нуля**, enter a new passphrase of at least
12 characters twice and select **Создать локальный профиль**. Try **Настройки**,
**Аккаунты** or **Локальный плеер**. Empty slots have no chats. Use the
[offline lab](../CONTRIBUTING.md) for fictional conversations.

**Sessions.** The wizard imports compatible settings. Existing MawGram
sessions stay in the original client. A phone or QR sign-in creates a new
session. Your local passphrase unlocks only the Oblique profile.

### Network and sign-in for separately authorized tests

* For an API configuration error, the owner checks the [Oblique app identity](FIRST_RUN.md#project-identity-for-separately-approved-network-tests)
  in the OS credential store. Stop if Telegram requests registration,
  payment or an unsupported code delivery method. If sign-in is uncertain,
  check **Devices** in the test Telegram account before retrying.
* **Network settings unavailable.** Select **Настройки** → **Отключиться от
  сети** or stop the attempt. Then select **Закрыть подключение и изменить**
  under **Сеть**. The IPv6 setting applies to the new connection.
* **SOCKS5 failure.** Enter a numeric `IPv4:port` or `[IPv6]:port` with port
  1–65535. Omit URLs, usernames and passwords. Unsaved edits hide the connect
  button. Save with **Сохранить** or discard with **Отменить правку**. Saving
  an empty field disables the proxy. Oblique does not switch to a direct
  connection if the proxy fails.
* **Before connecting**, check for **Через SOCKS5** (proxy) or **Напрямую**
  (direct). Locking discards unsaved proxy edits. **Повторить подключение**
  reuses the previous network settings.
* Respect the wait time shown by Telegram. If sending times out, check the
  destination chat before trying again.

### Undoing an import

Choose **Настройки** → **Перенос настроек** → **Откатить перенос**. While
Oblique is connected, press **Закрыть подключение и открыть перенос** instead
of **Перенос настроек**. Review the effects before **Подтвердить откат**.
Undo may also revert manual edits. After a write failure, check the result
first. If **Проверить перенос** appears, review the changes before selecting
**Завершить прерванный откат**. Keep the journal. Close Oblique before
returning to MawGram. See the [offline walkthrough](FIRST_RUN.md#english).

### No sound

Open **Локальный плеер** → **Добавить файлы**, select a small test WAV and
press play. For decoding errors, check the [format limits](../crates/media/README.md).
Use a local mono or stereo WAV, MP3 or FLAC up to 512 MiB and 12 hours per file.
For output errors, check **Громкость** and the system playback device,
then press play again. Locking or switching accounts clears the queue.

[Reporting a problem safely](../SECURITY.md#english)
