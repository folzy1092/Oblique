// SPDX-License-Identifier: GPL-3.0-or-later
//! The desktop around the window: notifications, the tray and the taskbar
//! (OB-NOTIFY-01). Only Windows has them in this version. Elsewhere there is
//! no `Shell`, and the program works as before.
use crate::notices::Notice;

/// What the tray and the taskbar button show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Look {
    pub unread: u32,
    /// Everything unread is in muted chats.
    pub muted: bool,
    /// Without a profile the menu can only open and quit.
    pub unlocked: bool,
    pub unseen: bool,
    pub notices: bool,
    pub streamer: bool,
    pub link: Link,
}

/// The connection of the account in use, as its worker tells about it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Link {
    /// There is none, because nobody has signed in or asked for it.
    #[default]
    Idle,
    Up,
    /// It has broken, and the worker connects again by itself.
    Broken,
    /// It has ended for good. Only the person can repair it.
    Lost,
}

/// What the person has done outside the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Signal {
    /// Started the program again.
    Come,
    /// Pressed the icon in the tray. `front` tells whether the window was in
    /// front of all others then.
    Icon {
        front: bool,
    },
    /// Asked the menu to open the window or to put it away.
    Window,
    Notices,
    Streamer,
    Quit,
    /// Pressed a notification or threw it away: its key and its version.
    Pressed(u64, u64),
    Dismissed(u64, u64),
    /// Locked or unlocked the computer itself.
    Locked(bool),
}

/// Whether the program starts together with the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Autostart {
    Off,
    On,
    /// The person has forbidden it in the system itself.
    Blocked,
}

/// Why the system shows no notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Obstacle {
    Off,
    NoShortcut,
}

pub trait Shell {
    /// The icon is in the tray, so a hidden window can be brought back.
    fn tray(&self) -> bool;
    fn show(&mut self, notice: Notice);
    fn remove(&mut self, key: u64);
    fn clear(&mut self);
    fn look(&mut self, look: &Look);
    /// Say at the icon that the program has not been closed.
    fn stays(&mut self, text: &str);
    /// Whether a second start has to wait, because this program is about to end.
    fn ending(&mut self, on: bool);
    fn signals(&mut self) -> Vec<Signal>;
    fn obstacle(&self) -> Option<Obstacle>;
    /// `None` if this copy cannot be started that way.
    fn autostart(&mut self) -> Option<Autostart>;
    /// False if the system refuses.
    fn set_autostart(&mut self, on: bool) -> bool;
}

/// The lines of the tray menu. `None` is a separator.
#[cfg(any(windows, test))]
fn menu(look: &Look) -> Vec<Option<(Signal, &'static str, bool)>> {
    let window = if look.unseen {
        "Открыть Oblique"
    } else {
        "Свернуть в трей"
    };
    let mut lines = vec![Some((Signal::Window, window, false))];
    if look.unlocked {
        let notices = if look.notices {
            "Выключить уведомления"
        } else {
            "Включить уведомления"
        };
        lines.push(Some((Signal::Notices, notices, false)));
        lines.push(Some((Signal::Streamer, "Режим стримера", look.streamer)));
    }
    lines.extend([None, Some((Signal::Quit, "Выйти", false))]);
    lines
}

#[cfg(any(windows, test))]
fn tip(look: &Look) -> String {
    let state = match look.link {
        _ if !look.unlocked => "",
        Link::Up => "",
        Link::Idle => " • не подключён к Telegram",
        Link::Broken => " • соединение восстанавливается",
        Link::Lost => " • связь с Telegram прекращена",
    };
    match look.unread {
        0 => format!("Oblique{state}"),
        unread => format!("Oblique • непрочитанных: {unread}{state}"),
    }
}

/// What to say when the close button has put the window away. `tells` is
/// whether a new message would be shown at all.
pub fn farewell(link: Link, tells: bool) -> String {
    let goes_on = match link {
        Link::Idle | Link::Lost => {
            "Программа продолжает работать в трее, но не подключена к Telegram. \
             О новых сообщениях она не сообщит, пока вы не подключитесь."
        }
        _ if tells => "Программа продолжает работать в трее и сообщит о новых сообщениях.",
        _ => "Программа продолжает работать в трее. Уведомления о новых сообщениях выключены.",
    };
    format!("{goes_on} Это можно изменить в настройках.")
}

/// `None` if the system has none or refuses it. That is no reason to stop.
#[cfg(not(windows))]
pub fn start(_: &eframe::CreationContext, _: &crate::Startup) -> Option<Box<dyn Shell>> {
    None
}

#[cfg(windows)]
pub use windows::start;

#[cfg(windows)]
mod windows {
    use super::{Autostart, Link, Look, Notice, Obstacle, Shell, Signal, menu, tip};
    use oblique_windows_shell::{self as shell, Desktop, Event, Item, Picture, Toast};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    struct Windows {
        desktop: Desktop,
        /// The file to start. The lab has none, because it needs an argument.
        program: Option<PathBuf>,
        /// Windows is not asked again for each picture of the settings.
        autostart: Option<(Instant, Autostart)>,
    }

    /// The numbers of the menu lines. The menu can stay open while the program
    /// locks itself, so the place of a line would be the wrong number.
    const LINES: [(u16, Signal); 4] = [
        (1, Signal::Window),
        (2, Signal::Notices),
        (3, Signal::Streamer),
        (4, Signal::Quit),
    ];

    pub fn start(
        window: &eframe::CreationContext,
        startup: &crate::Startup,
    ) -> Option<Box<dyn Shell>> {
        let icon = crate::icon();
        let picture = Picture {
            size: icon.width as usize,
            rgba: icon.rgba,
        };
        if !startup.lab {
            // Before the first notification. If this fails, Windows can refuse
            // to show them, which the settings then say. The rest works.
            let _ = shell::register_notifications();
        }
        let ctx = window.egui_ctx.clone();
        let wake = move || ctx.request_repaint();
        let main = shell::window_number(window);
        let desktop = Desktop::start(&shell::copy_name(&startup.root), main, picture, wake).ok()?;
        let program = std::env::current_exe().ok().filter(|_| !startup.lab);
        Some(Box::new(Windows {
            desktop,
            program,
            autostart: None,
        }))
    }

    impl Shell for Windows {
        fn tray(&self) -> bool {
            self.desktop.tray()
        }
        fn show(&mut self, notice: Notice) {
            self.desktop.show(Toast {
                key: notice.key,
                turn: notice.turn,
                title: notice.words.title,
                text: notice.words.text,
                more: notice.words.more,
                popup: notice.popup,
                sound: notice.sound,
                expires: notice.expires,
                sent: notice.date.and_then(|date| {
                    let sent = jiff::Timestamp::from_second(date.into()).ok()?;
                    Some(sent.to_string())
                }),
            });
        }
        fn remove(&mut self, key: u64) {
            self.desktop.remove(key);
        }
        fn clear(&mut self) {
            self.desktop.clear();
        }
        fn look(&mut self, look: &Look) {
            let number = |signal| LINES.iter().find(|(_, s)| *s == signal).map(|(id, _)| *id);
            let items = menu(look).into_iter().map(|line| match line {
                Some((signal, text, checked)) => Item {
                    id: number(signal).unwrap_or_default(),
                    text: text.into(),
                    checked,
                },
                None => Item {
                    id: 0,
                    text: String::new(),
                    checked: false,
                },
            });
            self.desktop.look(shell::Look {
                tip: tip(look),
                menu: items.collect(),
                unread: look.unread,
                muted: look.muted,
                cut: look.unlocked && look.link != Link::Up,
            });
        }
        fn stays(&mut self, text: &str) {
            self.desktop.balloon("Oblique не закрыт", text);
        }
        fn ending(&mut self, on: bool) {
            self.desktop.ending(on);
        }
        fn signals(&mut self) -> Vec<Signal> {
            let signal = |event| match event {
                Event::Come => Some(Signal::Come),
                Event::Close => Some(Signal::Quit),
                Event::Icon { front } => Some(Signal::Icon { front }),
                Event::Item(id) => LINES.iter().find(|(line, _)| *line == id).map(|(_, s)| *s),
                Event::Pressed(key, turn) => Some(Signal::Pressed(key, turn)),
                Event::Dismissed(key, turn) => Some(Signal::Dismissed(key, turn)),
                Event::Locked(on) => Some(Signal::Locked(on)),
            };
            self.desktop.events().filter_map(signal).collect()
        }
        fn obstacle(&self) -> Option<Obstacle> {
            match self.desktop.toasts() {
                shell::Toasts::Ready => None,
                shell::Toasts::Off => Some(Obstacle::Off),
                shell::Toasts::Unknown => Some(Obstacle::NoShortcut),
            }
        }
        fn autostart(&mut self) -> Option<Autostart> {
            let program = self.program.as_ref()?;
            let fresh = |(at, _): &(Instant, _)| at.elapsed() < Duration::from_secs(2);
            let read = || match shell::autostart(program) {
                shell::Autostart::Off => Autostart::Off,
                shell::Autostart::On => Autostart::On,
                shell::Autostart::Blocked => Autostart::Blocked,
            };
            let state = self.autostart.filter(fresh);
            let state = state.unwrap_or_else(|| (Instant::now(), read()));
            self.autostart = Some(state);
            Some(state.1)
        }
        fn set_autostart(&mut self, on: bool) -> bool {
            self.autostart = None;
            let program = self.program.as_ref();
            program.is_some_and(|program| shell::set_autostart(program, on).is_ok())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_program_can_only_be_opened_and_closed() {
        let texts = |look: &Look| {
            let lines = menu(look).into_iter().flatten();
            lines.map(|(_, text, _)| text).collect::<Vec<_>>()
        };
        let mut look = Look {
            unseen: true,
            ..Default::default()
        };
        assert_eq!(texts(&look), ["Открыть Oblique", "Выйти"]);
        look.unlocked = true;
        look.unseen = false;
        assert_eq!(
            texts(&look),
            [
                "Свернуть в трей",
                "Включить уведомления",
                "Режим стримера",
                "Выйти"
            ]
        );
        look.notices = true;
        look.streamer = true;
        assert_eq!(texts(&look)[1], "Выключить уведомления");
        let checked = |line: &Option<(_, _, bool)>| line.is_some_and(|(.., checked)| checked);
        assert_eq!(menu(&look).iter().filter(|line| checked(line)).count(), 1);
    }

    #[test]
    fn the_icon_tells_a_number_and_the_state_of_the_connection() {
        let mut look = Look::default();
        // Behind the lock nobody knows either.
        assert_eq!(tip(&look), "Oblique");
        look.unlocked = true;
        assert_eq!(tip(&look), "Oblique • не подключён к Telegram");
        look.link = Link::Up;
        assert_eq!(tip(&look), "Oblique");
        look.unread = 5;
        assert_eq!(tip(&look), "Oblique • непрочитанных: 5");
        look.link = Link::Broken;
        let broken = "Oblique • непрочитанных: 5 • соединение восстанавливается";
        assert_eq!(tip(&look), broken);
        (look.link, look.unread) = (Link::Lost, 0);
        assert_eq!(tip(&look), "Oblique • связь с Telegram прекращена");
        look.unread = u32::MAX;
        // Windows shows no more than this.
        assert!(tip(&look).encode_utf16().count() < 128);
    }

    #[test]
    fn the_farewell_promises_only_what_will_happen() {
        for (link, tells, part) in [
            (Link::Up, true, "и сообщит о новых сообщениях"),
            (Link::Broken, true, "и сообщит о новых сообщениях"),
            (Link::Up, false, "Уведомления о новых сообщениях выключены"),
            (Link::Idle, true, "не подключена к Telegram"),
            (Link::Lost, true, "не подключена к Telegram"),
        ] {
            let text = farewell(link, tells);
            assert!(text.contains(part), "{text}");
            assert!(text.encode_utf16().count() < 256);
        }
    }
}
