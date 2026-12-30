// SPDX-License-Identifier: GPL-3.0-or-later
//! Built-in Unicode characters only. No account data or custom emoji documents.
pub(super) type Entry = (&'static str, &'static str, &'static str);

pub(super) const GROUPS: &[(&str, &[Entry])] = &[
    (
        "Лица",
        &[
            ("😀", "Улыбка", "smile happy радость"),
            ("😂", "Слёзы радости", "joy laugh lol смех"),
            ("😅", "Облегчение", "sweat smile"),
            ("😉", "Подмигивание", "wink"),
            ("😊", "Смущение", "blush smile"),
            ("😍", "Влюблённость", "heart eyes love любовь"),
            ("😘", "Поцелуй", "kiss"),
            ("😎", "В очках", "cool sunglasses"),
            ("🤔", "Задумчивость", "thinking думаю"),
            ("😴", "Сон", "sleep tired спать"),
            ("😭", "Плач", "cry sad грусть слезы"),
            ("😡", "Злость", "angry rage"),
            ("😇", "Ангел", "angel"),
            ("😱", "Испуг", "scream scared"),
            ("😋", "Вкусно", "yum"),
            ("😳", "Удивление", "flushed surprised"),
            ("🙃", "Вверх ногами", "upside down"),
            ("🤗", "Объятия", "hug"),
        ],
    ),
    (
        "Жесты",
        &[
            ("👋", "Привет", "wave hello пока рука"),
            ("👍", "Палец вверх", "thumbs up like лайк да"),
            ("👎", "Палец вниз", "thumbs down dislike нет"),
            ("👌", "Отлично", "ok окей"),
            ("👏", "Аплодисменты", "clap браво"),
            ("🙏", "Спасибо", "pray thanks пожалуйста"),
            ("🙌", "Ура", "raised hands"),
            ("💪", "Сила", "muscle strong"),
            ("✌️", "Победа", "victory peace мир"),
            ("👊", "Кулак", "fist"),
            ("👀", "Глаза", "eyes смотреть"),
            ("💅", "Маникюр", "nails"),
        ],
    ),
    (
        "Природа",
        &[
            ("🐱", "Кот", "cat kitten кошка"),
            ("🐶", "Собака", "dog puppy пёс щенок"),
            ("🐼", "Панда", "panda"),
            ("🐰", "Кролик", "rabbit bunny заяц"),
            ("🐻", "Медведь", "bear"),
            ("🐧", "Пингвин", "penguin"),
            ("🐝", "Пчела", "bee"),
            ("🐳", "Кит", "whale"),
            ("🌷", "Тюльпан", "flower tulip цветок"),
            ("🌹", "Роза", "rose flower цветок"),
            ("🌻", "Подсолнух", "sunflower цветок"),
            ("🌲", "Ель", "tree дерево лес"),
            ("☀️", "Солнце", "sun"),
            ("🌙", "Луна", "moon ночь"),
            ("🌈", "Радуга", "rainbow"),
            ("❄️", "Снежинка", "snow зима"),
            ("🌊", "Волна", "wave море"),
            ("⚡", "Молния", "lightning"),
        ],
    ),
    (
        "Еда и напитки",
        &[
            ("🍎", "Яблоко", "apple"),
            ("🍓", "Клубника", "strawberry"),
            ("🍉", "Арбуз", "watermelon"),
            ("🍒", "Вишня", "cherry"),
            ("🍕", "Пицца", "pizza"),
            ("🍔", "Бургер", "burger"),
            ("🍣", "Суши", "sushi"),
            ("🍦", "Мороженое", "ice cream"),
            ("🍫", "Шоколад", "chocolate"),
            ("🎂", "Торт", "cake birthday день рождения"),
            ("☕", "Кофе", "coffee"),
            ("🍵", "Чай", "tea"),
        ],
    ),
    (
        "Занятия и поездки",
        &[
            ("⚽", "Футбол", "football soccer мяч спорт"),
            ("🏀", "Баскетбол", "basketball мяч спорт"),
            ("🏆", "Кубок", "trophy победа"),
            ("🎮", "Видеоигры", "game play"),
            ("🎨", "Рисование", "art paint"),
            ("🎧", "Наушники", "headphones music музыка"),
            ("📷", "Фотоаппарат", "camera photo"),
            ("📚", "Книги", "books"),
            ("🚗", "Машина", "car автомобиль"),
            ("🚲", "Велосипед", "bike"),
            ("✈️", "Самолёт", "plane flight"),
            ("🚀", "Ракета", "rocket космос"),
        ],
    ),
    (
        "Символы",
        &[
            ("❤️", "Красное сердце", "red heart love любовь"),
            ("💛", "Жёлтое сердце", "yellow heart"),
            ("💚", "Зелёное сердце", "green heart"),
            ("💙", "Синее сердце", "blue heart"),
            ("💜", "Фиолетовое сердце", "purple heart"),
            ("💔", "Разбитое сердце", "broken heart"),
            ("🔥", "Огонь", "fire hot"),
            ("⭐", "Звезда", "star"),
            ("✨", "Искры", "sparkles блеск"),
            ("🎉", "Праздник", "party поздравляю"),
            ("🎁", "Подарок", "gift present"),
            ("💯", "Сто процентов", "hundred 100"),
            ("✅", "Готово", "check done галочка"),
            ("❌", "Крестик", "cross no отмена"),
            ("❓", "Вопрос", "question"),
            ("❗", "Восклицание", "exclamation"),
            ("💡", "Идея", "idea light bulb"),
            ("💬", "Сообщение", "chat message"),
        ],
    ),
];

pub(super) fn matches(group: usize, query: &str) -> Vec<Entry> {
    let query = query.trim().to_lowercase().replace('ё', "е");
    if query.is_empty() {
        return GROUPS[group].1.to_vec();
    }
    GROUPS
        .iter()
        .flat_map(|(_, entries)| entries.iter().copied())
        .filter(|(emoji, label, aliases)| {
            let label = label.to_lowercase().replace('ё', "е");
            query
                .split_whitespace()
                .all(|word| emoji.contains(word) || aliases.contains(word) || label.contains(word))
        })
        .collect()
}
