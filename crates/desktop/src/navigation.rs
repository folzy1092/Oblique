// SPDX-License-Identifier: GPL-3.0-or-later
//! Compatible subset of MawGram 0.7.0 maw_side_rail and window_filters_menu.
//! Keep the two configured lists intact even when actions are temporarily hidden.
use eframe::egui::Ui;
use oblique_migration::Preferences;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize, Debug)]
pub enum Item {
    Chats,
    Contacts,
    Archive,
    Search,
    Player,
    Night,
    Settings,
}

impl Item {
    pub fn title(self) -> &'static str {
        match self {
            Self::Chats => "Чаты",
            Self::Contacts => "Контакты",
            Self::Archive => "Архив",
            Self::Search => "Поиск диалога",
            Self::Player => "Локальный плеер",
            Self::Night => "Ночной режим",
            Self::Settings => "Настройки",
        }
    }
}

type Items = [Option<Item>; 7];

/// Older settings hold one shortcut less. Accept them, but nothing longer.
fn items<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Items, D::Error> {
    let saved = Vec::<Option<Item>>::deserialize(input)?;
    let mut result: Items = [None; 7];
    if saved.len() > result.len() {
        return Err(serde::de::Error::invalid_length(
            saved.len(),
            &"7 shortcuts",
        ));
    }
    result[..saved.len()].copy_from_slice(&saved);
    Ok(result)
}

fn ordered(items: impl IntoIterator<Item = Item>) -> Items {
    let mut result = [None; 7];
    let mut next = 0;
    for item in items {
        if !result.contains(&Some(item)) {
            result[next] = Some(item);
            next += 1;
        }
    }
    result
}

fn compatible(set: &Preferences, bottom: bool) -> Items {
    ordered(set.rail_items(bottom).filter_map(|key| {
        Some(match key {
            "chats" => Item::Chats,
            "contacts" => Item::Contacts,
            "archive" => Item::Archive,
            "search" => Item::Search,
            "settings" => Item::Settings,
            "night" => Item::Night,
            _ => return None,
        })
    }))
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
enum Placement {
    #[default]
    Top,
    Bottom,
    Hidden,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Navigation {
    #[serde(deserialize_with = "items")]
    main: Items,
    #[serde(deserialize_with = "items")]
    bottom: Items,
    placement: Placement,
    toggle: bool,
    hide_archive: bool,
}

impl Default for Navigation {
    fn default() -> Self {
        Self {
            main: ordered([Item::Chats, Item::Contacts, Item::Archive, Item::Player]),
            bottom: ordered([Item::Settings]),
            placement: Placement::Top,
            toggle: false,
            hide_archive: false,
        }
    }
}

impl Navigation {
    pub fn from_legacy(set: &Preferences) -> Self {
        let mut result = Self::default();
        result.read(set, false);
        result
    }

    pub fn read(&mut self, set: &Preferences, sparse: bool) {
        let has = |key| !sparse || set.contains_explicit(key);
        if has("maw_rail_items") {
            self.main = compatible(set, false);
        }
        if has("maw_rail_bottom_items") {
            self.bottom = compatible(set, true);
        }
        if has("maw_rail_nav_pos") {
            self.placement = match set.integer("maw_rail_nav_pos") {
                Some(1) => Placement::Bottom,
                Some(2) => Placement::Hidden,
                _ => Placement::Top,
            };
        }
        if has("maw_rail_show_theme") {
            self.toggle = set.bool("maw_rail_show_theme").unwrap_or(false);
        }
        // MawGram toggles Session.archiveInMainMenu. The old hide_archive
        // field does not represent the user's current choice.
    }

    /// Preserve dormant shortcuts from the last imported lists, while reordering
    /// the actual actions. A fallback button is never a user's saved shortcut.
    /// `legacy` tells that MawGram's default lists were in use before, so an
    /// absent list still names shortcuts that have no button here.
    pub fn write(
        self,
        out: &mut Preferences,
        legacy: bool,
    ) -> Result<(bool, Option<u8>), oblique_migration::Error> {
        out.set_number(
            "maw_rail_nav_pos",
            match self.placement {
                Placement::Top => 0,
                Placement::Bottom => 1,
                Placement::Hidden => 2,
            },
        )?;
        out.set_switch("maw_rail_show_theme", self.toggle)?;
        // Settings saved before the contact page never list it. Its shortcut in
        // the original list then still has to survive as an unknown one.
        let contacts = self.lists_contacts();
        let mut player = self
            .main
            .iter()
            .position(|item| *item == Some(Item::Player));
        for (bottom, list) in [(false, self.main), (true, self.bottom)] {
            let mut live = list.into_iter().flatten().filter_map(|item| match item {
                Item::Chats => Some("chats"),
                Item::Contacts => Some("contacts"),
                Item::Search => Some("search"),
                Item::Archive => Some("archive"),
                Item::Settings => Some("settings"),
                Item::Night => Some("night"),
                Item::Player => None,
            });
            let mut result = Vec::new();
            let key = if bottom {
                "maw_rail_bottom_items"
            } else {
                "maw_rail_items"
            };
            if legacy || out.contains_explicit(key) {
                for item in out.rail_items(bottom) {
                    match item {
                        "plugins" => result.push("plugins"),
                        "contacts" if !contacts => result.push("contacts"),
                        "calls" => result.push("calls"),
                        "saved" => result.push("saved"),
                        _ => result.extend(live.next()),
                    }
                }
            }
            result.extend(live);
            out.set_rail(bottom, &result)?;
            // The player is counted among the buttons a reader will draw, and
            // it will draw the contacts even where these settings do not.
            if let Some(player) = &mut player
                && !contacts
                && !bottom
                && let Some(at) = result.iter().position(|item| *item == "contacts")
            {
                let drawn = |item: &&&str| !matches!(**item, "plugins" | "calls" | "saved");
                *player += usize::from(result[..at].iter().filter(drawn).count() < *player);
            }
        }
        Ok((self.hide_archive, player.map(|n| n as u8)))
    }

    pub fn apply_display(&mut self, extra: oblique_migration::Display) {
        self.hide_archive = extra.hide_archive;
        if let Some(index) = extra.player_index {
            // The migration layer bounds this to the active shortcuts.
            let index = usize::from(index);
            if index < self.main.len() && !self.main.contains(&Some(Item::Player)) {
                self.main[index..].rotate_right(1);
                self.main[index] = Some(Item::Player);
            }
        }
    }

    pub fn lists_contacts(&self) -> bool {
        [&self.main, &self.bottom]
            .iter()
            .any(|list| list.contains(&Some(Item::Contacts)))
    }

    pub fn forget_contacts(&mut self) {
        for list in [&mut self.main, &mut self.bottom] {
            let rest = list.iter().flatten().copied();
            *list = ordered(rest.filter(|item| *item != Item::Contacts));
        }
    }

    pub fn visible(self) -> (Items, Items) {
        let main = if self.placement == Placement::Hidden {
            [None; 7]
        } else {
            self.main
        };
        // window_filters_menu.cpp draws the theme button below all others. One
        // button for the same action is enough, so a shortcut to it moves there.
        let include = |i: &Item| match i {
            Item::Archive => !self.hide_archive,
            Item::Night => !self.toggle,
            _ => true,
        };
        let top = if self.placement == Placement::Top {
            ordered(main.into_iter().flatten().filter(include))
        } else {
            [None; 7]
        };
        let lower = (self.placement == Placement::Bottom).then_some(main);
        let bottom = ordered(
            lower
                .into_iter()
                .flatten()
                .flatten()
                .chain(self.bottom.into_iter().flatten())
                // Keep essential actions reachable with disabled or unsupported shortcuts.
                .chain([
                    Item::Chats,
                    Item::Contacts,
                    Item::Archive,
                    Item::Player,
                    Item::Settings,
                ])
                .filter(include)
                .filter(|item| !top.contains(&Some(*item)))
                .chain(self.toggle.then_some(Item::Night)),
        );
        (top, bottom)
    }

    pub fn edit(&mut self, ui: &mut Ui) -> bool {
        let old = *self;
        ui.collapsing("Боковая панель", |ui| {
            ui.horizontal_wrapped(|ui| {
                for (position, label) in [(Placement::Top, "Сверху"),(Placement::Bottom, "Снизу"),(Placement::Hidden, "Скрыть группу")] {
                    ui.selectable_value(&mut self.placement, position, label);
                }
            });
            ui.checkbox(&mut self.toggle,"Кнопка ночного режима внизу");
            ui.checkbox(&mut self.hide_archive,"Скрыть архив на панели");
            ui.weak("Чаты, плеер и настройки остаются доступны. Звонки, плагины и избранное пока недоступны как ярлыки.");
            for (name, items) in [("Основная группа", &mut self.main),("Нижняя группа", &mut self.bottom)] {
                ui.strong(name);
                let mut swap = None;
                for (index, item) in items.iter().enumerate() {
                    let Some(item) = item else { continue };
                    ui.push_id((name,index), |ui| ui.horizontal(|ui| {
                        if ui.add_enabled(index > 0,eframe::egui::Button::new("Выше")).clicked() {
                            swap = Some((index,index.saturating_sub(1)));
                        }
                        if ui.add_enabled(items.get(index+1).is_some_and(Option::is_some),
                            eframe::egui::Button::new("Ниже")).clicked() {
                            swap = Some((index,index+1));
                        }
                        ui.label(item.title());
                    }));
                }
                if let Some((a,b)) = swap { items.swap(a,b); }
            }
            if ui.button("Стандартная панель Oblique").clicked() {
                *self = Self::default();
            }
        });
        *self != old
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_migration::preview_preset;
    use std::fs;

    #[test]
    fn imported_order_and_sparse_changes_survive_roundtrip_without_duplicate_buttons() {
        let temp = tempfile::tempdir().unwrap();
        let path = crate::lab_dir(&temp).unwrap().join("order.mawpreset");
        let load = |fields: &str| {
            fs::write(
                &path,
                format!(r#"{{"format":"mawgram-preset-v1","settings":{{{fields}}}}}"#),
            )
            .unwrap();
            preview_preset(&path)
                .unwrap()
                .profile()
                .preferences()
                .clone()
        };
        let mut nav = Navigation::from_legacy(&load(
            r#""maw_rail_items":"search,calls,archive,settings,chats","maw_rail_bottom_items":"night,archive,search","maw_rail_show_theme":true"#,
        ));
        use Item::*;
        assert_eq!(
            nav.visible(),
            (
                ordered([Search, Archive, Settings, Chats]),
                ordered([Contacts, Player, Night])
            )
        );
        nav.read(&load(r#""maw_rail_nav_pos":1,"hide_archive":true"#), true);
        assert!(!nav.hide_archive);
        nav.hide_archive = true;
        let reopened: Navigation =
            serde_json::from_slice(&serde_json::to_vec(&nav).unwrap()).unwrap();
        assert_eq!(
            reopened.visible(),
            (
                [None; 7],
                ordered([Search, Settings, Chats, Contacts, Player, Night])
            )
        );
        nav.read(&load(r#""maw_rail_nav_pos":2,"hide_archive":false"#), true);
        assert!(nav.hide_archive);
        nav.hide_archive = false;
        assert_eq!(
            nav.visible(),
            (
                [None; 7],
                ordered([Archive, Search, Chats, Contacts, Player, Settings, Night])
            )
        );
        // Settings saved before the contact page hold six places and no contacts.
        let mut old = serde_json::to_value(Navigation {
            main: ordered([Chats, Archive, Player]),
            ..Navigation::default()
        })
        .unwrap();
        for list in ["main", "bottom"] {
            old[list].as_array_mut().unwrap().truncate(6);
        }
        let old: Navigation = serde_json::from_value(old).unwrap();
        let mut set = load(r#""maw_rail_items":"contacts,chats,calls,archive""#);
        let (hide_archive, player_index) = old.write(&mut set, true).unwrap();
        assert_eq!(
            set.rail_items(false).collect::<Vec<_>>(),
            ["contacts", "chats", "calls", "archive"]
        );
        let mut moved = Navigation::from_legacy(&set);
        moved.apply_display(oblique_migration::Display {
            scheme: oblique_migration::Scheme::System,
            compact: false,
            profile: false,
            hide_archive,
            player_index,
            small_radius: None,
        });
        assert_eq!(moved.main, ordered([Contacts, Chats, Archive, Player]));
        let mut long = serde_json::to_value(nav).unwrap();
        long["main"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::Value::Null);
        assert!(serde_json::from_value::<Navigation>(long).is_err());

        // The theme button is the lowest one wherever else it is listed.
        for fields in [
            r#""maw_rail_bottom_items":"archive""#,
            r#""maw_rail_bottom_items":"night,archive""#,
            r#""maw_rail_items":"night,search""#,
        ] {
            for position in 0..3 {
                let mut nav = nav;
                nav.read(&load(fields), true);
                nav.read(&load(&format!(r#""maw_rail_nav_pos":{position}"#)), true);
                let (top, bottom) = nav.visible();
                assert!(!top.contains(&Some(Night)), "{fields} {position}");
                assert_eq!(bottom.into_iter().flatten().last(), Some(Night));
            }
        }
        // Without the separate button, a listed shortcut keeps its place.
        let mut plain = nav;
        plain.read(
            &load(r#""maw_rail_show_theme":false,"maw_rail_bottom_items":"night,archive""#),
            true,
        );
        assert_eq!(plain.visible().1[0], Some(Night));
        nav.read(&load(r#""maw_rail_nav_pos":0"#), true);
        assert_eq!(nav.visible().0, ordered([Search, Archive, Settings, Chats]));
    }
}
