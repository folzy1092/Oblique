//! Only translate closed errors. Never forward paths, credentials or RPC payloads.
use oblique_telegram::{Failure, VaultError};

pub fn network(error: Failure) -> String {
    use Failure::*;
    match error {
        Schedule => "Выберите время от 1 минуты до 30 дней вперёд. Для отправки сейчас снимите отсрочку.",
        Stale => "Аккаунт или экран изменился. Повторите действие в нужном чате.",
        Busy => "Очередь запросов заполнена. Подождите немного.",
        Stopped => "Сетевое соединение остановлено.",
        Vault(VaultError::Locked) => "Сначала разблокируйте профиль.",
        Vault(VaultError::Corrupt) => "Не удалось проверить данные профиля.",
        Vault(VaultError::Unavailable) => "Хранилище профиля недоступно.",
        Credentials => "Проверьте параметры API Oblique в системном хранилище. Если видите «Повторить подключение», после исправления заблокируйте и разблокируйте профиль.",
        Input => "Проверьте введённые данные.",
        State => "Сейчас это действие недоступно.",
        Offline => "Нет связи с Telegram. Проверьте сеть.",
        Proxy => "Не удалось подключиться к прокси.",
        Timeout => "Время ожидания истекло. Проверьте результат перед повторной попыткой.",
        Slow => "Telegram отвечает слишком медленно. Повторите попытку.",
        FloodWait(seconds) => return format!("Telegram просит подождать {}. Повторите попытку позже.", pause(seconds.into())),
        InvalidCode => "Неверный код входа.",
        Expired => "Срок действия кода истёк. Запросите новый код.",
        InvalidPassword => "Неверный облачный пароль Telegram.",
        Revoked => "Telegram отклонил сеанс. Проверьте подключение перед новым входом.",
        ConflictingSession => "Telegram обнаружил одновременное использование сеанса. Закройте другие экземпляры и проверьте устройства в Telegram. Не копируйте профиль.",
        Identity => "Аккаунт уже привязан к другому месту или не совпадает с владельцем этого места. Проверьте список аккаунтов.",
        Denied => "Telegram отклонил действие.",
        Unsupported => "Клиент пока не поддерживает эту операцию или ответ Telegram.",
        UnknownPeer => "Чат недоступен. Обновите список чатов.",
        Changed => "Сообщение изменилось или недоступно. Обновите чат.",
        Protocol => "Не удалось проверить ответ Telegram.",
        Unconfirmed => "Подтверждение не получено. Проверьте результат в чате.",
        Partly(_) => "Действие выполнено не полностью. Проверьте результат в чате.",
        LoginUnconfirmed => "Вход отменён в Oblique. Telegram мог создать сеанс. Проверьте «Устройства» в Telegram.",
        Pending => "Перед выходом проверьте сообщения, ожидающие отправки.",
        Server => "Telegram не смог выполнить запрос.",
    }.into()
}

/// Seconds as long as they can be counted along, then rounded up.
pub fn pause(seconds: u64) -> String {
    if seconds < 120 {
        return format!("{seconds} с");
    }
    let minutes = seconds.div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} мин"),
        (hours, 0) => format!("{hours} ч"),
        (hours, minutes) => format!("{hours} ч {minutes} мин"),
    }
}

pub fn storage(error: oblique_store::Error) -> String {
    use oblique_store::Error::*;
    match error {
        Unavailable => "Профиль занят или недоступен. Проверьте права на личную папку.",
        Corrupt => "Профиль повреждён или его версия не поддерживается. Сохраните исходные файлы.",
        Locked => "Неверная локальная фраза или данные профиля изменены.",
        Invalid => "Проверьте размер записи и номер аккаунта.",
        Credentials => "Параметры API Oblique недоступны в системном хранилище.",
    }
    .into()
}

pub fn migration(error: oblique_migration::Error) -> String {
    use oblique_migration::Error::*;
    match error {
        UnsupportedSource => "Выберите папку tdata с extera.json или файл настроек.",
        UnsupportedSchema => "Выберите extera.json версии 0.7.0, пресет .mawpreset v1 или файл Oblique v1, v2 или v3.",
        UnsafePath => "Выберите отдельную локальную папку без ссылок и точек повторной обработки.",
        Missing => "Папка или файл не найден. Выберите папку tdata с extera.json или экспортированный пресет.",
        Permission => "Проверьте доступ к исходным файлам и права на личную папку Oblique.",
        Busy => "Файл занят. Полностью закройте прежний клиент и повторите попытку.",
        TooLarge => "Файл превышает допустимый размер или слишком сложен для импорта.",
        Malformed => "Файл настроек повреждён. Сохраните оригинал и экспортируйте пресет заново.",
        InvalidSetting => "Один из параметров имеет неверный тип или значение.",
        NoSettings => "Совместимые настройки не найдены.",
        JournalDestination => "Выберите обычную папку вне журнала восстановления Oblique.",
        ExportExists => "Выберите новое имя. Существующий файл сохранён.",
        Checksum => "Контрольная сумма файла настроек не совпадает.",
        SourceChanged => "Исходные файлы изменились. Откройте их заново и проверьте список.",
        InvalidRoster => "В списке аккаунтов есть пропуски, повторы или недопустимые номера.",
        ProfileConflict => "Папка назначения принадлежит другому профилю.",
        NoSpace => "Недостаточно места для безопасной записи.",
        Cancelled => "Перенос отменён до записи.",
        CorruptJournal => "Журнал восстановления повреждён или несовместим. Сохраните его для проверки.",
        StorageLimit => "Для этой операции в журнале переноса нет места. Сохранённые данные не изменились. Не удаляйте файлы журнала.",
        CheckAfterRestart => "Запись могла завершиться. Перезапустите Oblique и проверьте результат перед повторной попыткой.",
        Io => "Не удалось выполнить файловую операцию. Проверьте расположение и права доступа.",
    }.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_pauses_are_told_in_hours_and_minutes() {
        for (seconds, text) in [
            (1, "1 с"),
            (119, "119 с"),
            (120, "2 мин"),
            (121, "3 мин"),
            (3600, "1 ч"),
            (3601, "1 ч 1 мин"),
            (43_200, "12 ч"),
        ] {
            assert_eq!(pause(seconds), text);
        }
        assert!(network(Failure::FloodWait(43_200)).contains(" 12 ч. "));
    }

    #[test]
    fn uncertain_results_require_verification_before_retry() {
        assert!(network(Failure::Timeout).contains("Проверьте результат"));
        assert!(network(Failure::FloodWait(317)).contains("6 мин"));
        assert!(migration(oblique_migration::Error::CheckAfterRestart).contains("Перезапустите"));
        assert!(storage(oblique_store::Error::Locked).contains("локальная"));
    }
}
