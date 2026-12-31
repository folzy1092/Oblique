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
}

/// What the person has done outside the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Signal {
    /// Started the program again.
    Come,
    /// Pressed the icon in the tray.
    Icon,
    /// Asked the menu to open the window or to put it away.
    Window,
    Notices,
    Streamer,
    Quit,
    /// Pressed a notification or threw it away.
    Pressed(u64),
    Dismissed(u64),
}

pub trait Shell {
    /// The icon is in the tray, so a hidden window can be brought back.
    fn tray(&self) -> bool;
    fn show(&mut self, notice: Notice);
    fn remove(&mut self, key: u64);
    fn clear(&mut self);
    fn look(&mut self, look: &Look);
    /// Say at the icon that the program has not been closed.
    fn stays(&mut self);
    fn signals(&mut self) -> Vec<Signal>;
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
    match look.unread {
        0 => "Oblique".into(),
        unread => format!("Oblique • непрочитанных: {unread}"),
    }
}

/// `None` if the system has none or refuses it. That is no reason to stop.
#[cfg(not(windows))]
pub fn start(_: &eframe::CreationContext, _: &std::path::Path) -> Option<Box<dyn Shell>> {
    None
}

#[cfg(windows)]
pub use windows::start;

#[cfg(windows)]
mod windows {
    use super::{Look, Notice, Shell, Signal, menu, tip};
    use oblique_windows_shell::{self as shell, Desktop, Event, Item, Picture, Toast};

    struct Windows(Desktop);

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
        root: &std::path::Path,
    ) -> Option<Box<dyn Shell>> {
        let icon = crate::icon();
        let picture = Picture {
            size: icon.width as usize,
            rgba: icon.rgba,
        };
        let ctx = window.egui_ctx.clone();
        let wake = move || ctx.request_repaint();
        let main = shell::window_number(window);
        let desktop = Desktop::start(&shell::copy_name(root), main, picture, wake).ok()?;
        Some(Box::new(Windows(desktop)))
    }

    impl Shell for Windows {
        fn tray(&self) -> bool {
            self.0.tray()
        }
        fn show(&mut self, notice: Notice) {
            self.0.show(Toast {
                key: notice.key,
                title: notice.words.title,
                text: notice.words.text,
                more: notice.words.more,
                popup: notice.popup,
                sound: notice.sound,
            });
        }
        fn remove(&mut self, key: u64) {
            self.0.remove(key);
        }
        fn clear(&mut self) {
            self.0.clear();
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
            self.0.look(shell::Look {
                tip: tip(look),
                menu: items.collect(),
                unread: look.unread,
                muted: look.muted,
            });
        }
        fn stays(&mut self) {
            let text = "Программа продолжает работать в трее и сообщит о новых сообщениях. \
                        Это можно изменить в настройках.";
            self.0.balloon("Oblique не закрыт", text);
        }
        fn signals(&mut self) -> Vec<Signal> {
            let signal = |event| match event {
                Event::Come => Some(Signal::Come),
                Event::Close => Some(Signal::Quit),
                Event::Icon => Some(Signal::Icon),
                Event::Item(id) => LINES.iter().find(|(line, _)| *line == id).map(|(_, s)| *s),
                Event::Pressed(key) => Some(Signal::Pressed(key)),
                Event::Dismissed(key) => Some(Signal::Dismissed(key)),
            };
            self.0.events().filter_map(signal).collect()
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
    fn the_icon_tells_only_a_number() {
        let mut look = Look::default();
        assert_eq!(tip(&look), "Oblique");
        look.unread = 5;
        assert_eq!(tip(&look), "Oblique • непрочитанных: 5");
    }
}
