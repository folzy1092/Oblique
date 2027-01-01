# История изменений Oblique

## 0.1.0-alpha.1 · в разработке

[Изменения в коде от 420896d до 9adfed4](https://github.com/folzy1092/Oblique/compare/420896dcdb4754716bfe866a1ee0349b1c1e90b1...9adfed4323114cefa5ba8f44c6c33426e2f7b043) · [Ограничения](SECURITY.md) · [Как проверить](docs/FIRST_RUN.md)

Публичного выпуска нет. По номеру альфа-версии нельзя определить ревизию.
Полный хеш содержится в `BUILD.json`. Для каждой сборки используйте отдельную
тестовую учётную запись ОС. Оставьте MawGram и его профиль без изменений.

### Перенос настроек

* При создании профиля можно выбрать любое количество пустых мест от 1 до
  100, изменить их порядок и указать стартовый номер. Быстрый выбор семи
  мест остался доступен.
* При загрузке сохранённого набора отчёт отдельно показывает, сколько
  настроек осталось от основного набора и сколько записей хранится во
  всей коллекции.
* Мастер показывает последствия импорта и отката. Повторный импорт после
  прерывания связывается с предыдущей записью журнала. Повторный откат
  недоступен до завершения восстановления.
* Файл `.obliquepreset` v3 сохраняет текущее оформление с ручными правками.
  Набор из журнала экспортируется отдельно. Состав виден до записи.
  Обе выгрузки не зашифрованы.
* Для файлов `.mawpreset` с пятиугольным или шестиугольным аватаром видно
  отличие от результата старой программы. Сохранённые локальные наборы
  используют другой путь и сохраняют обе формы.
* Действующие авторизации, список аккаунтов, активный аккаунт, локальные
  чаты и черновики из MawGram не импортируются. [Причина и границы проверки](docs/reviews/session-compatibility.md).

### Сеть

* После разблокировки и смены аккаунта Oblique подключается сам, если есть
  запись сеанса. Попытку видно и можно остановить. После «Отключиться от
  сети» он ждёт вас. К переносу настроек ведёт кнопка, которая сначала
  закрывает подключение.
* После ошибки ответа Telegram или хранилища Oblique пробует ещё четыре
  раза с растущими паузами. Раньше соединение оставалось закрытым.
* Потеря связи больше не закрывает чаты. Сообщения, тексты, ответы и место
  в переписке остаются на экране, а строка у списка чатов показывает, что
  Oblique восстанавливает соединение. Отправлять и менять в это время ничего
  нельзя, и позже само ничего не отправится. После возвращения список
  и открытые чаты обновляются на месте, а место пропущенных сообщений
  отмечено, пока они не загружены.
* Сообщения с таймером исчезают вовремя без связи с Telegram и после сна
  компьютера.
* Если во время правки сообщение изменилось или удалено, Oblique говорит, что
  начатая правка не сохранилась. Раньше она пропадала молча.
* Раньше после сохранения нового прокси повторная попытка подключения могла
  использовать старый маршрут. Теперь настройки сети доступны для изменения
  без подключения. Для смены маршрута отключитесь от сети и закройте подключение.
  Изменения адреса нужно сохранить или отменить. Выбранный способ
  подключения виден на экране входа.

### Чаты и интерфейс

* Добавлены фильтры по непрочитанным и закреплённым среди загруженных
  диалогов. При прокрутке обновление закреплений и непрочитанных оставляет
  верхний видимый чат на месте, если он сохранился в списке.
* Сообщение отправляет Enter, а Shift+Enter начинает новую строку. В «Ввод
  и правки» можно вернуть отправку по Ctrl+Enter. Существующие профили
  сохраняют Ctrl+Enter, пока вы не измените выбор. Следующее сообщение можно
  отправлять, пока предыдущее ещё готовится.
* Щелчок по чату ставит курсор в поле сообщения. На экране блокировки курсор
  стоит в поле фразы, а Enter открывает профиль.
* Профиль может блокироваться сам после 1 минуты, 5 минут, 1 часа или
  5 часов без действий. По умолчанию это выключено, потому что без
  разблокировки Oblique не подключён и не получает сообщения. Ответ, время
  и другие параметры черновиков остаются после любой блокировки.
* Более ранние сообщения загружаются при прокрутке вверх. Кнопка
  «Предыдущие сообщения» осталась для клавиатуры и повтора после ошибки.
* При прокрутке вверх текст движется ровно за колесом мыши. Раньше он прыгал
  вниз, когда сверху появлялось длинное сообщение.
* Фотография занимает в чате своё место с верными пропорциями и показывает
  размытый предпросмотр. Затем загружается сама фотография, если она на экране,
  из любого центра данных Telegram. Автоматическую загрузку можно отключить
  в настройках, тогда фотография загрузится по щелчку.
* Щелчок по загруженной фотографии открывает её поверх чатов. Если окну нужно
  больше точек, чем чату, загружается файл крупнее. Закрывают фотографию Esc,
  кнопка «Закрыть» и щелчок рядом.
* В списке чатов, в сведениях о чате и в контактах вместо букв видны фотографии
  людей, групп и каналов. В группах рядом с сообщениями стоит фотография автора.
* Галочки у своих сообщений и в списке чатов показывают, получил ли сообщение
  Telegram и прочитал ли его собеседник.
* В сообщениях работают ссылки и видно оформление: жирный текст, курсив,
  код, цитаты и спойлеры. Если за словами скрыт другой адрес, Oblique сначала
  покажет его и спросит. Открываются только сайты и почта.
* Ответ показывает имя и строку сообщения, на которое ответили, или цитату
  из него. По щелчку Oblique покажет само сообщение. У пересланного сообщения
  видно, от кого оно.
* Круглая кнопка в углу чата возвращает к ответу, от которого вы перешли,
  а потом ведёт к новым сообщениям и в конец.
* Если собеседник запретил копировать сообщения, Oblique узнаёт об этом сразу
  после открытия чата.
* Готова запись на диск для сохранения любых файлов из сообщений. В самом
  приложении пока ничего не изменилось: сохранить можно только небольшой
  текстовый файл.
* В списке чатов видно время последнего сообщения, а в группах и имя автора.
* «Поиск по сообщениям» находит слова во всех чатах аккаунта, а не только
  в загруженных. Результат открывает чат на найденном сообщении. Запрос уходит
  в Telegram только по Enter или кнопке «Найти». Потеря связи не стирает
  ни запрос, ни найденное в чатах списка.
* На вкладках папок видно число непрочитанных чатов. Если у всех этих
  чатов отключены уведомления, вместо цветного фона у числа контур. Можно считать только чаты с уведомлениями.
* Вкладку «Все чаты» можно скрыть.
* Ctrl+Shift+↓ и Ctrl+Shift+↑ открывают следующую и предыдущую папку.
* Над полем ввода видно, на какое сообщение вы отвечаете. Раньше там был
  только его номер.
* Своё сообщение со ссылкой теперь можно изменить, а сообщение с оформлением
  переслать и удалить.
* Переслать можно сообщение любого вида, а не только текст из личного чата:
  фотографию, видео, файл, голосовое сообщение, стикер, опрос или целый альбом.
  Получателем может быть человек, бот, группа, канал или «Избранное», которое
  стоит в списке первым. Чат, куда такое не отправить, показан серым с причиной.
* При пересылке можно скрыть имя отправителя и подпись. Получателя можно выбрать
  стрелками и Enter, а Ctrl+Enter (на Mac Command+Enter) пересылает.
* Только что отправленный текст можно сразу переслать.
* Двойной щелчок по имени получателя больше не пересылает сообщение и не
  закрывает окно. Список и вопрос начинают отвечать через полсекунды, а строки
  над полем ввода через полсекунды после любого окна.
* Подтверждённая пересылка больше не отменяется, если вперёд вышла другая
  программа или не удалось что-то другое. Если сообщение или получатель
  изменились или соединение прервалось, Oblique говорит, почему закрыл окно.
  Скрытый режимом стримера текст переслать нельзя.
* Из альбома уходят загруженные части. Вопрос говорит, если это может быть
  не весь альбом. Если одну из них переслать нельзя, Oblique называет её
  и причину.
* Двойной щелчок по «Отменить повтор» убирает одну строку, а не две.
* После неудачной пересылки видно, ушло ли сообщение. Если ничего не
  переслано, Oblique называет причину и оставляет окно открытым для новой
  попытки. Раньше он почти всегда просил проверить чат получателя.
* Если Telegram не подтвердил пересылку, она ждёт строкой над полем ввода
  в чате получателя, даже после перезапуска. Этот чат сам появится в списке.
  «Повторить» отправляет только то, на что нет подтверждения. Само ничего
  не повторяется. Пока такая строка есть, старая сборка не откроет очередь
  сообщений этого аккаунта.
* Теперь можно переслать ответ на другое сообщение, переслать текст боту
  и в чат с таймером удаления или с запретом копирования. Раньше Oblique
  отказывал уже после подтверждения. Из личного чата с таймером и из любого
  чата с запретом копирования пересылать по-прежнему нельзя. В группах и каналах
  решает только таймер самого сообщения.
* В личном чате можно ответить с цитатой: выделите часть сообщения мышью и
  выберите «Ответить с цитатой» в меню правой кнопки. Если сообщение
  изменилось или удалено, ответ не уходит и не превращается в обычный. Пока
  такой ответ ждёт повтора, старая сборка не откроет очередь сообщений этого
  аккаунта.
* Удалить можно любое сообщение, на которое у вас есть право, и не только
  у себя. Вопрос говорит, у кого оно исчезнет, а флажок выбирает, удалять ли
  его у собеседника или у участников группы. Раньше удалялись только свои тексты
  и только из своей истории.
* Чат сразу открывается на последнем сообщении. Раньше окно несколько кадров
  подстраивалось под высоту строк.
* По желанию можно включить переключение мест в сохранённом порядке
  через Cmd+1…9 на Mac или Ctrl+1…9 на Windows.
* Группировка сообщений учитывает интервалы. В «Ввод и правки» можно убрать
  уголки сообщений. Аватары в одном окне используют общий таймер.
* Поиск по диалогам реже создаёт копии строк. Индекс высот сохраняет позицию
  при добавлении сообщений и изменении ширины. [Замеры и ограничения](BENCHMARKS.md#chat-row-heights-and-scroll-anchors).

### Пакеты

* Цели сборки — Windows x64 и macOS Apple Silicon arm64.
  Проверки запуска запрашивают штатное закрытие окна и повторный запуск.
  В комплект уведомлений Windows добавлена лицензия ANGLE.
* На Mac нет Developer ID и нотариального заверения, на Windows нет
  Authenticode. До выпуска остаются проверки на устройствах, сравнение с
  MawGram, разрешения на распространение и проверка работы с Telegram.

## English

The 0.1.0-alpha.1 development builds add ordered empty
account slots, optional switching shortcuts, current appearance exports,
interrupted undo recovery, source-specific avatar previews and filters for
loaded chats. Saved-set reports separate retained main settings from
collection entries. The builds improve dialog search and the measured row index.
Enter sends in new profiles and Shift+Enter starts a line. Existing profiles
keep Ctrl+Enter until the choice is changed under **Ввод и правки**.
The next message can be sent while the one before is still being prepared.
Any message can be deleted if you have the right to, also for the other side.
The question says who loses it.
A click on a chat puts the cursor into the message field, and Enter unlocks.
Older messages load while scrolling up, and tall rows no longer push the text away.
An answer shows the name and a line of the message it answers, or the quoted part.
A click there shows the message itself. A forwarded message says from whom it is.
The line above the message field names the answered message instead of its number.
A message of any kind can be forwarded to people, bots, groups, channels and Saved
Messages, which stand first. Of an album the loaded parts go, and the question says if
there may be more. Chats which cannot take it are grey and say why.
A forward can leave out the name of the sender and the caption. The arrows and Enter
choose the chat, and Ctrl+Enter or Command+Enter forwards.
A double click on a recipient no longer forwards at once, and one on "Отменить повтор"
takes only one line away. A click which closes a window does not reach these lines.
Another program in front or the failure of something else no longer stops a confirmed
forward. If the message or the recipient changes or the connection breaks, Oblique says
why it has closed the question.
A text which streamer mode hides cannot be forwarded.
A forward which has certainly not left says so with the reason and can be tried again.
If Telegram has not confirmed a forward, it waits as a line above the message field
of the other chat, even after a restart, and the list shows this chat. Only you can
repeat it. While there is such a line, an older build cannot open the queue of messages
of this account.
In a private chat you can answer with a quote: mark a part of a message and choose
"Ответить с цитатой" in its menu. If the message has changed or is gone, the answer
does not go out and does not turn into an ordinary one. While such an answer waits for
a repetition, an older build cannot open the queue of messages of this account.
An answer to another message can be forwarded as well. A text can also go to a bot
and into a chat with an auto-delete timer or closed for copying. Nothing goes out of a
private chat with such a timer or a chat closed for copying. In groups and channels only
the timer of the message itself counts.
The profile can lock itself after 1 minute to 5 hours without input. This is
off by default, because a locked Oblique is not connected and gets no messages.
Drafts keep their replies, times and other choices over a lock.
**Поиск по сообщениям** finds words in all chats of the account, not only in
the loaded ones, and opens the chat at the message. The words go to Telegram only
on Enter or with the button. A lost connection erases neither them nor the results
in the listed chats.
The folder tabs show how many of their chats are unread.
The [benchmarks](BENCHMARKS.md) include regressions and device limitations.

Oblique connects by itself after unlocking and after a switch of the account
if there is a stored session. The attempt is visible and can be stopped.
The way to the settings import closes the connection first.
After an unverified answer or a storage error it tries four more times with
growing pauses.

Go offline and close the connection in Settings to change the route. Proxy
edits block the connection action until saved or cancelled. This prevents
a retry from using a different route than the one shown in settings.

Use the source revision to distinguish packages with identical version
numbers. Older readers can reject v3 exports and newer journal metadata.
Use separate test OS users. The [migration boundary](crates/migration/README.md)
excludes legacy sign-ins and account contents. Windows x64 and Apple Silicon
packages are development builds without publisher signatures. There is
no public release.
