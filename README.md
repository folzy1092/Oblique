# Oblique

Мы разрабатываем Oblique на Rust для Windows и macOS. Это независимый неофициальный клиент Telegram. Авторы и
сопровождающие — **@matveykurtov и @cocainemodel**. Лицензия GPL-3.0-or-later.
[English](#english) · [План][plan] · [Объём и проверки][scope]
· [Сборка][packaging] · [Защита данных][security]
· [Лицензии](#license-and-attribution)
· [Что изменилось][changes] · [Как сообщить о проблеме][disclosure]
· [Участие в разработке][contributing] · [Решение проблем][troubleshooting]

**Альфа-версия для изолированного тестирования.** Сохраните прежний клиент и его
профиль. Действующие сеансы не переносятся. Для первого входа
в каждый профиль используйте QR-код или номер телефона.
Не используйте личные данные, не копируйте файлы авторизации
и не запускайте оба приложения с одним профилем.

В разделе «Аккаунты» видны только локальные записи Oblique. Список можно
переупорядочить без смены активного аккаунта. После перезапуска Oblique
проверит собственный сохранённый сеанс при подключении к Telegram.
[Прежняя проверка совместимости сеансов][sessions] относится к историческим
требованиям. [Текущий план приёмки](PLAN.md) предусматривает ручной вход.

## Быстрый запуск на Windows x64

Для сборки нужны [Git](https://git-scm.com/download/win), [Rust через rustup](https://rustup.rs/)
и [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
с компонентами «Разработка классических приложений на C++», MSVC x64 и Windows SDK.
Откройте PowerShell в папке для проектов и выполните

```powershell
git clone --branch main https://github.com/folzy1092/Oblique.git Oblique-local
Set-Location Oblique-local
cargo run --locked -p oblique --features lab -- --lab
```

Если проект уже открыт и обновлён, достаточно последней команды
из корня проекта. При первом запуске Cargo загрузит зависимости.
Откроется окно с тестовыми чатами во временном профиле без подключения к Telegram.

На стенде можно попробовать поиск по страницам сообщений, переход к контексту
старого сообщения, вставку эмодзи и панель недавних эмодзи. Фильтры в профиле
ищут имена файлов и домены в загруженной истории. В [плеере](crates/media/README.md)
можно искать по имени файла, менять порядок очереди и выбирать следующий трек.

### Промт для продолжения в локальном Codex

Откройте папку `Oblique-local` в локальном режиме и вставьте этот текст.

> Продолжай разработку Oblique локально на Windows x64 в текущей рабочей копии.
> Сохрани текущие изменения. Выполни git fetch origin и прочитай
> docs/OBLIQUE_AGENT_BRIDGE.md из origin/main. Проверь занятые файлы,
> AGENTS.md, PLAN.md, SCOPE.tsv и PARITY_MATRIX.tsv. Сверь ветку с origin/main. Запусти клиент на синтетических чатах
> командой `cargo run --locked -p oblique --features lab -- --lab`.
> Исправляй ошибки запуска. Не трогай MawGram, реальные аккаунты, tdata и личные данные.
> Перенос аккаунтов исключён. Целевые платформы — Windows x64 и macOS arm64.
> Используй максимум полезных параллельных подагентов в отдельных рабочих деревьях.
> Продолжай применимые задачи из каталога с учётом свежего журнала.
> Перепроверяй его каждые пять минут и меняй только свои строки.
> До слияния нужны тесты и независимое ревью.
> Приоритеты — работающие сценарии, визуальный паритет и производительность.
> Проверяй затронутые сценарии, сохраняй изменения в Git и не публикуй релиз.

## Проверка установщика без входа

**Документы вашей сборки.** Ссылки на инструкции ведут в ветку `main`
[проекта на GitHub][repo]. В пакете рядом с этим README лежит `BUILD.json`.
В нём `source` ведёт к исходникам сборки, а `source_commit` содержит полный
хеш коммита. Без сети распакуйте архив исходников из комплекта сборки.
Его имя указано в `source_archive.file`. В обоих случаях откройте
`docs/PACKAGING.md` для проверки и `docs/FIRST_RUN.md` для первого запуска.
Тестовый пресет лежит в `qa/first-run.mawpreset`.

После [проверки архива][verify] выберите один из двух сценариев. Для каждого
используйте новую тестовую учётную запись ОС. Если профиль уже создан,
Oblique откроет экран разблокировки.

* **Новый профиль.** Выберите «Начать с нуля», дважды введите локальную фразу
  длиной от 12 символов и нажмите «Создать локальный профиль». Без подключения
  доступны «Настройки», «Аккаунты», «Локальный плеер» и «Заблокировать».
  Для доступа к чатам нужна авторизация.
* **Перенос и откат.** Начните с «Открыть мастер переноса» по
  [инструкции с тестовым пресетом][first-run]. Для проверки семи
  пустых мест не нужны прежний клиент, данные Telegram или ключи API.

## Стенд из исходного кода

На Apple Silicon, включая M5, собирайте нативный arm64. На Windows используйте
x64 и инструменты MSVC. Установите Git, rustup и средства разработки своей ОС
из [инструкции по сборке][packaging]. Версия Rust закреплена в
`rust-toolchain.toml`. Из корня свежей рабочей копии выполните

```sh
cargo run --locked -p oblique --features lab -- --lab-wizard
```

1. Нажмите «Открыть мастер переноса» и выберите «Тестовый профиль • 7 аккаунтов».
   Изучите список перед записью. Для проверки отмены нажмите «Отменить» и
   снова выберите тестовый профиль.
2. Нажмите «Перенести настройки», затем «Продолжить». В стенде активен
   седьмой слот с диалогом 601. Убедитесь, что черновики разделены между
   аккаунтами. Можно изменить стиль в настройках или клавишами F1–F4.
3. Для повторяемой проверки отката и восстановления используйте
   [сценарий с окнами][captures] и
   [тесты с перезапуском процесса][migration].
   Стенд хранит данные во временной папке и отключает сеть. Закрытие окна
   завершает временный сеанс.

Для просмотра чатов без мастера используйте `--lab` вместо `--lab-wizard`.
Обычная сборка запускается командой `cargo run --locked -p oblique`.
В установщиках все режимы стенда отключены. Рабочий язык интерфейса — русский.

## Отключённые уведомления

Значок перечёркнутого колокольчика в списке чатов появляется, когда известен
активный запрет уведомлений для этого чата. При временном отключении значок
исчезает по истечении срока. Если настройки неизвестны или чат наследует
неизвестную настройку категории, значок не показывается. Его отсутствие
не гарантирует, что уведомления будут приходить со звуком.

Чтобы изменить настройку, щёлкните чат правой кнопкой мыши. **Отключить уведомления**
предлагает срок от 15 минут до 3 месяцев или «Навсегда», **Включить уведомления**
возвращает их. Изменение сохраняется в Telegram и действует на всех устройствах.
Звук и остальные настройки чата не меняются. Для «Избранного», групп с темами
и сообществ этих пунктов нет.

В автономном стенде уведомления отключены у диалога «Елена». Отдельная
галочка «Без звука» под историей относится к отправке сообщения.

## Действия с чатом из списка

Щёлкните чат правой кнопкой мыши.

- **Пометить прочитанным** читает сообщения, которые были в чате, когда вы
  открыли меню, и снимает ручную отметку. **Пометить непрочитанным** ставит
  отметку. Счётчик сообщений она не меняет, и просмотр чата её не снимает.
  Для групп с темами и сообществ этих пунктов нет. Обычную группу, из которой
  вы вышли, можно только пометить прочитанной.
- **Выйти из группы…** и **Выйти из канала…**. Супергруппа и канал исчезают
  из списка на всех устройствах. Обычная группа остаётся в списке с прежней
  перепиской. Владелец выйти не может: при его выходе Telegram передаёт группу
  другому участнику, поэтому сначала передайте права в другом клиенте Telegram.
- **Удалить чат…** есть у личных чатов и ботов, кроме «Избранного». Вся
  переписка удаляется из вашего аккаунта, вернуть её нельзя. У собеседника она
  остаётся, и он сможет написать снова.

Перед выходом и удалением Oblique спрашивает подтверждение и показывает имя
чата и его ID. Если имя скрыто режимом стримера, подтвердить действие нельзя.
Кнопка подтверждения включается через полсекунды, а Enter сразу после открытия
окна выбирает «Отмена». Вопрос закрывается, если чат изменился, окно
стало неактивным, экран заблокирован или связь пропала. Черновик удалённого
чата тоже удаляется, вопрос об этом предупреждает. Пока в чате есть неотправленное
сообщение, выйти из него или удалить его нельзя.

Пока Telegram не ответил, нельзя писать в этот чат, пересылать в него сообщения
и менять его через меню. Чтобы сменить аккаунт, дождитесь ответа. При блокировке,
закрытии программы, отключении от сети и завершении сеанса ещё не отправленный
запрос отменяется. Блокировка и закрытие программы ждут ответа на отправленный.

Длинная переписка удаляется по частям, и те же действия останавливают удаление
после текущей части. Если удалилась только часть, Oblique сообщает об этом
и загружает чат заново. Чтобы удалить остальное, повторите удаление.

Если связь прервалась во время запроса, Oblique сообщает, что результат
неизвестен, и не повторяет запрос. После блокировки это сообщение появится снова.
Проверьте список чатов, прежде чем пробовать ещё раз. Если собеседник напишет
в удалённый чат, тот появится в списке после следующего подключения.

В автономном стенде эти действия сразу получают успешный ответ. В чате
«Фотоклуб» вы владелец, поэтому выйти из него нельзя.

## Когда собеседник печатает

В заголовке личного чата под именем вместо времени посещения появляется
«печатает…».
Индикатор исчезает при отмене набора, получении нового входящего сообщения,
потере фокуса окна или через шесть секунд после последнего события.
В режиме двух чатов индикаторы независимы. Опоздавшие подсказки могут
не отображаться.

В автономном стенде откройте чат и нажмите F9, чтобы увидеть индикатор
в основном чате. Повторное нажатие имитирует отмену. В обычной сборке
эта клавиша не используется для имитации событий.

## Сведения о чате и время посещения

Под названием личного чата видно, когда собеседник был в сети: «в сети»,
«был(а) 5 минут назад» или приблизительно, если он скрывает точное время.
Под названием группы или канала указано число участников. Нажмите
на название или на кнопку «Сведения», чтобы увидеть описание, имена
пользователя, телефон, если Telegram его сообщает, и число общих групп
или участников. Чего Telegram не сообщил, то названо неизвестным.

Сведения запрашиваются один раз, когда чат остаётся открытым дольше
мгновения, и ещё раз по кнопке «Обновить». Они хранятся только в памяти:
пока открыты и ещё несколько секунд на случай возврата. Время посещения
отсчитывается по часам Telegram, а пока они неизвестны, по часам компьютера.
В режиме стримера описание, имена пользователя и телефон скрыты вместе
с именем чата. Изменить профиль, посмотреть его фотографии и список
участников пока нельзя.

## Счётчики реакций

У обычных текстовых сообщений в личных чатах Oblique показывает доступные
счётчики стандартных реакций. Они не входят в текст при копировании и поиске.
Отправка реакций пока недоступна. Если в ответе есть неподдерживаемые реакции
или данные неполные, строка счётчиков скрывается. Обновления охватывают
до 512 последних подходящих сообщений в каждом из 12 недавно загруженных
личных чатов. У более старых сообщений счётчики могут отсутствовать.

В автономном стенде нажмите F10, чтобы увидеть тестовые реакции у последнего
подходящего текстового сообщения основного чата. Повторное нажатие их скрывает.

## Поиск в загруженных чатах

Кнопка «Все» рядом с поиском открывает фильтры «Непрочитанные» и
«Закреплённые». Выберите фильтр и введите часть названия чата или
видимого текста последнего сообщения. Поиск ограничен загруженными
чатами в текущей папке. Чтобы расширить выборку, нажмите «Ещё диалоги»
в конце списка, если кнопка доступна. Чат, до которого список ещё не дошёл,
появится в нём сам, когда туда придёт новое сообщение или чат закрепят.

Точка вместо числа означает, что чат вручную отметили непрочитанным,
а новых сообщений нет. Такой чат попадает в фильтр «Непрочитанные».
Если есть новые сообщения, вместо точки отображается их количество.
В автономном стенде пример с точкой есть у диалога «Кирилл».

## Папки

Папки Telegram появляются вкладками над списком чатов, в том же порядке, что и
в Telegram, а без Premium вкладка «Все чаты» всегда первая. Загружать их
отдельно не нужно. Если папок нет, вкладок тоже нет.
Когда папку изменили на другом устройстве, вкладки обновятся сами. Закреплённые
в папке чаты стоят первыми, поиск и фильтр над списком действуют внутри
открытой папки. Полоса вкладок прокручивается колесом мыши. С клавиатуры
вкладку выбирают клавишей Tab и открывают клавишей Enter.

Чаты, которые добавлены в папку по одному, Oblique читает сразу. Остальные
берутся из загруженного списка, поэтому при открытой папке Oblique догружает его
страницами, а архив только тогда, когда он нужен папке. После сбоя он делает
паузу, кнопка под списком продолжает без неё. Папка собирается не больше чем
из 10 000 чатов. Об этом и о чатах, о которых пока не хватает сведений, сказано
под вкладками, и о таких чатах Oblique спросит снова. Если Telegram не ответил
о части чатов, которые в папке названы, под вкладками будет сказано и это.

Открытый чат остаётся в папке непрочитанных, пока его не закрыли. После отказа
Telegram Oblique сам читает папки ещё не больше двух раз. Если они уже известны,
рядом с вкладками затем появляется кнопка «Повторить», а если нет, она видна
сразу.

Создавать и менять папки, переходить между ними сочетаниями клавиш и видеть
на вкладке число непрочитанных пока нельзя.

## Контакты

Кнопка с адресной книгой на боковой панели открывает контакты текущего
аккаунта Telegram. Список загружается при первом открытии или вместе с панелью
сведений личного чата, есть поиск по имени. Нажмите на контакт, чтобы перейти в его чат. Если чата ещё нет в
загруженной части списка, Oblique запросит у Telegram только его и поставит
строку после загруженных чатов. Если переписки ещё не было, откроется пустой
чат, где можно написать первое сообщение. При ошибке на странице появится
её причина и кнопка «Повторить». Сам Oblique запрос не повторяет.

В том же поле можно найти человека по точному имени: `@имя`, `имя` или ссылка
`t.me/имя`. Пока вы не нажмёте кнопку поиска, набранное не отправляется.
Найденного человека или бота можно открыть в чате. Для группы и канала Oblique
пока показывает только название.

Добавить в контакты можно найденного человека или собеседника из панели
сведений личного чата. Имя и фамилию перед добавлением можно изменить. Если
ваши настройки скрывают номер телефона от этого человека, окно предложит его
показать. По умолчанию эта отметка снята. Крестик в строке или клавиша Delete
удаляет контакт после подтверждения, чат при этом остаётся. Если Telegram не
подтвердил изменение, Oblique ничего не повторит сам: обновите список контактов.
Если список не загружается, в сведениях чата есть **Проверить этот контакт**.

Oblique не читает адресную книгу компьютера и не сохраняет список контактов на
диск. Если вы запросили чат с человеком, его ID и ключ доступа без имени
останутся в файле сеанса, как для любого загруженного чата, даже если вы затем
выбрали другой. Время последнего посещения видно только в открытом чате.
Добавление по номеру телефона пока недоступно.

Кнопка «Новая группа» на этой странице создаёт обычную группу. Отметьте до
199 контактов, введите название до 128 символов и нажмите «Создать». После
подтверждения Telegram группа появится в списке чатов и откроется. Если
Telegram кого-то не добавил, Oblique покажет имена, но не станет приглашать
этих людей другим способом. После отказа выбор и название сохраняются для новой
попытки. Если ответа нет, группа могла быть создана: переподключитесь и
проверьте список чатов, прежде чем повторять. Oblique не отправляет запрос
повторно. Пока ответа нет, сменить аккаунт нельзя. Если заблокировать профиль,
результат будет показан после разблокировки. Выбор и название хранятся только
в памяти до блокировки, выхода или смены аккаунта. Таймер автоудаления из
настроек Telegram новой группе не передаётся. Фото, ссылки-приглашения и
супергруппы пока недоступны.

Кнопка «Новый канал» рядом создаёт частный канал. Введите название до
128 символов и, если хотите, описание до 255 символов, затем нажмите «Создать».
После подтверждения Telegram канал появится в списке чатов и откроется.
Ссылку-приглашение Oblique не создаёт и людей в канал не добавляет. Фото,
публичное имя и ссылку можно задать в другом приложении Telegram. После отказа
название и описание сохраняются для новой попытки. Если ответа нет, канал мог
быть создан: переподключитесь и проверьте список чатов. Повтор, смена аккаунта,
блокировка и хранение черновика устроены так же, как у новой группы.

### Как добавить людей в группу

Откройте сведения о группе и нажмите «Добавить участников». Кнопка есть у
обычных групп, супергрупп и форумов, если по данным Telegram вам можно добавлять
людей. Если права неизвестны, кнопки нет.

Отметьте до 199 контактов и нажмите «Далее». На следующей странице проверьте
группу и имена, затем нажмите «Добавить». До этого Oblique никого не добавляет.
Первые полсекунды кнопки на новой странице не работают, чтобы двойное нажатие
не добавило людей случайно. В обычной группе новым участникам по умолчанию
видны последние сообщения, до 100. Этот флажок можно снять. В супергруппе
видимость истории зависит от её собственных настроек.

В обычную группу Oblique добавляет людей по одному, в супергруппу — до 100 за
раз. Пока идёт добавление, можно писать сообщения или свернуть окно. Кнопка
«Остановить» отменяет запросы, которые ещё не отправлены. Блокировка, выход и
смена аккаунта тоже останавливают добавление. Уже добавленные люди останутся в
группе.

Если добавлены не все, Oblique покажет имена и причины, которые назвал Telegram.
Окно с ними открывается на странице чатов и ждёт, пока вы допишете слово.
Приглашения и ссылки он никому не отправляет. При отказе или просьбе подождать
добавление останавливается. Если ответа нет, человек мог попасть в группу:
проверьте участников в другом приложении Telegram, прежде чем повторять. Пока
Oblique открыт, при следующем выборе такие люди отмечены знаком «?». Сам он
запрос не повторяет.

Oblique не загружает список участников и поэтому не отмечает тех, кто уже в
группе. Число участников в сведениях обновляется по ответу Telegram.

## Быстрое переключение аккаунтов

В «Настройках» можно включить клавиши **Cmd+1…9** на macOS или
**Ctrl+1…9** в Windows. Цифра означает позицию в сохранённом порядке.
Если седьмым в списке стоит место №4, Cmd+7 выберет №4. По умолчанию
сочетания отключены. Они действуют в активном окне чатов вне редакторов
и на свободном месте без подключения. Во время отправки или подтверждения
операции используйте исходное окно до её завершения. При переключении
Oblique сохраняет черновик и закрывает прежнее соединение. Подключение
к выбранному аккаунту выполняется отдельно.

## Что переносится

| Вход | Текущее поведение |
|---|---|
| Выбранная тестовая папка `tdata` версии 0.7.0 | Чтение только `extera.json` и необязательного `exd_presets.json` после подтверждения закрытия приложения |
| Файл `.mawpreset` или `.obliquepreset` | Проверка формата, предварительный отчёт, сохранение совместимых параметров, возможность отката |
| Активные сеансы, ключи, аккаунты и личные чаты | Доступ к этим данным старого клиента отсутствует. Синтетический сценарий работает отдельно |
| Плагины | Можно выбрать один файл для проверки описания. Сохранение отключённой копии в зашифрованном карантине требует отдельного согласия |

Если в файле `.mawpreset` выбран пятиугольник или шестиугольник, мастер
покажет обе формы для сравнения. Oblique применит выбранный многоугольник.
MawGram 0.7.0 при чтении этого файла выбирает «Солнце». На наборы из
`exd_presets.json` это ограничение не распространяется.

В [таблице совместимости][matrix] собраны ключи и форматы.
При экспорте основного набора в `.obliquepreset` Oblique сохраняет, какие
стандартные значения использовать для пропущенных полей. Файлы v1 используют
стандартные настройки версии 0.7.0, v2 — Oblique. В старых файлах v1 исходный
выбор мог быть утрачен. Сверьте оформление в предпросмотре.

После разблокировки откройте **Настройки → Перенос настроек**. Выберите
**Экспортировать текущее оформление**, чтобы сохранить и ручные изменения.
Файл v3 включает тему, обои Studio, расположение кнопок, вид списка чатов,
действия двойного щелчка и предупреждения перед отправкой. Старые версии
Oblique этот файл не откроют. **Экспортировать набор из журнала** сохраняет
последний перенесённый основной набор без последующих правок. Если перенесена
только коллекция, сначала примените нужный набор для экспорта из журнала.
Оба варианта показывают состав файла перед сохранением. Файл не зашифрован.
В него не входят аккаунты, переписка, адрес прокси и сохранённая коллекция.

Для 222 настроек есть правила переноса. С интерфейсом связан 61 параметр, включая
режим, акцент имени, точный счётчик непрочитанных, форму и скругление аватара,
некоторые размеры, прозрачность и параметры
анимированных обоев. В разделе «Ввод и правки» можно убрать уголок сообщения.
Тема, фон и время на снимке сообщений выбираются в окне снимка.
Если вы переносили настройки в более старой версии Oblique, проверьте вручную
уголок сообщения, параметры снимка, режим стримера, пружинное движение,
остановку фона в неактивном окне и облегчённый фон. Старая версия могла сохранить их в журнале,
не применяя к оформлению. Экспорт записывает то, что действует сейчас. Чтобы применить
сохранённые значения, нажмите «Откатить перенос» и откройте тот же файл ещё раз.

У входящих и исходящих сообщений есть отдельные действия
по двойному щелчку. На обычном тексте в доступном чате можно открыть ответ,
скопировать текст, начать правку своего сообщения или выбрать адресата
для пересылки. Отправку нужно подтвердить отдельно. Реакции и правка
входящих сообщений при таком выборе остаются отключёнными.

В меню сообщения супергруппы есть пункт «Копировать ссылку на сообщение»,
в канале — «Копировать ссылку на публикацию». Oblique сообщает, публичная
ли ссылка. С Ctrl, а на Mac с Command, копируется ссылка только для участников.

Число сохранённых параметров в мастере может превышать
число видимых изменений. Откат восстанавливает предыдущую версию локального
импорта. Чтобы вернуться, закройте Oblique и откройте
прежнее приложение. Не удаляйте профили, если мастер просит проверить
состояние после сбоя.

Перед откатом мастер сообщает, изменятся ли компактный список и правая панель.
Если восстановление прервётся, откройте «Проверить перенос» и проверьте
предстоящие изменения перед нажатием «Завершить прерванный откат».
Для разных тестовых версий используйте отдельные профили ОС. Старые сборки
не читают [новую отметку о сохранении расположения панелей][migration].

## Режим стримера

Включите **Настройки → Безопасность сообщений → Режим стримера**, чтобы скрыть
имена, аватары и сообщения на экране. По умолчанию скрывается только список
чатов. В разделе «Что скрывать» можно распространить режим на открытый чат,
контакты, поиск, сведения и окна подтверждения, а также выбрать части для
личных чатов, ботов, групп и каналов. Пока режим включён, в боковой панели есть кнопка
с перечёркнутым глазом для его выключения.

Скрытые вложения и опросы не открываются, а снимок скрытого сообщения сделать нельзя.
Чтобы переслать сообщение в чат со скрытым именем, сначала выключите режим.

Режим меняет только показ. Поле ввода, поисковый запрос, текст открытой правки, сведения
об аккаунтах и скопированный текст остаются видимыми. Oblique пока не отличает
ботов от людей и не поддерживает исключения для отдельных чатов. Пункт
«Не показывать окно на записи экрана» просит об этом систему в Windows и macOS.
Проверьте запись перед эфиром.

## Параметры отправки

Над полем сообщения можно включить «Без звука» и «Без превью ссылок»
по отдельности или вместе. Первый флажок отключает звук уведомления
у получателя. Второй убирает карточку сайта, сохраняя текст ссылки.
В стенде отправка имитируется локально.

В Windows **Ctrl+Shift+Enter** отправляет одно сообщение без звука,
а **Ctrl+Shift+P** переключает показ превью. На Mac используйте Command
вместо Ctrl. [Все сочетания в чатах](docs/CHAT_KEYS.md).

В каждом чате свой выбор. До постановки в очередь он хранится только
в памяти. Если запись не удалась, флажки остаются у черновика.
В очереди кнопка «Повторить» использует исходные параметры даже после
перезапуска. Автоматической повторной отправки нет. Старые сборки
могут не открыть очередь с новыми параметрами.

В меню «Отложить» выберите 10 минут, час, сутки или неделю. Для точного
времени откройте «Дата и время…», выберите день, час и минуту в UTC
и нажмите «Применить». Допустимый срок — от минуты до 30 суток.
«Отмена» или Esc оставляет прежний выбор. Время хранится отдельно
для каждого чата. Чтобы отправить сообщение, нажмите кнопку отправки.
При ручном повторе сохраняется исходная дата. После её истечения
автоматической отправки не будет.

## Действия в личном чате

* Щёлкните правой кнопкой по обычному тексту и выберите «Переслать…».
  Найдите получателя среди загруженных личных чатов, сверьте имя и ID.
  Можно включить «Без звука». После нажатия «Переслать» закрытие окна
  не гарантирует отмену. Если подтверждение не пришло, проверьте чат получателя.
* В том же меню откройте «Снимок сообщения…». Добавьте до семи предыдущих
  обычных сообщений подряд, выберите тему, фон и отображение времени.
  Имена скрыты, но личные сведения могут остаться в тексте. Перед копированием
  изображения клиент заново проверит доступ. Сохранения на диск нет.
* В «Студии» на стенде выберите «Посмотреть изображение» у «Пейзаж.png».
  Для PNG и JPEG доступны масштабирование до 400% и перемещение мышью
  или стрелками. Если загрузка не удалась, её можно повторить.
  Поддерживаются файлы до 256 КиБ, до 2048 пикселей по каждой стороне
  и до 2 097 152 пикселей суммарно.

В режиме `--lab` чаты синтетические. Пересылка и отложенная отправка
не выходят в сеть. Реальные сценарии Telegram пока не подтверждены.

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
  способа открыть сеанс из профиля Qt. Вход через QR или телефон
  создаёт новый сеанс. Проверки транспорта здесь используют локальные ответы.
* Телефон можно ввести с начальным плюсом, пробелами, скобками и дефисами.
  Вставляйте номер одной строкой. Для кода Telegram и облачного пароля
  пробелы сохраняются. Пока клиент ждёт ответ, кнопка «Отмена» доступна
  вверху формы. В режиме `--lab` подключение отключено.
* При ошибках сети проверьте доступность соединения, IPv6 и адрес SOCKS5 в
  настройках. Для смены маршрута заблокируйте и разблокируйте Oblique.
  До подключения откройте «Настройки» → «Сеть». Сохраните прокси и
  проверьте выбранный маршрут на экране подключения.
  После тайм-аута проверьте результат операции до повтора. При ошибке прав
  используйте отдельную личную папку на локальном диске.
* Локальный проигрыватель поддерживает WAV, MP3 и FLAC в пределах
  [поддерживаемых форматов][media]. Проверяйте тип файла и
  доступность аудиоустройства. Передача медиа, звонки, Mini Apps,
  расширенное администрирование и выполнение старых плагинов остаются
  незавершёнными. [Каталог функций][parity] и
  [методика замеров][benchmarks] описывают объём предстоящих проверок.
* Сборки для разработки не подписаны владельцем. На Mac используется
  локальная подпись ad hoc без нотариального заверения. Сохраняйте проверки
  Gatekeeper, SmartScreen и антивируса включёнными. Публичного выпуска нет.

## English

[Changelog][changes] · [Reporting a security issue][disclosure] · [Contributing][contributing] · [Troubleshooting][troubleshooting]

Oblique is an independent, unofficial Telegram client in development for
Apple Silicon macOS (arm64, including M5) and Windows x64. The client is written in Rust. Authors
and maintainers are **@matveykurtov and @cocainemodel**. The UI currently uses
Russian. Use only synthetic profiles in an isolated OS account.

**Documentation for your build.** The guide links point to the `main` branch
of [Oblique on GitHub][repo]. In the package, open `BUILD.json` beside this
README. The `source` URL points to the exact commit listed in `source_commit`.
Offline, extract the archive named in `source_archive.file` from the build
artifacts. In either source tree, see `docs/PACKAGING.md` for verification
and `docs/FIRST_RUN.md` for the installer checklist. The test preset is
`qa/first-run.mawpreset`.

For a [verified development package][verify],
open Oblique without arguments. Use a new disposable OS account for each
of the following tests. An existing profile opens the unlock screen.

* **New profile.** Choose **Начать с нуля**, enter a new local passphrase of
  at least 12 characters twice and select **Создать локальный профиль**.
  Settings, empty account slots, the local player and locking work offline.
  Chat access requires authorization.
* **Import and rollback.** Start with **Открыть мастер переноса** and follow
  the [installer checklist][first-run-en] to check seven empty
  slots without a Telegram account, project credentials or a previous installation.

For the separate lab, install Git, rustup and the [native build tools][packaging]. Run
`cargo run --locked -p oblique --features lab -- --lab-wizard` from a clean
checkout. Select the first-run import button, the seven-account test profile
and the transfer button. Continuing opens slot seven and dialog 601.
The lab disables networking and uses a disposable directory. Use
[the capture harness][captures] to repeat cancel, reopen
and rollback. Use `--lab` for the chat fixture and F1–F4 to change styles.
Distribution builds reject lab flags. Standard builds run with
`cargo run --locked -p oblique`.

Telegram folders are tabs above the chat list, in the order Telegram keeps them,
but without Premium the tab with all chats is always the first. They load by
themselves and follow changes made on another device. Chats pinned in a folder
come first, and the search and the filter above the list work inside the open
folder. The ordinary wheel turns the strip, Tab reaches a tab and Enter opens
it. Chats added to a folder one by one are read at once. For the others an open
folder loads more pages of the chat list, and those of the archive only if the
folder needs them. It is made of 10,000 chats at most. A line below the tabs
says so, and also when some chats cannot be sorted yet or Telegram has not
answered about some which the folder names. An open chat stays in a folder of
unread chats until it is closed. After a refusal Oblique reads the folders at
most two more times, then a button beside the tabs does. Folders cannot be
created or edited here yet, and there are no unread counters on the tabs and no
shortcuts between them.

The address book button in the side rail lists this account's Telegram
contacts, with a search by name. The details of a private chat load this list as
well. Choosing a contact opens its chat. If the
loaded part of the list does not contain that chat, Oblique asks Telegram for
this one chat and puts it after the loaded ones. Without any messages yet, an
empty chat opens for the first one. A failure is explained on the page and
repeated only on request.

The same field finds somebody by an exact public name: `@name`, `name` or a
`t.me/name` link. Nothing typed leaves the computer until the search button is
pressed. A person or a bot can then be opened as a chat. Groups and channels are
only named, because opening them this way is not available yet. A person found
this way, or the other side of an open private chat, can be added to contacts.
The window shows the names, which can be changed. If your privacy settings hide
your phone number from this person, it offers to show the number, and this choice
is off at first. The cross in a contact's row or the Delete key removes one
contact after a confirmation, and the chat stays. An unconfirmed change is never
repeated by itself: Oblique calls the result unknown and offers to load the list
again. If the list cannot be loaded, the details of the chat can check this person.
Oblique never reads the computer's address book and keeps the contact list
in memory only. Once you ask for a person's chat, that person's ID and access key,
without the name, stay in the session file as for any loaded chat, even if you then
choose another one. Last seen times appear only in an open chat. Adding
by phone number is not available.

The line under an open chat's title shows when the person was last seen, or
the number of members. Select the title or the information button for the
description, usernames, the phone number if Telegram gives one, and counts.
Oblique asks for these once a chat stays open for a moment and again on
**Обновить**, keeps them in memory only, until a few seconds after they close,
and calls missing values unknown. Profile editing, photos and member lists are
not available.

**Новый канал** on the same page creates a private channel from a title of up to
128 characters and an optional description of up to 255. One press of
**Создать** sends one request. The confirmed channel appears in the chat list and
opens. Oblique creates no invite link and adds nobody to it. A photo, a public
name and a link can be set in another Telegram app. A refusal keeps both texts for
another attempt. Without an answer the channel may exist, so Oblique calls the
result unknown and never repeats the request by itself: reconnect and check the
chat list first. The texts stay in memory only, until you lock the profile, sign
out or change the account, which has to wait for a running request.

Choose **Все** next to search to show all, unread or pinned chats.
The query matches titles and previews in the current folder's loaded
dialogs. Use **Ещё диалоги** at the end of the list when available to
load another page. A chat which the list has not reached yet appears in it by
itself when a new message arrives there or the chat is pinned.

The composer can silence a notification and suppress a link preview
independently. Ctrl+Shift+Enter sends silently once. Ctrl+Shift+P toggles
preview suppression. Use Command on macOS. Choices stay in memory until
queued. Explicit retries keep the original choices across a restart.
Older builds may reject queued messages with these options.

**Отложить** schedules text in UTC. Choose a preset or use **Дата и время…**
to select a day, hour and minute up to 30 days ahead. **Применить** updates
the draft's schedule. Press Send separately. The context menu for ordinary direct
text opens either a recipient picker with a separate forward confirmation
or an image preview of up to eight adjacent messages. Clipboard copy
requires another access check. Select a small PNG or JPEG document to
preview it in memory. In `--lab`, delivery is simulated locally.

**Копировать ссылку на сообщение** in a supergroup, or **Копировать ссылку на
публикацию** in a channel, copies the link to a message and says whether it is
public. Hold Ctrl, or Command on macOS, to copy the link for members only.

The optional Cmd+1…9 (macOS) or Ctrl+1…9 (Windows) shortcuts follow
the displayed account order. They are local to the foreground window.
Switching waits for the current profile to save, closes its connection
and leaves the next account offline until you connect it.

Keep your existing installation and data intact. The [importer][migration]
accepts a selected version 0.7.0 test folder containing `extera.json` and
optional `exd_presets.json`, a `.mawpreset` or an `.obliquepreset`.
A portable `.mawpreset` with a pentagon or hexagon gets a visual
comparison in the preview. Oblique keeps the polygon. The 0.7.0 file
reader selects Sun. Both clients use the polygon for a locally saved set.
Check the preview before committing. Undo restores the preceding Oblique
import. Once unlocked, the wizard can export either the last imported main
set or the current appearance, including manual edits. The new v3 display file
is unencrypted. It excludes the account roster, network address, local history
and separate presets. Older builds cannot read v3. Use separate test OS users
across versions. Older readers may reject an overlay journal from this build.
61 of the 222 typed preferences have runtime bindings. If you imported
settings with an older build, check these manually. That build may have only
recorded them:

- the message tail under **Ввод и правки**
- the theme, background and time options in the snapshot window
- streamer mode under **Безопасность сообщений**
- spring motion, pausing the wallpaper in an inactive window and the light
  wallpaper mode

An export writes what is in effect now. To apply the recorded values, choose
**Откатить перенос** and open the same file again.

**Sign in manually for each new account.** Oblique does not import
existing authorizations. Account rosters, messages, media
and drafts in migration tests are generated. Never place Oblique in a real
profile or copy authorization files. To switch back, close Oblique and
use the unchanged original installation.

The [transport][transport] needs the project's own API identity
in the OS credential store under the service and entry names above. Owner
provisioning and an approved test account are required for live verification.
QR or phone login creates a new session. The local vault passphrase is
separate from Telegram two-step verification. If offline, check the network,
IPv6 and the SOCKS5 endpoint. To change the route, lock and unlock Oblique,
open Settings before connecting, save the proxy and verify the route on
the connection screen. Check the outcome before
retrying an uncertain operation. If local playback fails, check the output
device and WAV, FLAC or MP3 type. Media transfer, calls, Mini Apps, group
administration, plugin execution and device parity remain open. See
[security][security], [the feature inventory][parity]
and [benchmarks][benchmarks]. Keep OS security checks enabled.
There is no owner signature, Apple notarization or public release.

## License and attribution

[GPL-3.0-or-later](LICENSE) · [Authors](AUTHORS.md) · [LEGAL](LEGAL)
· [Third-party notices](THIRD_PARTY_NOTICES.md)
· [Reference revision][baseline] · [Design decisions][decisions]

[Лицензия стороннего кода][maw-license] включена в исходники и сборку.

The [upstream license][maw-license] ships with the source and the app.
On Windows these notices are beside `oblique.exe`. On macOS look in
`Oblique.app/Contents/Resources/Notices/`.

[repo]: https://github.com/folzy1092/Oblique
[plan]: https://github.com/folzy1092/Oblique/blob/main/PLAN.md
[scope]: https://github.com/folzy1092/Oblique/blob/main/SCOPE.tsv
[packaging]: https://github.com/folzy1092/Oblique/blob/main/docs/PACKAGING.md
[verify]: https://github.com/folzy1092/Oblique/blob/main/docs/PACKAGING.md#check-a-download-before-opening-it
[security]: https://github.com/folzy1092/Oblique/blob/main/SECURITY_REGISTER.md
[sessions]: https://github.com/folzy1092/Oblique/blob/main/docs/reviews/session-compatibility.md
[first-run]: https://github.com/folzy1092/Oblique/blob/main/docs/FIRST_RUN.md
[first-run-en]: https://github.com/folzy1092/Oblique/blob/main/docs/FIRST_RUN.md#english
[captures]: https://github.com/folzy1092/Oblique/blob/main/docs/NATIVE_CAPTURES.md
[migration]: https://github.com/folzy1092/Oblique/blob/main/crates/migration/README.md
[matrix]: https://github.com/folzy1092/Oblique/blob/main/MIGRATION_MATRIX.tsv
[media]: https://github.com/folzy1092/Oblique/blob/main/crates/media/README.md
[parity]: https://github.com/folzy1092/Oblique/blob/main/PARITY_MATRIX.tsv
[benchmarks]: https://github.com/folzy1092/Oblique/blob/main/BENCHMARKS.md
[transport]: https://github.com/folzy1092/Oblique/blob/main/crates/telegram/ADR.md
[baseline]: https://github.com/folzy1092/Oblique/blob/main/docs/BASELINE.md
[decisions]: https://github.com/folzy1092/Oblique/blob/main/DECISIONS.md
[maw-license]: https://github.com/folzy1092/MawGram/blob/005e8da85278b1840fb67e38e31a21a6d253cd76/LICENSE

[changes]: https://github.com/folzy1092/Oblique/blob/main/CHANGELOG.md
[disclosure]: https://github.com/folzy1092/Oblique/blob/main/SECURITY.md
[contributing]: https://github.com/folzy1092/Oblique/blob/main/CONTRIBUTING.md
[troubleshooting]: https://github.com/folzy1092/Oblique/blob/main/docs/TROUBLESHOOTING.md
