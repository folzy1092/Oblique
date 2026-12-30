# Карта переноса функций MawGram

[Цель и правила](RUST_PORT.md) · [План](../PLAN.md) · [Базовый клиент](#base) · [58 модулей](#mods) · [93 команды плагинов](PLUGIN_PORT.md) · [Адаптеры](#adapters)

**Единица работы — действие пользователя или наблюдаемое поведение.** Реализовать на Rust. Если это невозможно, сохранить рабочий исходный компонент и присоединить к Oblique через адаптер. Проверить результат на каждой ОС. Язык исходника сам по себе не даёт основания отказаться от функции.

Карта составлена по [MawGram 0.7.0](BASELINE.md) и матрицам Oblique от 30 декабря 2026 года. Она помогает распределить работу. Наличие строки не доказывает готовность, а отсутствие отдельного переключателя не выводит поведение из объёма. Новые находки добавлять к инвентаризации, включая неявные действия, горячие клавиши и отличия дополнительной ветки.

## Как не потерять часть исходного клиента

| Что сверять | Объём на этом срезе | Что должно остаться после переноса |
|---|---:|---|
| Модули форка `MOD` | 58 | Путь пользователя от точки входа до результата или конкретное ограничение по каждому модулю |
| Страницы `PAGE`, элементы `UI`, параметры `OPT` и клавиши `KEY` | 14 + 3 + 47 + 60 | Доступ с мыши и клавиатуры, подписи, фокус, сочетания и состояние после перезапуска |
| Настройки `CFG`, `Core`, `Experimental`, `Pref`, `Proxy`, `Session` | 365 + 122 + 40 + 15 + 9 + 30 | Правило преобразования, область действия, применение и откат. Учитывать общие идентификаторы двух матриц один раз |
| Вызовы `RPC` | 703 | Проверить фактический вызов исходника, требования прав, команду Rust и обработку ответа. Совпадение имени само по себе недостаточно |
| Команды расширений `BRIDGE` и `HOST` | 52 + 41 | Проверить оба направления. Для каждого события или действия указать типизированный эквивалент и ограничения |
| Старые блоки `Block` и данные `DATA` | 123 + 94 | Отдельно сопоставить правила чтения, повторной синхронизации, пропуска и блокировки |

Первые пять строк покрывают все 1 559 записей [PARITY_MATRIX.tsv](../PARITY_MATRIX.tsv). Шестая строка и общие группы настроек образуют 798 записей [MIGRATION_MATRIX.tsv](../MIGRATION_MATRIX.tsv). Это разнородные объекты учёта. Чтобы объявить функцию готовой, нужна проверка связанного сценария. Из 703 лексических совпадений нельзя вывести процент реализации протокола.

<a id="base"></a>
## Базовый Telegram Desktop

Проверять [дерево SourceFiles][src] за пределами `extera`, [38 подмодулей](mawgram.gitlinks), ресурсы и платформенные входы. Перечень ниже задаёт области проверки. При обнаружении нового пути зафиксировать его отдельно. Ручная сверка всего исходника ещё открыта в [инвентаризации](../LEGACY_INVENTORY.md).

| Приоритет и поверхность | Где искать в исходнике | Пример обязательной проверки в Oblique |
|---|---|---|
| P0. Запуск и сеансы | `core`, `main`, `intro`, `platform`, `storage`, `settings`, `tray*` | Первый запуск, вход, блокировка, смена профиля, сбой, повторный запуск и выход без смешивания данных |
| P0. Сеть и синхронизация | `api`, `apiwrap`, `mtproto`, `data`, `tgw` | Пропуск обновлений, догрузка, отмена, один результат после повтора и работа при смене сети |
| P0. Список и переписка | `dialogs`, `window`, `history`, `chat_helpers`, `menu`, `layout` | Папки, архив, закрепы, темы, история, ответ, цитата, редактирование, удаление, поиск, черновики, вложения и уведомления. Отдельно пройти [регрессии](CHAT_AUDIT.md) |
| P1. Группы, каналы, люди | `info`, `profile`, `boxes`, `poll`, `statistics`, `support` | Профиль, контакты, участники, права, заявки, темы, реакции, опросы, комментарии, истории, статистика и отказы сервера |
| P1. Медиа и связь | `media`, `ffmpeg`, `editor`, `overview`, `calls`, `tde2e` | Загрузки, альбом, голосовое, кружок, звонок, демонстрация, смена устройства, запрет доступа и отмена |
| P1. Страницы и приложения | `iv`, `inline_bots`, `ui`, `lang`, ресурсы Telegram | Просмотр ссылок, боты и Mini Apps, доступность, длинные переводы, темы, текстовый ввод и IME |
| P1. Специальные операции | `payments`, `passport`, `wallet`, `gram`, `webauthn`, `export` | Для каждого доступного действия проверить полномочия, отмену и понятное состояние недоступности. Не использовать реальные платежи в тестах |
| P2. Выпуск и диагностика | `codegen`, `logs`, `test`, `tests`, сборочные файлы, локализации и ресурсы | Сравнить тесты и генераторы, собрать и запустить автономно, проверить отказ обновления и восстановление |

<a id="mods"></a>
## Все 58 записей MOD

Названия ведут к закреплённому исходнику, где в матрице указан потребитель. Колонка «Цель» называет предлагаемые крейты, включая ещё не реализованные пути. Столбец «Решение матрицы» передаёт нынешнее значение `treatment`. Он не является отметкой о готовности. `review` требует разбора, `indirect` — поиска пути вызова, `hidden` — проверки видимости. Для `exclude` сохраняем исходное требование и причину, отдельно оцениваем допустимую замену. Это предложение не снимает ограничений из [реестра](../SECURITY_REGISTER.md).

### 1. Диалоги, ввод и аккаунты

| Модуль | Требование | Решение матрицы | Цель | Пример проверки или граница |
|---|---|---|---|---|
| [`maw_side_rail`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_side_rail.cpp#L159) | UI-04 | port | desktop | Меню папки и настройка панели взаимоисключающие. Перестановка, счётчики и компактный режим сохраняются |
| [`extera_navigation`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_navigation.cpp#L129) | UI-04 | port | desktop | Настроить верх и низ навигации, скрыть и вернуть пункт с клавиатуры |
| [`maw_quick_chats_bar`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_quick_chats_bar.cpp#L70) | UI-04 | port | desktop | Избранные чаты, порядок, переполнение, удаление и открытие рядом привязаны к аккаунту |
| [`extera_menu`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_menu.cpp#L441) | F-03 | port | desktop | Переставить действия сообщения. Недопустимая команда недоступна, подтверждения сохранены |
| [`extera_feed`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_feed.cpp#L1474) | F-03 | port | desktop + telegram | Сводная лента каналов учитывает категорию, архив и непрочитанное без смешивания аккаунтов |
| [`exd_flood`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_flood.cpp#L74) | F-03 | port | desktop | Свернуть серию и раскрыть без изменения сообщений, прокрутки и позиции непрочитанного |
| [`exd_radar`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_radar.cpp#L165) | F-03 | port | desktop | Подсветить ключевое слово в нужном чате с учётом настроек уведомлений |
| [`exd_safety`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_safety.cpp#L342) | F-03 | port | desktop | Проверить предупреждения при вставке и переходе по ссылке. Отмена сохраняет черновик |
| [`exd_message_shot`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_message_shot.cpp#L308) | F-03 | review | desktop | Собрать карточку из разрешённого сообщения. Отказ при недоступном содержимом |
| [`extera_cross_send`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_cross_send.cpp#L273) | F-05 | review | desktop + telegram | Проверить аккаунт, адресата и подтверждение перед отправкой. Смена цели отменяет старое действие |
| [`extera_streamer`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_streamer.cpp#L134) | F-05 | review | desktop | При демонстрации скрыть выбранные поля во всех видимых панелях, подсказках и результатах |
| [`extera_utils`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_utils.cpp#L53) | F-03 | port | desktop | Форматировать время и числа, сохраняя исходный текст при копировании и редактировании |
| [`maw_typing_anim`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_typing_anim.cpp#L758) | UI-07 | port | desktop | При наборе и стирании сохранить позицию курсора, композицию IME и режим уменьшения движения |
| [`exd_cats_on_composer`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_cats_on_composer.cpp#L1902) | UI-07 | port | desktop | Опциональные эффекты ввода и уведомлений подчиняются отключению анимаций и звука |
| [`maw_radial_menu`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_radial_menu.cpp#L1140) | UI-13 | hidden | desktop | Проверить, вызывается ли круговое меню из UI. Не выдавать подключённый заголовок за доступную функцию |

### 2. Внешний вид, настройки и запуск

| Модуль | Требование | Решение матрицы | Цель | Пример проверки или граница |
|---|---|---|---|---|
| [`exd_md3`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_md3.cpp#L265) | UI-02 | port | desktop | Сопоставить типографику, размеры контролов, цвета текста и обновление темы |
| [`maw_glass`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_glass.cpp#L984) | UI-02 | port | desktop + wallpaper | Сверить слои, акцент и прозрачность в четырёх режимах, включая смену масштаба |
| [`maw_motion`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_motion.h#L160) | UI-10 | port | desktop | Остановить скрытые переходы, проверить границы движения и режим без анимации |
| [`maw_litegram`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_litegram.cpp#L43) | UI-13 | port | desktop | Вернуть скрытые пользователем элементы интерфейса одной командой, сохраняя обязательные элементы |
| [`maw_optimization`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_optimization.cpp#L557) | PERF-05 | port | desktop + media | Сравнить расход памяти, кэш и частоту кадров при одинаковых данных и профиле качества |
| [`maw_studio_bg`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_studio_bg.cpp#L2088) | UI-11 | port | wallpaper | Процедурный фон останавливается вне экрана и восстанавливается после потери устройства |
| [`maw_video_bg`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_video_bg.cpp#L3841) | UI-11 | review | wallpaper + media | Выбрать локальное видео для одного чата, заменить файл и проверить запасной фон |
| [`maw_live_wallpapers`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_live_wallpapers.cpp#L223) | UI-11 | indirect | wallpaper | Проверить доступность каталога, права на материалы, кэш и поведение без сети |
| [`extera_config`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_config.cpp#L410) | MIG-06 | port | migration + desktop | Сопоставить ключи, значения по умолчанию, границы и фактическое применение |
| [`exd_settings_sync`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_settings_sync.cpp#L617) | F-08 | port | migration + store | Сохранить, применить и удалить локальный пресет, проверить отмену и откат |
| [`maw_presets_store`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_presets_store.cpp#L1197) | UI-13 | indirect | migration + desktop | Дать явный вход к каталогу и предпросмотру пресетов независимо от старой интеграции с ИИ |
| [`extera_lang`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_lang.cpp#L5) | F-12 | port | desktop | Проверить локализацию, резервные строки и длинные русские подписи |
| [`extera_app_icon`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_app_icon.cpp#L253) | UI-13 | port | desktop | Сменить значок и проверить ярлыки на обеих ОС с графикой Oblique |
| [`extera_welcome`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_welcome.cpp#L504) | UI-13 | port | desktop | Первое приветствие пропускается без внешних действий |
| [`maw_onboarding`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_onboarding.cpp#L2076) | UI-13 | port | desktop + store | Прерывание и продолжение настройки не сбрасывают пройденные шаги |

### 3. Медиа и звук

| Модуль | Требование | Решение матрицы | Цель | Пример проверки или граница |
|---|---|---|---|---|
| [`extera_full_player`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_full_player.cpp#L1983) | UI-12 | port | media | Очередь, громкость, перемотка и возврат после смены устройства вывода |
| [`maw_music_island`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_music_island.cpp#L990) | UI-12 | port | media + desktop | Компактный плеер сохраняет позицию и очередь, блокировка завершает воспроизведение |
| [`maw_bass_sounds`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_bass_sounds.cpp#L131) | UI-07 | port | desktop + media | Звук действия работает с разрешённым ресурсом и учитывает отключение звука |
| [`maw_media_filter`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_media_filter.h#L14) | F-04 | port | desktop | Тип общего медиа сохраняется только для нужного просмотра и аккаунта |
| [`extera_pdf_viewer`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_pdf_viewer.cpp#L411) | F-04 | review | desktop + media | Показать PDF в ограниченном просмотрщике, проверить ошибочный и слишком большой документ |
| [`extera_round_video`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_round_video.cpp#L601) | F-04 | port | media + telegram | Подготовить кружок из файла, показать предпросмотр, отменить или явно подтвердить |

### 4. Плагины, профили и интеграции

| Модуль | Требование | Решение матрицы | Цель | Пример проверки или граница |
|---|---|---|---|---|
| [`extera_plugins`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_plugins.cpp#L2469) | F-07 | review | plugins | Разобрать интерфейс событий и команд. Проверить разрешения, отзыв и изоляцию сбоев каждого поддержанного действия |
| [`extera_plugins_ui`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_plugins_ui.cpp#L6062) | F-07 | review | desktop + plugins | Выбор, просмотр, установка, отключение и удаление имеют раздельные состояния. Сохранение копии не равно запуску |
| [`exd_plugin_guard`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_plugin_guard.cpp#L920) | F-07 | review | plugins | Показать происхождение, заявленные права и ограничения проверки. Ошибка чтения не даёт разрешений |
| [`extera_plugin_trust`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_plugin_trust.cpp#L302) | F-07 | exclude | plugins | Новая проверка прав и источника в Oblique. Унаследованный список доверия не даёт доступа |
| [`extera_views`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_views.cpp#L890) | F-07 | review | plugins + desktop | Формы и элементы управления ограничены схемой и правами текущего расширения |
| [`exd_plugin_webview`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_plugin_webview.cpp#L94) | F-07 | review | plugins | Оценить изолированный просмотр разрешённого содержимого. Нет произвольного вызова методов клиента |
| [`exd_port_bar`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_port_bar.cpp#L12) | F-07 | review | plugins + desktop | Прогресс локального разбора можно отменить без публикации или частичной установки |
| [`exd_plugin_porter`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_plugin_porter.cpp#L665) | F-07 | exclude | plugins | Вместо автоматической выгрузки и исполнения дать локальный отчёт о совместимости старого плагина |
| [`exd_ai_chat_section`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_ai_chat_section.cpp#L1322) | F-11 | exclude | desktop | Отдельно оценить интерфейс работы с материалом, введённым пользователем вне Telegram, без передачи истории |
| [`extera_ai_chat`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_ai_chat.cpp#L1570) | F-11 | exclude | desktop | Выделить подтверждаемые действия [доступа агентов](AGENT_ACCESS.md). Сообщение в чате не запускает действие |
| [`extera_badges`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_badges.cpp#L621) | F-10 | review | supporters | Показать проверенный локальный знак отдельно от серверных прав и статуса в Telegram |
| [`extera_supporter_gifts`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_supporter_gifts.cpp#L225) | F-11 | exclude | supporters | Учесть прежние возможности отображения. Создание чужих наград и подмена их происхождения исключены |
| [`maw_margygram`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/maw_margygram.cpp#L737) | F-11 | review | desktop + supporters | Проверить происхождение дополнительных полей профиля, отображение и поведение без внешней службы |
| [`extera_emoji`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_emoji.cpp#L70) | SEC-01 | exclude | desktop + telegram | Сохранить штатную работу эмодзи при доступном и недоступном праве сервера |
| [`exd_ttl_saver`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_ttl_saver.cpp#L49) | SEC-01 | exclude | desktop + telegram | Проверить обычный просмотр и своевременное истечение TTL. Сохранение исчезающего содержимого исключено |

### 5. Сеть, диагностика и выпуск

| Модуль | Требование | Решение матрицы | Цель | Пример проверки или граница |
|---|---|---|---|---|
| [`extera_mtproxy`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_mtproxy.cpp#L818) | F-08 | review | telegram | Ввести поддерживаемые параметры прокси, проверить выбор, отказ и возврат к предыдущему подключению |
| [`extera_ws_proxy`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_ws_proxy.cpp#L851) | F-08 | review | telegram | Отдельно проверить поддерживаемость транспорта. Без неявного запуска унаследованного сетевого процесса |
| `maw_api_credentials` | SEC-02 | exclude | telegram | Использовать собственную регистрацию Oblique. Встроенные данные чужого приложения не переносить |
| [`exd_crash_log`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_crash_log.cpp#L278) | SEC-02 | review | desktop | Локальный отчёт о сбое без содержимого чатов. Отменить отправку и проверить повторный запуск |
| [`extera_update`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_update.cpp#L374) | F-09 | review | update | Получить и проверить пакет Oblique. Неподходящий пакет отклоняется без запуска |
| [`exd_update_box`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/exd_update_box.cpp#L112) | F-09 | review | update + desktop | Показать версию и состояние проверки. Повторить загрузку после ошибки без повторного запуска установки |
| [`extera_changelog`](https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles/extera/extera_changelog.cpp#L315) | F-09 | port | desktop + update | История изменений Oblique доступна офлайн и соответствует установленной версии |

## Что проверять за пределами MOD

- **Дополнительная ветка.** Отдельно покрыть `UI.external-supporters` по [ветке с обозначениями](https://github.com/folzy1092/MawGram/tree/266d21cb19a2b61c7c6d47a53562ecb2e5007723). Включение, выключение, неизменность обычного профиля и корректная работа без источника данных. Две другие строки `UI` проверяют сочетание быстрой панели и нескольких колонок.
- **Встроенные скрипты.** Для каждой записи [исходного каталога Python](legacy/python.tsv) указать назначение, событие, необходимое действие, целевой обработчик и результат проверки. Сверить с `HOST` и `BRIDGE` в обе стороны. Сценарий работы плагина и возможность запустить исходный файл учитываются отдельно.
- **Подписи и скрытые команды.** Сопоставить [строки](legacy/labels.tsv), меню и доступность с клавиатуры. Если точка входа не найдена, сначала проверить сборку, флаги, переводы и контекст. Не объявлять строку самостоятельной функцией до проверки.
- **Настройки и данные.** Файл успешно прочитан, значение сохранено, функция реально сработала и пользователь смог откатиться — четыре разных результата. Для одного параметра фиксировать каждый отдельно. При отсутствии права на перенос сохранить видимую причину и возможный путь восстановления.
- **Объём двух клиентов.** Защита при вставке и анимированные фоны сохраняются в объёме переноса MawGram → Oblique. Для [Shadow на iPhone](SHADOW_PORTS.md) они не запланированы.

<a id="adapters"></a>
## Карточка функции с исходным компонентом

| Что записать при поступлении такой задачи | Что проверяет ревью |
|---|---|
| Идентификатор, версия исходника, путь и лицензия | Есть право на включение, известны исходный и изменённый код |
| Почему сейчас нельзя перенести весь компонент на Rust | Воспроизводимая техническая причина или требование конкретного SDK, проверенные варианты и условия пересмотра |
| Сохраняемая часть и Rust-адаптер | Минимальная граница, входы, выходы, владение ресурсами, ошибки, завершение, отмена и работа при смене аккаунта |
| Путь сборки на каждой ОС | Чистая установка без MawGram, состав поставки, обновление, отказ загрузки и откат |
| Сравнение двух клиентов | Исходный сценарий, ограничения, действия пользователя, результат и негативные проверки на стенде и в нативных сборках |
| Два раздельных итога | Готовность функции и язык реализации. Успешный адаптер сохраняет функцию, а остаток кода на другом языке остаётся видимым |

**Пример для PDF.** Начать с проверки Rust-библиотеки на разрешённых тестовых документах. Если нужный формат воспроизводится только прежним движком, определить лицензионную и техническую возможность оставить его декодер. Передавать через адаптер выбранный документ и параметры страницы, возвращать результат рендеринга или понятную ошибку. Навигация, проверка права на открытие, лимиты, отмена и очистка остаются в Oblique. Это условный пример решения, техническая необходимость такого движка ещё не установлена.

[src]: https://github.com/folzy1092/MawGram/tree/005e8da85278b1840fb67e38e31a21a6d253cd76/Telegram/SourceFiles
