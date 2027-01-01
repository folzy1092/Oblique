//! One details view, docked when space allows and modal in a narrow window or
//! split chat. Its own commands only read: the details of this chat, see
//! profile.rs, and the contact list once per connection for a person. The only
//! other actions open the window which adds or removes a contact, or the page
//! for adding people to a group.
mod profile;
mod shared;
pub(crate) use shared::dismiss as forget_filter;

use super::{Glyph, faces::Album, icon};
use crate::model::Model;
use crate::theme::Palette;
use eframe::egui::{self, Align, Frame, Layout, RichText, ScrollArea, Sense, Ui, Vec2, vec2};
use oblique_telegram::{
    GroupAction, GroupDetails, GroupInfo, GroupKind, GroupRole, Limits, PeerId,
};
use std::time::Duration;

fn action_label(action: GroupAction) -> &'static str {
    use GroupAction::*;
    match action {
        ChangeInfo => "Изменение сведений",
        PostMessages => "Публикация сообщений",
        EditMessages => "Изменение сообщений",
        DeleteMessages => "Удаление сообщений",
        BanUsers => "Блокировка участников",
        InviteUsers => "Приглашение участников",
        PinMessages => "Закрепление сообщений",
        AddAdmins => "Назначение администраторов",
        ManageCall => "Управление видеочатами",
        ManageTopics => "Управление темами",
        PostStories => "Публикация историй",
        EditStories => "Изменение историй",
        DeleteStories => "Удаление историй",
        ManageDirectMessages => "Управление личными сообщениями",
        ManageRanks => "Управление званиями",
        ManageLinkedPeers => "Управление связанными чатами",
        ManageWelcomeMessages => "Управление приветствиями",
        ViewMessages => "Просмотр сообщений",
        SendMessages => "Отправка сообщений",
        SendMedia => "Отправка медиа",
        SendStickers => "Стикеры",
        SendGifs => "GIF",
        SendGames => "Игры",
        SendInline => "Встроенные боты",
        EmbedLinks => "Предпросмотр ссылок",
        SendPolls => "Опросы",
        SendPhotos => "Фотографии",
        SendVideos => "Видео",
        SendRoundVideos => "Видеосообщения",
        SendAudios => "Музыка",
        SendVoices => "Голосовые сообщения",
        SendDocs => "Файлы",
        SendPlain => "Текстовые сообщения",
        EditRank => "Изменение звания",
        SendReactions => "Реакции",
    }
}

fn summary(info: &GroupDetails) -> String {
    use GroupKind::*;
    let kind = match info.kind {
        Group => "Группа",
        Supergroup => "Супергруппа",
        Forum => "Форум",
        Gigagroup => "Группа для трансляций",
        Broadcast => "Канал",
        Community => "Сообщество",
    };
    let Some(n) = info.members else {
        return kind.into();
    };
    format!(
        "{kind} · {}",
        super::presence::members(info.kind == Broadcast, n)
    )
}

fn card(ui: &mut Ui, p: Palette, contents: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(p.high)
        .inner_margin(14)
        .corner_radius(p.round)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            contents(ui);
        });
    ui.add_space(8.);
}

fn actions(ui: &mut Ui, p: Palette, heading: &str, items: &[GroupAction], until: Option<i32>) {
    if items.is_empty() {
        return;
    }
    card(ui, p, |ui| {
        ui.strong(heading);
        // Match ChannelData::IsRestrictedForever. INT_MAX is a sentinel.
        if matches!(until, Some(0 | i32::MAX)) {
            ui.colored_label(p.muted, "Бессрочно");
        } else if let Some(until) = until
            && let Ok(date) = jiff::Timestamp::from_second(i64::from(until))
        {
            ui.colored_label(
                p.muted,
                format!("До {} UTC", date.strftime("%d.%m.%Y, %H:%M")),
            );
        }
        ui.separator();
        for &item in items {
            ui.label(action_label(item));
        }
    });
}

fn permissions(ui: &mut Ui, p: Palette, info: &GroupDetails) {
    if let Some(role) = info.role {
        let role = match role {
            GroupRole::Owner => "Владелец",
            GroupRole::Admin => "Администратор",
            GroupRole::Member if info.kind == GroupKind::Broadcast => "Подписчик",
            GroupRole::Member => "Участник",
        };
        card(ui, p, |ui| {
            ui.label("Ваша роль");
            ui.strong(role);
        });
    }
    actions(ui, p, "Права администратора", &info.admin, None);
    for (title, limits) in [
        ("Ваши ограничения", &info.personal),
        ("Ограничения по умолчанию", &info.defaults),
    ] {
        if let Some(Limits {
            actions: items,
            until_date,
        }) = limits
        {
            actions(ui, p, title, items, Some(*until_date));
        }
    }
}

fn content(ui: &mut Ui, m: &mut Model, p: Palette, peer: PeerId, modal: bool) -> bool {
    if let Some(wait) = m.open_profile(peer, ui.input(|i| i.time)) {
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(wait));
    }
    let Some(d) = m.dialog(peer).cloned() else {
        m.shared_history_cancel();
        return true;
    };
    let close = ui
        .allocate_ui_with_layout(
            vec2(ui.available_width(), 42.),
            Layout::right_to_left(Align::Center),
            |ui| icon(ui, Glyph::Close, "Закрыть сведения", false, p).clicked(),
        )
        .inner;
    if close {
        m.shared_history_cancel();
        shared::dismiss(ui.ctx());
        return true;
    }
    let group = d.group.as_deref();
    let hide = p.streamer.elsewhere(peer, group);
    let mut jump = None;
    let mut again = false;
    let mut contact = None;
    let mut invite = false;
    let mut members = false;
    // A just-requested forum page wins over the wheel momentum from the
    // previous frame. Only this first reveal is immediate; later scrolling
    // remains ordinary and never snaps back to the history.
    let reveal_history = m.forum_history.reveal_pending() && (modal || m.details.is_none());
    ScrollArea::vertical()
        .animated(!reveal_history)
        .scroll_source(egui::scroll_area::ScrollSource {
            mouse_wheel: !reveal_history,
            ..Default::default()
        })
        .id_salt(("details", m.scope, peer))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(98.), Sense::hover());
                Album::new(&m.faces, &mut m.loads, &mut m.previews, p).avatar(
                    ui,
                    (r.center(), 46.),
                    (peer, &d.title),
                    hide,
                );
                ui.add_space(8.);
                ui.label(RichText::new(hide.name(&d.title)).size(18.).strong());
                if let Some(group) = group {
                    match group {
                        GroupInfo::Active(info) => {
                            ui.colored_label(p.muted, summary(info));
                            if info.protected {
                                ui.colored_label(p.muted, "Пересылка ограничена");
                            }
                        }
                        GroupInfo::Unavailable => {
                            ui.colored_label(p.danger, "Доступ ограничен");
                        }
                        GroupInfo::Inactive => {
                            ui.label("Группа больше не активна");
                        }
                        GroupInfo::Migrated => {
                            ui.label("Группа преобразована в супергруппу");
                        }
                        GroupInfo::Left => {
                            ui.label("Вы не состоите в этом чате");
                        }
                        GroupInfo::Partial => {
                            ui.label("Недостаточно данных о чате");
                        }
                    }
                }
                if group.is_none() {
                    profile::visit(ui, m, p, peer);
                }
                if d.archived || d.pinned || group.is_none() {
                    ui.colored_label(
                        p.muted,
                        if d.archived {
                            "В архиве"
                        } else if d.pinned {
                            "Закреплён"
                        } else {
                            "Чат"
                        },
                    );
                }
                if group.is_some() {
                    ui.label(
                        RichText::new("По последним данным Telegram")
                            .small()
                            .color(p.muted),
                    );
                }
            });
            ui.add_space(16.);
            if let Some(label) = m.invite_label(peer) {
                invite = p.action(ui, label, false).clicked();
                ui.add_space(8.);
            }
            again = profile::show(ui, m, p, peer, hide);
            if group.is_none() && peer.0 > 0 {
                contact = crate::contacts::window::chat_button(ui, m, p, peer);
                ui.add_space(8.);
            }
            // File names and links come from the hidden messages.
            if hide.text || hide.name {
                m.shared_history_cancel();
                shared::dismiss(ui.ctx());
            } else {
                jump = shared::show(ui, m, p, peer);
                if jump.is_none() {
                    shared::server(ui, m, p, peer);
                }
            }
            if let Some(GroupInfo::Active(info)) = group {
                permissions(ui, p, info);
            }
            if !matches!(group, Some(GroupInfo::Unavailable)) {
                card(ui, p, |ui| {
                    ui.label("Непрочитанные");
                    ui.strong(d.unread.to_string());
                    ui.separator();
                    ui.label("Загружено сообщений");
                    ui.strong(
                        m.timelines
                            .get(&peer)
                            .map_or(0, |t| t.rows.len())
                            .to_string(),
                    );
                });
            }
            if super::moderation::available(m, peer, p.streamer) {
                members = p.action(ui, "Участники", false).clicked();
            }
            if close || jump.is_some() || invite || contact.is_some() || members {
                super::forum_topics::close(m);
            } else {
                super::forum_topics::present(ui, m, peer, modal, !hide.name && !hide.text);
            }
        });
    if members {
        m.shared_history_cancel();
        m.moderation_wanted = Some(peer);
        shared::dismiss(ui.ctx());
        return true;
    }
    if again {
        m.request_profile(peer);
    }
    if let Some(wish) = contact {
        crate::contacts::window::fulfil(m, peer, wish);
    }
    if invite {
        m.shared_history_cancel();
        m.invite.ask(peer);
        return modal;
    }
    if let Some(id) = jump {
        m.shared_history_cancel();
        shared::jump(ui.ctx(), m, peer, id);
        return modal;
    }
    false
}

pub(super) fn panel(ui: &mut Ui, m: &mut Model, p: Palette, peer: PeerId) -> bool {
    content(ui, m, p, peer, false)
}

/// `panel` tells whether the side panel shows the details of this chat too.
pub(super) fn modal(ctx: &egui::Context, m: &mut Model, p: Palette, split: bool, panel: bool) {
    let returning = egui::Id::unique("details-return-focus");
    let Some((peer, opener)) = m.details.take() else {
        // One frame later: until then the closed window still keeps the focus
        // away from everything below it. The key which has closed the window
        // would also press the button again while it is held down.
        if !crate::chat_keys::held(ctx)
            && let Some(opener) = ctx
                .data_mut(|d| d.remove_temp::<Option<egui::Id>>(returning))
                .flatten()
        {
            ctx.memory_mut(|mem| mem.request_focus(opener));
            ctx.request_repaint();
        }
        return;
    };
    if !m.shows_chats()
        || m.change.is_some()
        || m.guard.pending.is_some()
        || m.forward.is_some()
        || m.shot.is_some()
        || m.save_document.is_some()
        || m.poll.is_some()
        || !(m.primary == Some(peer) || (split && m.secondary == Some(peer)))
    {
        m.shared_history_cancel();
        if !panel {
            m.profile.close();
        }
        shared::dismiss(ctx);
        return;
    }
    let id = egui::Id::unique(("details-modal", m.scope, peer));
    let size = ctx.content_rect().size();
    let result = egui::Modal::new(id)
        .frame(
            Frame::new()
                .fill(p.surface)
                .corner_radius(p.round)
                .inner_margin(14),
        )
        .show(ctx, |ui| {
            // A modal does not inherit the chat screen's style.
            p.apply(ui);
            ui.set_width((size.x - 64.).clamp(210., 340.));
            ui.set_max_height((size.y - 64.).clamp(140., 680.));
            content(ui, m, p, peer, true)
        });
    if result.inner || result.should_close() {
        m.shared_history_cancel();
        if !panel {
            m.profile.close();
        }
        shared::dismiss(ctx);
        ctx.data_mut(|d| d.insert_temp(returning, Some(opener)));
        ctx.request_repaint();
    } else {
        m.details = Some((peer, opener));
    }
}

/// Apply only after the whole chat frame has resolved modal/route/close actions.
pub(super) fn finish_shared_jump(ctx: &egui::Context, m: &mut Model) {
    let Some((peer, id)) = m.shared_history_finish_jump() else {
        return;
    };
    m.shared_history_cancel();
    shared::jump(ctx, m, peer, id);
    if m.details.is_some_and(|(shown, _)| shown == peer)
        && let Some((_, opener)) = m.details.take()
    {
        m.profile.close();
        shared::dismiss(ctx);
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("details-return-focus"), Some(opener)));
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests;
