# Безопасность Oblique

[English](#english) · [Известные риски](SECURITY_REGISTER.md) · [Проверка пакета](docs/PACKAGING.md#check-a-download-before-opening-it)

## Статус сборок

Версия 0.1.0-alpha.1 предназначена для изолированных испытаний. Поддерживаемого
стабильного выпуска нет. В разных сборках одной альфа-версии могут отличаться
данные и поведение. Сверьте ревизию `source_commit` в `BUILD.json` и SHA-256 архива с данными
доверенного запуска GitHub Actions.

* Для проверки используйте отдельную временную учётную запись ОС и
  [тестовый пресет](qa/first-run.mawpreset). Не открывайте личный профиль.
* Старый клиент и его данные оставьте на месте. Oblique не умеет продолжать
  авторизации MawGram. Вход по QR-коду или телефону создаёт отдельный сеанс.
  Локальная фраза Oblique защищает собственное хранилище.
* В Windows MSI с тем же номером версии может заменить установленную сборку,
  даже если выбранный пакет старше. Сравнивайте такие версии в разных
  тестовых учётных записях ОС. Старый клиент Oblique может не прочитать
  данные нового.
* Экспорт оформления `.obliquepreset` не зашифрован. Проверьте состав до
  сохранения. Храните файл локально.
* Установщики для разработки не подписаны издателем. Локальная подпись
  macOS ad hoc не подтверждает разработчика. Если ОС блокирует запуск,
  остановите проверку. Сохраните защиту системы включённой.

## Как сообщить о проблеме

Для воспроизводимого сбоя на синтетических данных укажите тип пакета,
полную ревизию, ОС и архитектуру, последовательность действий,
ожидаемое и фактическое поведение. Пример безопасного описания приведён ниже.

> В тестовом профиле выбраны семь пустых мест. После отмены импорта и
> повторного запуска появился отчёт, хотя записей быть не должно.

Если проблема затрагивает данные, аутентификацию, права доступа, отправку
сообщений или обновления, остановите тест. У проекта пока нет объявленного
закрытого канала для таких сообщений. Попросите
[сопровождающих](AUTHORS.md) указать приватный способ связи. В публичной
задаче допустима нейтральная просьба о таком канале без технических
подробностей. До его подтверждения оставьте сведения у себя.

Не прикладывайте профили, архивы `tdata`, содержимое переписки, файлы
авторизации, снимки QR-кодов, ключи, пароли, коды входа, токены,
сетевые дампы, полные журналы и пути с именами пользователей.
Не воспроизводите проблему на личном аккаунте или данных другого человека.

## English

The current development line is 0.1.0-alpha.1. There is no supported
stable release. Use a disposable OS user with synthetic fixtures.
Use `source_commit` in `BUILD.json` to identify the source revision.
Check the archive digest against a trusted Actions run. Keep the old
installation and its profile intact. [Session continuity](docs/reviews/session-compatibility.md)
is unavailable. QR or phone login creates a new session. Settings exports
are unencrypted. The development packages lack publisher signatures and
Apple notarization. Leave platform security checks enabled.

Windows MSI packages with the same version number can replace each
other in either direction. Compare builds in separate test OS accounts.
An older Oblique build may reject data written by a newer one.

For a non-sensitive defect, give the revision, package type, OS, CPU,
synthetic steps and expected and observed outcomes. For a security issue,
stop testing and request a private channel from the [maintainers](AUTHORS.md).
No private reporting channel is currently advertised. Keep a public
request for contact generic. Retain the technical details locally until
a channel is confirmed.

Exclude personal profiles, messages, session files, QR images, credentials,
tokens, network captures, raw logs and identifying paths from reports.
Use only synthetic inputs. See the [risk register](SECURITY_REGISTER.md)
and [first-run checks](docs/FIRST_RUN.md#english).
