# Первый запуск без Telegram

[English](#english) · [Проверка архива](PACKAGING.md#check-a-download-before-opening-it)

Проверяйте каждую сборку в новой локальной тестовой учётной записи ОС.
Не открывайте личный профиль или папку `tdata`. В этом сценарии не нажимайте
«Подключиться к Telegram». Защиту ОС оставьте включённой. Если запуск
заблокирован, зафиксируйте этот результат и остановите проверку пакета.

* **Windows x64.** Нужны совместимый драйвер OpenGL и
  [Microsoft Visual C++ v14 Redistributable x64](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist).
  Для проверки на чистой системе установите недостающие компоненты только
  из официальных источников. Запустите проверенный MSI и откройте Oblique из меню
  «Пуск». Для отдельной проверки ZIP распакуйте всю папку и откройте
  `Oblique\oblique.exe`. Оба варианта используют один профиль в
  `%LOCALAPPDATA%\folzy1092\Oblique\data`.
* **Apple Silicon, включая M5.** Откройте проверенный DMG или распакуйте
  ZIP. Скопируйте `Oblique.app` в папку приложений тестового пользователя
  и откройте в Finder. Профиль расположен в
  `~/Library/Application Support/io.github.folzy1092.Oblique`. У сборки
  нет нотариального заверения Apple, поэтому Gatekeeper может её отклонить.

В Windows закрытое окно разблокированного Oblique остаётся в трее. Там, где
программу нужно закрыть или перезапустить, выберите «Выйти» в меню значка.

## Перенос и откат

1. Распакуйте [first-run.mawpreset](../qa/first-run.mawpreset) из папки
   `qa` соответствующего архива исходников в обычную локальную папку.
   Файл содержит четыре параметра оформления.
2. Выберите «Открыть мастер переноса» → «Оставить всё как есть». Мастер
   вернётся к первому экрану без выбора файлов. Снова откройте мастер,
   выберите «Перенести только настройки» → «Открыть файл пресета». Укажите
   распакованный файл. Ожидаются стиль **baseMD3**, 4 принятых параметра,
   0 пропущенных и 0 скорректированных. Строка «Журнал / свободно»
   показывает оценку размера новой записи и доступное место на диске.
   Если места мало, запись недоступна. Нажмите «Отменить», затем «Назад».
   Закройте и снова откройте приложение. Отчёта о переносе быть не должно.
3. Ещё раз выберите файл. Нажмите «Перенести настройки» → «Продолжить» →
   «Семь» → «Последний». Дважды введите новую локальную фразу длиной
   от 12 символов и нажмите «Создать локальный профиль». Ожидается
   «Место №7» и «Место свободно. Вход не выполнен». Откройте «Аккаунты».
   Убедитесь, что видны семь мест, ноль записей сеансов и отметка «Выбрано»
   у места №7. Нажмите «Назад».

   Для другого порядка при создании профиля выберите стартовый номер,
   нажмите «Изменить порядок» и выберите пару номеров для обмена местами.
   Повторите для остальных пар. «Отменить» сбрасывает перестановки,
   «Сохранить порядок» возвращает к форме. Выбранный номер следует за
   местом при перестановке. Кнопка «Последний» выбирает последнее место
   в новом порядке. В узком окне ссылка «К парольной фразе» прокрутит форму.
4. В «Настройках» проверьте **baseMD3**. Не меняйте оформление вручную,
   так как откат отменит и эти изменения. Закройте Oblique, запустите снова
   и разблокируйте той же фразой. Проверьте номер 7 и **baseMD3**.
5. В «Настройках» выберите «Перенос настроек» → «Откатить перенос» →
   проверьте будущий стиль и предупреждения → «Подтвердить откат».
   Дождитесь сообщения «Перенос отменён».
   Перезапустите и разблокируйте Oblique. Снова проверьте «Место №7».
   В «Аккаунтах» ожидаются 0 записей из 7 и отметка «Выбрано» у места №7.
   Нажмите «Назад».
   В «Настройках» ожидается **MD3E**. Убедитесь, что файл пресета не изменился.

Для возврата завершите Oblique и откройте прежнее приложение.
Не удаляйте профили. Сообщите только версию ОС, модель процессора, формат
пакета, SHA сборки и первый шаг, где результат разошёлся с ожидаемым.
Не прикладывайте значения ключей, фразы, коды, снимки экрана с данными
аккаунта и пути к личным файлам.

## English

Windows requires an OpenGL driver and the Microsoft Visual C++ v14 x64
Redistributable. The packages rely on the operating system for both.
Use a different disposable OS user for each package. Keep OS security checks
enabled. Stop and record any block. After [verifying the archive](PACKAGING.md#check-a-download-before-opening-it),
install the Windows x64 MSI and start Oblique from the Start menu, or extract
the portable ZIP and run `Oblique\oblique.exe`. Both use the same OS user's
profile. On Apple Silicon, including M5, copy `Oblique.app` from the DMG or
extracted ZIP to the test user's Applications folder and launch from Finder.
Gatekeeper may reject this ad-hoc build. The platform paths are listed above.
On Windows an unlocked Oblique stays in the tray when its window is closed. To
close or reopen it in the steps below, choose **Выйти** in the menu of the icon.

1. Extract [qa/first-run.mawpreset](../qa/first-run.mawpreset) from the matching
   source archive to a local folder. Never select personal files or `tdata`.
   Leave **Подключиться к Telegram** untouched throughout this test.
2. Choose **Открыть мастер переноса** → **Оставить всё как есть**. Expect the
   welcome screen without a file picker. Open the wizard again and choose
   **Перенести только настройки** → **Открыть файл пресета** and select the
   file. Expect **baseMD3**, 4 accepted, 0 skipped and 0 adjusted.
   **Журнал / свободно** shows estimated journal growth and free space. Cancel with
   **Отменить** → **Назад**. Reopen the app and check that there is no report.
3. Repeat the preview. Choose **Перенести настройки** → **Продолжить** →
   **Семь** → **Последний**. Enter a new local passphrase of at least 12
   characters twice, then choose **Создать локальный профиль**. Expect
   **Место №7** and **Место свободно. Вход не выполнен.** Open **Аккаунты**,
   check for seven slots, zero session records and **Выбрано** next to
   slot 7. Choose **Назад**.

   To use a different starting slot, choose its number during setup.
   **Изменить порядок** lets you swap pairs. **Отменить** discards the
   swaps and **Сохранить порядок** accepts them. The chosen number remains
   active when moved. **Последний** selects the final slot in display order.
4. Check **baseMD3** in **Настройки**. Leave the appearance unchanged
   because rollback also undoes manual appearance changes. Close, reopen
   and unlock with the same passphrase. Verify slot 7 and **baseMD3**.
5. In **Настройки**, choose **Перенос настроек** → **Откатить перенос** →
   review the restored style and warning setting → **Подтвердить откат**. Wait for **Перенос отменён**. Close, reopen and
   unlock. Verify **Место №7**. Open **Аккаунты**, check that there are zero
   records out of seven and that slot 7 shows **Выбрано**. Choose **Назад**.
   Verify **MD3E** in **Настройки**. The preset must
   remain unchanged.

Keep both profiles intact. Quit Oblique before returning to the original
client. Report only the OS version, chip, package format, build commit and
the first unexpected result. This check cannot establish Telegram login,
legacy session transfer or chat rendering.

## Project identity for separately approved network tests

Only the project owner should provision the [project's API identity](https://core.telegram.org/api/obtaining_api_id)
for an explicitly authorized isolated test. Use the OS credential manager.
Do not supply values in chat, arguments, environment variables, files or CI.
Neither value is a local passphrase, Telegram sign-in code or 2FA password.

| Account or username | Windows Generic Credential target | macOS login keychain generic password service |
|---|---|---|
| `api_id` | `api_id.io.github.folzy1092.Oblique` | `io.github.folzy1092.Oblique` |
| `api_hash` | `api_hash.io.github.folzy1092.Oblique` | `io.github.folzy1092.Oblique` |

The two password fields contain the project's positive decimal ID and
32-digit hexadecimal hash respectively. These names follow the
[store reader](../crates/store/src/lib.rs) and the pinned keyring 3.6.3
backends. Native provisioning and live sign-in still require verification.
