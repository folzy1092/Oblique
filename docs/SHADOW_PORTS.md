# Что перенести из MawGram и Oblique в Shadow

[120 идей для Oblique](IDEAS.md) · [18 вариантов для iPhone](#patterns) · [Первый перенос](#first) · [Общий пресет](#preset) · [В обратную сторону](#back)

**Первым я бы перенёс подсветку слов с переходами между совпадениями.** В Shadow уже есть локальные фильтры. Полезно находить в длинной переписке сообщения про релиз, не скрывая остальной разговор. Следом идут сворачивание серий и возврат из соседнего чата к исходной реплике.

Разбор исходников от 30 декабря 2026 года. Предложения ниже не меняют приложения. «Есть» означает найденную реализацию в указанном срезе. Поведение установленной сборки на устройстве требует отдельной проверки.

| Проект | Что проверено | Что имеет смысл взять |
|---|---|---|
| [MawGram 0.7.0][maw] | Telegram Desktop, C++ и Qt. [Карта модулей][maw-map] | Правила группировки, быстрые действия, поведение интерфейса и граничные примеры |
| [Oblique 0.1.0-alpha.1][ob] | Windows x64 и macOS Apple Silicon. [eframe и egui](../crates/desktop/Cargo.toml), [Grammers](../crates/telegram/Cargo.toml) | Отдельные алгоритмы на Rust, тесты, схемы данных и правила работы при смене аккаунта |
| [Shadow 2.10.4][sh] | Ветка master. [Настройки форка][settings], Swift, UIKit, TelegramCore и Postbox | Сохранять текущий интерфейс и модель iOS. Расширять места, которыми уже пользуется человек |

## Как Rust работает на Mac и iPhone

Swift — один из языков, из которых можно собрать приложение Apple. Процессор исполняет скомпилированный код. Для macOS на Apple Silicon Rust собирает программу под [aarch64-apple-darwin](https://doc.rust-lang.org/rustc/platform-support/apple-darwin.html). Для iPhone есть [aarch64-apple-ios и отдельная цель симулятора](https://doc.rust-lang.org/rustc/platform-support/apple-ios.html). Даже с одинаковым процессором используются разные SDK и сборки.

**У Oblique** цепочка выглядит так. Событие клавиатуры принимает [интерфейс на Rust](../crates/desktop/src/chat_keys.rs). Он выбирает активную панель и передаёт действие [модели](../crates/desktop/src/model.rs). Для окна на Mac Swift здесь не обязателен.

**У Shadow** пример уже лежит в репозитории. В [настройках по умолчанию][engine-default] указан `.rust`. [Swift-обёртка][engine-runtime] импортирует `MTProtoEngineFFI`, а [Bazel][engine-build] связывает её с [движком Telegram на Rust][engine-rs]. Серверная конфигурация, сохранённый выбор, ограничения среды или аварийный откат могут оставить MtProtoKit. Эти условия описаны [в самом модуле][engine-notes]. Какой движок работает на конкретном телефоне, по репозиторию установить нельзя.

**Для новой общей функции** можно скомпилировать Rust как библиотеку и дать ей небольшой интерфейс, который [Swift умеет вызывать через C-заголовок](https://developer.apple.com/documentation/swift/using-imported-c-functions-in-swift). Например, Swift передаёт фрагмент текста и набор слов, получает диапазоны совпадений и рисует подсветку средствами iOS. Модулю не нужны интерфейс и сетевой движок.

Польза Rust здесь в единой реализации, одинаковых тестах и контроле над работой с памятью. Цена — сборки для разных целей, проверка границы языков и сопровождение зависимостей. Для двух переключателей проще оставить два небольших адаптера. Для трудного разбора текста стоит сначала сравнить поведение на одинаковых примерах. Скорость сравнивать на устройстве.

<a id="patterns"></a>
## 18 вариантов для iPhone

**Порядок** — сначала короткие проверки пользы, затем функции с изменением навигации и хранения, дальше медиа и графика. Нумерацию сохранили для старых ссылок. Пункты 01 и 18 сняты. Защиту при вставке и анимированные обои в Shadow не переносим. Объём [переноса MawGram в Oblique](RUST_PORT.md) сохраняется.

### Начал бы отсюда

| № | Откуда взять | Что добавить в Shadow | Как проверить |
|---|---|---|---|
| 02 | [MawGram Radar][radar] | В [фильтрах Shadow][filters] добавить действие «Выделить» и переход между совпадениями. Дать выбрать строгое слово или поиск похожих написаний. | «Релиз» подсвечен, «дорелизный» пропущен в строгом режиме. Счётчик упоминаний Telegram прежний. |
| 03 | [MawGram Flood][flood] | В [истории][history] сворачивать однотипные серии одного автора с раскрытием по нажатию. Приоритет у ответов и упоминаний. | Четыре стикера образуют группу, три остаются отдельно. После раскрытия экран не прыгает. |
| 04 | [Откат Oblique](../crates/desktop/src/appearance.rs) | В [мастере Shadow][backup] уже есть просмотр и отмена последнего импорта. Добавить построчное «было → станет» перед откатом, особо отметить изменения после импорта. | Импортировать тему, затем вручную изменить один параметр. До возврата видно, что потеряется. |
| 05 | [Счётчик Oblique](../crates/desktop/src/chats/indicators.rs) | У [редактора Shadow][composer] есть счётчик для отдельных контекстов у границы лимита. Добавить режим «показывать всегда» и подсказку про длинный текст. | Сравнить обычное сообщение, редактирование и подпись с разными лимитами и составными эмодзи. |
| 06 | [Действия MawGram][menu] и [меню Shadow][msg-menu] | Добавить ручное действие «Скопировать адрес» для доступной ссылки внутри текстовой подписи. | В сообщении с двумя ссылками копируется выбранная. Сайт не открывается. Если копирование запрещено, команды нет. |

### Для ежедневной работы

| № | Откуда взять | Что добавить в Shadow | Как проверить |
|---|---|---|---|
| 07 | [MawGram Quick Chats][quick] | Назначить на уже [настраиваемую кнопку шапки][header] мини-панель избранных диалогов. Разрешить менять порядок отдельно от закрепов Telegram. | Смена аккаунта, пространства или блокировка сразу убирает недоступные имена и аватары. |
| 08 | [Две панели Oblique](../crates/desktop/src/chats.rs#L1328-L1344) и [третья колонка MawGram][split] | На iPhone открыть второй чат на весь экран и дать кнопку «Назад к источнику». Сохранённые именованные пары — следующее расширение A1. | Вернуться из B в A к той же строке с тем же курсором. В B свой черновик. Проверить и две темы одной группы. |
| 09 | [Выбор отправителя MawGram][cross] | При смене аккаунта или автора публикации показывать короткую подпись «кто → куда» у отправки. | Два одинаковых названия чатов и два отправителя. После переключения подпись соответствует активному аккаунту и адресату. |
| 10 | [MawGram Streamer][streamer] | Режим показа экрана с временными псевдонимами и масками для списка, поиска и переходов. Для повторяющихся имён использовать [анонимайзер снимков Shadow][anon]. | Записать переходы чат → поиск → список → переключатель аккаунтов. Проверить первый и последний кадр. |
| 11 | [MawGram Presets][presets] и [правила Oblique](../crates/migration/src/rules.rs) | Импортировать два совместимых параметра отдельным форматом с явным просмотром. У Shadow уже есть [собственный документ][document] и [перенос][transfer]. | Пройти оба направления, оставить незнакомые параметры на месте. Проверить [особый случай с подписью правки](#preset). |
| 12 | [MawGram LiteGram][lite] | Сделать обратимый режим «Только переписка» поверх текущих настроек шапки и [инструментов ввода][toolbar]. Дать быстро вернуть прежнюю раскладку. | Дважды войти и выйти с нестандартными кнопками. Исходные порядок и действия сохранены. |
| 13 | [Быстрые действия MawGram][menu] | Пользователь выбирает три частые команды для [меню сообщения][msg-menu]. Для текста и файла наборы могут различаться. | Команда без нужных прав исчезает вместе с основным пунктом. Удаление никогда не исполняется без обычного подтверждения. |
| 14 | [Статусы Oblique](../crates/desktop/src/chats/pending.rs) | Вывести отдельный список неудачных отправок поверх [очереди Shadow][pending]. Действие ведёт к оригиналу, повтор выполняется штатно. | При позднем успехе строка исчезает. При появлении нового сообщения под пальцем кнопка не меняет адресата. |

### После проверки на устройстве

| № | Откуда взять | Что добавить в Shadow | Как проверить |
|---|---|---|---|
| 15 | [Плеер MawGram][player] и [очередь Oblique](../crates/media/src/queue.rs) | В [плеере Shadow][overlay] разрешить выстроить вручную несколько следующих треков из доступных сообщений. После них вернуться к штатному порядку. | Удалить один ожидающий трек, сменить порядок, вернуться из фона. Недоступные записи пропускаются. |
| 16 | [Строки по времени Oblique](../crates/media/src/tags.rs) | Для разрешённой записи со встроенными метками времени открыть прокручиваемый текст и переход по строке. Без поиска текста в интернете. | На собственном тестовом аудио проверить пустые теги, две строки на одном времени и перемотку в конец. |
| 17 | [Музыкальная панель MawGram][island] | Добавить в компактный плеер внутри приложения перемотку с предпросмотром времени и быстрый переход к источнику. Системный Dynamic Island — отдельный проект. | Протянуть ползунок, отменить жест, сменить чат. Прежняя позиция сохраняется, скролл списка не перехвачен. |
| 19 | [Профили MawGram][optim] | В [энергосбережении Shadow][energy] добавить общий бюджет для уже существующих эффектов чата. В первую очередь убирать декор. | Включить экономию во время прокрутки, затем выключить. Выбор эффектов пользователя восстановлен. |
| 20 | [Локальные замеры Oblique](../crates/desktop/src/metrics.rs) | К существующей [диагностике Shadow][debug] добавить ручной короткий замер плавности на экране чата с отчётом по операциям без текста и идентификаторов. | Сравнить открытие клавиатуры и прокрутку с фоном и без. В выгрузке только агрегаты, версия и выбранный сценарий. |

<a id="first"></a>
## Первый перенос. Подсветка в открытом чате

В фильтрах выбираешь «Подсветить», указываешь «релиз» и открываешь рабочее обсуждение. У верхней границы истории появляется «2 из 5» со стрелками. Тап переводит к следующей реплике. Закрытие возвращает к прежнему месту. Другие сообщения остаются видны.

### Где вмешаться

1. **Настройки.** У [ShadowMessageFilter][filters] уже есть выражение, включение, регистр и инверсия. Сохранить поведение старых правил скрытия. Для первой версии добавить независимый список слов с режимом выделения, отключённым по умолчанию. Не трактовать старое инвертированное правило как подсветку всего разговора.
2. **История.** Считать совпадения после действующей фильтрации в [ChatHistoryEntriesForView][history]. Не учитывать скрытые строки и их заглушки. Ограничить счётчик загруженной историей и явно обозначить это в подсказке. Соблюдать границы темы и аккаунта.
3. **Навигация.** Хранить выбор по идентификатору сообщения и диапазону. Номер строки может измениться при подгрузке. При догрузке старой страницы удерживать текущую реплику. При редактировании пересчитывать только затронутую строку. При удалении переходить к ближайшему оставшемуся совпадению.
4. **Общая реализация.** Начать с одинаковых тестовых фраз Swift и Rust. Если нужен общий модуль, передавать исходный текст в UTF-8 и возвращать диапазоны исходной строки в байтах. Согласовать преобразование в диапазоны iOS. Нормализация и регистр не должны сдвигать подсветку на соседний символ. Вид, VoiceOver и прокрутку оставить в Shadow.

### Когда считать проверенным

* В строгом режиме «релиз» совпадает с «Релиз!» и не совпадает с «дорелизный». Похожую латиницу проверять отдельно в дополнительном режиме [Radar][radar].
* Проверить эмодзи перед словом, составные буквы, несколько совпадений в одной реплике, крупный шрифт и переходы VoiceOver. Выделение различимо без одного лишь цвета.
* Старые правила скрытия работают как прежде, скрытое сообщение не попадает в счётчик. Выключение режима не затрагивает черновик, уведомления и счётчик упоминаний Telegram.
* Перейти между двумя темами, изменить и удалить найденную реплику, догрузить страницу и вернуться из соседнего чата. Позиция и результаты относятся к активному разговору.

### Следующая проверка. Сворачивание серий

**Сворачивание.** В [MawGram][flood] минимальная серия — четыре сообщения одного отправителя с интервалами до 300 секунд между соседями. Исходная реализация включает короткий текст. На iPhone я бы начал со стикеров, чтобы сохранить короткие ответы «да» и «нет». Не объединять через границу непрочитанного, ответ, упоминание, тему, день или служебное сообщение. Раскрытие должно сохранять позицию под пальцем. Проверить подгрузку старой страницы, удаление одного элемента серии и переход из поиска прямо внутрь неё.

<a id="preset"></a>
## Общий пресет на двух параметрах

Для первого опыта подойдёт отдельный файл с версией формата и двумя необязательными логическими полями. Это предложение. Существующие форматы приложений напрямую не совместимы.

| Поле обмена | MawGram → [Oblique](../crates/desktop/src/appearance.rs#L212-L215) | [Shadow][settings] | Правило |
|---|---|---|---|
| `messageSeconds` | `time_with_seconds` → `theme.seconds` | [showMessageSeconds][seconds] | Применить только при наличии значения |
| `editPencil` | `edited_icon` → `theme.edited_icon` | [editedIndicatorAsPencil][pencil] | При непустом `editedIndicatorText` в Shadow показать конфликт и пропустить поле до решения пользователя |

При экспорте из Shadow с собственной подписью редактирования пропускать неоднозначный параметр и объяснять почему. При импорте в Shadow сохранять пользовательский текст. Импорт должен перечислять конкретные изменения, позволять отказаться и поддерживать возврат. Отсутствующее поле ничего не сбрасывает. Неизвестная версия, неверный тип или лишнее поле останавливают запись до подтверждения совместимости.

Проверять отдельно три сценария. Пустой файл настроек с корректной версией ничего не меняет. Повторный импорт тех же значений не создаёт фиктивную историю изменений. Изменение настроек во время предпросмотра требует обновить сравнение. Для проверки взять [тесты документа Shadow][doc-tests] и [правила импорта Oblique](../crates/migration/src/rules.rs).

В обмен не включать аккаунты, токены, содержимое чатов, авторизации, списки людей, ботов, настройки приватности и плагины. В частности, полного импорта `.mawpreset` или резервной копии Shadow для этих двух опций не требуется.

<a id="back"></a>
## Что взять из Shadow для Oblique

| В Shadow уже есть | Как использовать на компьютере |
|---|---|
| [Анонимизация снимков][anon] и [сборка изображения][shot] | F7. Присваивать одному собеседнику один псевдоним в пределах снимка. Проверять вложенные цитаты и упоминания. |
| [Настройки быстрых ответов][replies] | E1. Сохранить выбор шаблона, на компьютере добавить переход по пустым полям через Tab. |
| [Локальные закрепы сообщений][pins] | C3. Хранить указатели на сообщение отдельно от закрепления диалога в Telegram. Добавить имя закладки и переход с клавиатуры. |
| [Тайм-код ответа][time] и [скорость для чата][speed] | H8–H9. Перенести поведение после поддержки голосовых. Сохранить проверку уже введённого времени. |
| [Тихая отправка по расписанию][silent] | E10. Переиспользовать проверку интервала через полночь, дополнить выбором часового пояса. |
| [Ссылки на настройки][setting-links] и [индекс поиска][search] | K4–K5. Для первой версии разрешить только переход к пункту. Добавить прежние названия настроек MawGram. |
| [Интенсивность снега][snow] | I9. Согласовать уровни эффекта и статичное состояние. Реализация отрисовки останется платформенной. |

**Что оставить за пределами переноса.** Сетевые движки, базы и сессии клиентов отличаются. Проверки пресетов не дают совместимости авторизаций. Для расширений безопаснее начать с действий K9 из фиксированного набора. Копии старых плагинов в Oblique [остаются отключёнными](../crates/plugins/README.md). При выборе функций сохранять обычное поведение статусов Telegram, самоуничтожение, защиту контента и штатные рекламные сообщения согласно [условиям Telegram API](https://core.telegram.org/api/terms). При повторном использовании исходников сохранять ссылки на авторов и проверять условия конкретного модуля.

[maw]: https://github.com/folzy1092/MawGram/tree/005e8da85278b1840fb67e38e31a21a6d253cd76
[maw-map]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/docs/MAWGRAM_CODE_MAP.md
[ob]: https://github.com/folzy1092/Oblique/blob/2bba33089dabfe9b959fc67a78d9525276dce21b/Cargo.toml
[sh]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowVersion.swift#L9-L10
[settings]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/AyuGramSettings.swift
[engine-default]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/SyncCore/SyncCore_NetworkEngineSettings.swift#L3-L10
[engine-runtime]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/MTProtoRustEngine/Sources/MTProtoRustEngine/RustEngineRuntime.swift#L1-L10
[engine-build]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/MTProtoRustEngine/BUILD#L15-L31
[engine-rs]: https://github.com/TelegramMessenger/mtproto-engine/tree/39ca2bc4f531202babfa572d5012ff7b37075c48
[engine-notes]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/MTProtoRustEngine/CLAUDE.md
[radar]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_radar.cpp
[flood]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_flood.cpp
[quick]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_quick_chats_bar.h
[split]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_ai_chat.cpp#L632-L658
[cross]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_cross_send.h
[streamer]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_streamer.h
[presets]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_presets_store.h
[lite]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_litegram.h
[menu]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_menu.cpp
[player]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_full_player.cpp
[island]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_music_island.cpp
[optim]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_optimization.h
[filters]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowMessageFilters.swift
[history]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramUI/Sources/ChatHistoryEntriesForView.swift
[backup]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/SettingsUI/Sources/ShadowSettingsBackupController.swift#L186-L258
[composer]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramUI/Components/Chat/ChatTextInputPanelNode/Sources/ChatTextInputPanelNode.swift#L5158-L5184
[header]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowHeaderButtons.swift
[anon]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowScreenshotAnonymizer.swift
[document]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowSettingsDocument.swift
[transfer]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowSettingsTransfer.swift
[toolbar]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowInputToolbar.swift
[msg-menu]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramUI/Sources/Chat/ChatControllerOpenMessageContextMenu.swift
[pending]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/State/PendingMessageManager.swift
[overlay]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramUI/Sources/OverlayAudioPlayerControllerNode.swift
[energy]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/SettingsUI/Sources/Data%20and%20Storage/EnergySavingSettingsScreen.swift
[debug]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/DebugSettingsUI/Sources/DebugController.swift
[seconds]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramUI/Components/Chat/ChatMessageDateAndStatusNode/Sources/StringForMessageTimestampStatus.swift#L167
[pencil]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramUI/Components/Chat/ChatMessageDateAndStatusNode/Sources/ChatMessageDateAndStatusNode.swift#L696-L706
[doc-tests]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/Tests/ShadowSettings/DocumentTests.swift
[shot]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramUI/Sources/Chat/ChatControllerMessageScreenshot.swift
[replies]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/SettingsUI/Sources/ShadowQuickRepliesController.swift
[pins]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowLocalPins.swift
[time]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowReplyTimecode.swift
[speed]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowChatVoiceSpeed.swift
[silent]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowSilentSend.swift
[setting-links]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowSettingLinks.swift
[search]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/SettingsUI/Sources/ShadowSettingsSearchIndex.swift
[snow]: https://github.com/folzy1092/Shadow/blob/15dd9125ed1a3395af13929c1105b6619ae769ea/submodules/TelegramCore/Sources/AyuGram/ShadowSnowIntensity.swift
