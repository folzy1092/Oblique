use crate::{
    Startup,
    chats::{
        self,
        question::{meant, pressed, settled},
    },
    model::Model,
    profile::{self, Local, Reply, Settings},
    theme::{Mode, Palette},
    wizard::{self, Wizard},
};
use eframe::egui::{self, Align, Color32, Frame, Layout, RichText, TextEdit, Ui, Vec2, vec2};
use oblique_telegram::{self as tg, AccountId, Auth, Command, Scope, Telegram};
use std::{
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

mod account_keys;
pub(crate) mod cloud_draft;
mod desktop;
pub(crate) mod idle_lock;
mod login;
mod network;
mod notice_settings;
mod self_profile_edit;
mod start;

#[cfg(feature = "lab")]
#[path = "captures.rs"]
pub(crate) mod captures;

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum Page {
    Welcome,
    Wizard,
    Unlock,
    Login,
    Chats,
    Settings,
    Player,
    SignOut,
    Accounts,
    Contacts,
    About,
}

impl Page {
    // Login is the only page waiting to enter the chats. The user can
    // navigate elsewhere while a connection or a retry is in flight.
    fn after_auth(self, auth: Auth) -> Self {
        match (self, auth) {
            (Self::Login, Auth::Authorized) => Self::Chats,
            (_, Auth::Authorized) => self,
            // These are of no use without the session.
            (Self::Chats | Self::Contacts | Self::SignOut | Self::Welcome, _) => Self::Login,
            _ => self,
        }
    }

    /// The chats wait for the worker to repair the connection.
    fn after_break(self) -> Self {
        match self {
            // These can do nothing without it.
            Self::Contacts | Self::SignOut => Self::Chats,
            _ => self,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterSave {
    Switch(u64),
    Add(u64),
    ConfirmProfile,
    Lock,
    /// The settings import, which needs the profile without a connection.
    Import,
    Close,
}

impl AfterSave {
    /// The answers to what is under way would find nobody.
    fn leaves(self) -> bool {
        matches!(self, Self::Switch(_) | Self::Add(_) | Self::Import)
    }
}

fn clear_undo(response: egui::Response) {
    if let Some(mut state) = TextEdit::load_state(&response.ctx, response.id) {
        state.clear_undoer();
        state.store(&response.ctx, response.id);
    }
}
fn forget_inputs(ctx: &egui::Context) {
    crate::chats::emoji::forget(ctx);
    crate::chats::forget_filter(ctx);
    ctx.data_mut(|data| data.remove_by_type::<egui::text_edit::TextEditState>());
    // Labels and context menus have separate viewport state from TextEdit.
    ctx.plugin::<egui::text_selection::LabelSelectionState>()
        .lock()
        .clear_selection();
    egui::Popup::close_all(ctx);
    ctx.memory_mut(|memory| {
        if let Some(id) = memory.focused() {
            memory.surrender_focus(id);
        }
    });
}
type JobResult = Result<Completion, String>;
enum Completion {
    Unlocked(Local, Settings, Box<UnlockReport>),
    Connected(Telegram),
    Switched(Box<profile::Selection>),
    SwitchCancelled,
    Stopped,
    Plugins(Box<crate::plugins::Pane>),
    Report,
    Locked,
}

type UnlockReport = Result<
    (
        Option<oblique_migration::Profile>,
        Option<Box<oblique_migration::PublishedUndo>>,
    ),
    oblique_migration::Error,
>;

pub struct App {
    startup: Startup,
    page: Page,
    settings: Settings,
    wizard: Wizard,
    setup: Option<crate::setup::Setup>,
    overview: crate::roster::Overview,
    account_status: crate::roster::current::OwnerFence,
    plugins: crate::plugins::Pane,
    diagnostics: crate::metrics::Diagnostics,
    report_picker:
        Option<crate::picker::Picker<(oblique_migration::FrameReport, std::path::PathBuf)>>,
    updates: crate::updates::Updates,
    wallpaper: oblique_wallpaper::Wallpaper,
    photo_viewer: crate::photo_viewer_integration::Session,
    photo_viewer_revoke: bool,
    self_profile: self_profile_edit::SelfProfile,
    cloud_draft: cloud_draft::Host,
    local: Option<Local>,
    model: Model,
    /// Advice about an unknown result waits here until its account is open again.
    advice: std::collections::HashMap<u64, String>,
    /// Replies, times and the like of saved drafts, for the same moment.
    choices: std::collections::HashMap<u64, crate::model::KeptChoices>,
    client: Option<Telegram>,
    start: start::Start,
    #[cfg(test)]
    bot_callback_submitted: usize,
    idle: idle_lock::IdleLock,
    player: oblique_media::Player,
    job: Option<Receiver<JobResult>>,
    login_form: login::Form,
    entry: Zeroizing<String>,
    repeat: Zeroizing<String>,
    proxy: String,
    pass_exists: bool,
    save_at: Option<Instant>,
    save_error: bool,
    draft_writes: usize,
    latest_draft_scope: Option<Scope>,
    pending: Option<AfterSave>,
    protection: Option<AfterSave>,
    switch_ticket: Option<Arc<()>>,
    shield: Option<AfterSave>,
    confirm_exit: bool,
    read_error: bool,
    joining: bool,
    desk: desktop::Desk,
    logo: egui::TextureHandle,
    #[cfg(feature = "lab")]
    lab_drafts: std::collections::HashMap<u64, (profile::Drafts, crate::view::View)>,
}

impl App {
    /// The tray, notifications and the taskbar, if the system has them.
    pub fn with_shell(mut self, shell: Option<Box<dyn crate::desktop_shell::Shell>>) -> Self {
        self.desk.shell = shell;
        self
    }
    pub fn new(startup: Startup, ctx: &egui::Context) -> Self {
        let pass_exists = startup.root.join("profile.redb").exists();
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        let mut wizard = Wizard::default();
        let mut settings = Settings::default();
        match oblique_migration::reopen(&startup.root.join("import")) {
            Ok(profile) => {
                settings.apply_change(None, profile.as_ref(), false, None, false);
                #[cfg(feature = "lab")]
                if startup.lab
                    && let Some(p) = &profile
                    && let Some(active) = p.active()
                {
                    settings.slots = p.slots().iter().map(|v| u64::from(*v) + 1).collect();
                    settings.active = u64::from(active) + 1;
                }
                wizard.select(profile);
            }
            Err(e) => model.fail(crate::errors::migration(e)),
        }
        let icon = crate::icon();
        let logo = ctx.load_texture(
            "Oblique",
            egui::ColorImage::from_rgba_unmultiplied([128, 128], &icon.rgba),
            Default::default(),
        );
        let app = Self {
            page: if pass_exists {
                Page::Unlock
            } else {
                Page::Welcome
            },
            startup,
            settings,
            wizard,
            setup: None,
            overview: Default::default(),
            account_status: Default::default(),
            plugins: Default::default(),
            diagnostics: Default::default(),
            report_picker: None,
            updates: Default::default(),
            wallpaper: Default::default(),
            photo_viewer: Default::default(),
            photo_viewer_revoke: false,
            self_profile: Default::default(),
            cloud_draft: Default::default(),
            model,
            advice: Default::default(),
            choices: Default::default(),
            local: None,
            client: None,
            start: Default::default(),
            #[cfg(test)]
            bot_callback_submitted: 0,
            idle: Default::default(),
            player: Default::default(),
            job: None,
            login_form: Default::default(),
            entry: Default::default(),
            repeat: Default::default(),
            proxy: String::new(),
            pass_exists,
            save_at: None,
            save_error: false,
            draft_writes: 0,
            latest_draft_scope: None,
            pending: None,
            protection: None,
            switch_ticket: None,
            shield: None,
            confirm_exit: false,
            read_error: false,
            joining: false,
            desk: Default::default(),
            logo,
            #[cfg(feature = "lab")]
            lab_drafts: Default::default(),
        };
        #[cfg(feature = "lab")]
        let mut app = app;
        #[cfg(feature = "lab")]
        if app.startup.fixture {
            app.settings.slots = (1..=7).collect();
            app.lab_select(1);
        }
        app
    }
    fn run(&mut self, ctx: &egui::Context, task: impl FnOnce() -> JobResult + Send + 'static) {
        if self.job.is_some() {
            return;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        self.job = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(task());
            ctx.request_repaint();
        });
    }
    fn sync_inline_copy(&self, ctx: &egui::Context) {
        if self.photo_viewer_revoke
            || !self.photo_can_show(ctx)
            || self.photo_viewer.is_open()
            || self.settings.theme.streamer.on()
            || crate::chats::privacy_lost(ctx)
            || !crate::chats::inline_copy_modal_free(&self.model)
        {
            crate::chats::revoke_inline_copy(ctx);
        } else {
            crate::chats::reconcile_inline_copy(ctx, &self.model, true);
        }
    }

    fn chat_modal_blocking(&self) -> bool {
        self.model.reaction_picker.blocking()
            || chats::moderation::blocking(&self.model)
            || self.model.forward_selection.blocking()
    }
    fn bot_callback_allowed(&self, ctx: &egui::Context) -> bool {
        self.shared_history_route_allowed()
            && self.model.shows_chats()
            && self.model.online()
            && !self.model.sync_delayed
            && !self.unseen(ctx)
            && !self.photo_viewer_revoke
            && !self.self_profile.blocking()
            && !self.cloud_draft.foreground()
            && !self.chat_modal_blocking()
            && !self.confirm_exit
            && !self.settings.theme.streamer.on()
            && !self.model.cloud_draft_competing_call()
            && chats::bot_callback::raw_clear(ctx)
    }
    fn sync_bot_callback(&mut self, ctx: &egui::Context) {
        let allowed = self.bot_callback_allowed(ctx);
        chats::bot_callback::sync_model(&mut self.model, ctx, allowed);
    }
    fn forward_selection_allowed(&self, ctx: &egui::Context) -> bool {
        self.shared_history_route_allowed()
            && self.model.shows_chats()
            && !self.unseen(ctx)
            && !self.photo_viewer_revoke
            && !self.self_profile.blocking()
            && !self.cloud_draft.foreground()
            && !self.model.bot_callback.busy()
            && !self.confirm_exit
    }
    fn sync_forward_selection(&mut self, ctx: &egui::Context) {
        let allowed = self.forward_selection_allowed(ctx);
        let privacy = !self.settings.theme.streamer.on();
        chats::forward::selection::host::sync_model(&mut self.model, ctx, allowed, privacy);
        if self.model.forward_selection.blocking() {
            self.cloud_draft.revoke();
            chats::calls::hide(&mut self.model);
            self.model.discard_hidden_chat_reads();
            self.model.text_selection.cover();
            self.model.shared_history_cancel();
            chats::revoke_inline_copy(ctx);
        }
    }
    fn publish_modal_foregrounds(&self) {
        let Some(client) = &self.client else {
            return;
        };
        let scope = self.model.scope;
        let reaction = self.model.reaction_picker.foreground();
        let moderation = chats::moderation::foreground(&self.model);
        match (reaction, moderation) {
            (Some(reaction), None) => {
                client.show_moderation(scope, None);
                client.show_reaction(scope, Some(reaction));
            }
            (None, Some(moderation)) => {
                client.show_reaction(scope, None);
                client.show_moderation(scope, Some(moderation));
            }
            _ => {
                client.show_reaction(scope, None);
                client.show_moderation(scope, None);
            }
        }
    }
    fn sync_reaction_picker(&mut self, ctx: &egui::Context) {
        let allowed = !self.photo_viewer_revoke
            && self.photo_can_show(ctx)
            && !self.photo_viewer.is_open()
            && !self.settings.theme.streamer.on()
            && chats::moderation::modal_input_allowed(ctx)
            && !chats::moderation::blocking(&self.model);
        crate::chats::reaction_picker::reconcile(
            &mut self.model,
            allowed,
            ctx.content_rect().width(),
        );
        if let Some(client) = &self.client {
            if self.chat_modal_blocking() {
                client.show(self.model.scope, [None; 2]);
                client.want(self.model.scope, Vec::new());
            }
            // Only retire a lost reaction here. The other modal is reconciled
            // separately before publication; do not renew it from stale raw input.
            if self.model.reaction_picker.foreground().is_none() {
                client.show_reaction(self.model.scope, None);
            }
        }
    }

    fn sync_text_selection(&mut self, ctx: &egui::Context) {
        self.model
            .text_selection
            .secondary_resize(ctx.content_rect().width());
        if !self.chats_in_front()
            || self.photo_viewer.is_open()
            || self.settings.theme.streamer.on()
            || self.model.global_search.is_open()
        {
            self.model.text_selection.cover();
            crate::chats::reaction_picker::close_model(&mut self.model);
            return;
        }
        if self.chat_modal_blocking() {
            self.model.text_selection.cover();
            return;
        }
        let mut state = std::mem::take(&mut self.model.text_selection);
        if self.unseen(ctx) || crate::chats::privacy_lost(ctx) {
            state.pause();
        }
        state.revalidate_model(&self.model);
        self.model.text_selection = state;
    }

    fn photo_can_show(&self, ctx: &egui::Context) -> bool {
        self.chats_in_front() && !self.unseen(ctx)
    }
    /// Whether another window is above them is not asked.
    fn chats_in_front(&self) -> bool {
        self.page == Page::Chats
            && self.model.shows_chats()
            && !self.desk.screen_locked
            && self.pending.is_none()
            && self.protection.is_none()
            && self.shield.is_none()
            && !self.joining
            && !self.model.split_pick
            && (self.local.is_some() || self.startup.lab)
    }
    fn go(&mut self, page: Page) {
        if page != Page::Chats {
            chats::calls::hide(&mut self.model);
        }
        if self.page == Page::Wizard && page != Page::Wizard && !self.wizard.leave() {
            return;
        }
        if page != self.page {
            self.model.bot_callback.retire();
            self.model.forward_selection.revoke();
            self.cloud_draft.revoke();
            self.self_profile.revoke();
        }
        self.entry.zeroize();
        self.repeat.zeroize();
        if page != Page::Login {
            self.login_form = Default::default();
            self.model.qr = None;
        }
        if page != Page::Chats {
            chats::forum_topics::close(&mut self.model);
            self.model.shared_history_cancel();
            self.model.text_selection.cover();
            crate::chats::reaction_picker::close_model(&mut self.model);
            self.photo_viewer_revoke = true;
            crate::chats::pinned_bar::close_all(&mut self.model);
            self.model.previews = Default::default();
            self.model.typing.clear();
            self.model.profile.forget();
            crate::chats::shot::cancel(&mut self.model);
            crate::chats::forward::cancel(&mut self.model);
            crate::chats::question::close(&mut self.model);
            crate::chats::poll::cancel(&mut self.model);
            crate::chats::moderation::cancel(&mut self.model);
            crate::chats::message_link::cancel(&mut self.model);
            crate::attachment::cancel_picker(&mut self.model);
            self.model.guard.pending = None;
        }
        if page != Page::Settings {
            self.plugins = Default::default();
        }
        if page != Page::Unlock {
            self.setup = None;
        }
        self.overview = Default::default();
        self.model.contacts.leave();
        self.model.leave_group();
        self.model.leave_channel();
        self.model.invite.leave();
        self.page = page;
    }
    fn back(&mut self) {
        if self.page == Page::Contacts
            && (self.model.invite_back() || self.model.group_back() || self.model.channel_back())
        {
            return;
        }
        let page = if self.model.shows_chats() {
            Page::Chats
        } else if self.local.is_some() {
            Page::Login
        } else if self.pass_exists {
            Page::Unlock
        } else {
            Page::Welcome
        };
        self.go(page);
    }
    fn dirty(&mut self, ctx: &egui::Context) {
        if self.local.is_none() {
            return;
        }
        let delay = Duration::from_millis(400);
        self.save_at = Some(Instant::now() + delay);
        ctx.request_repaint_after(delay);
    }
    fn save(&mut self) -> bool {
        self.save_at = None;
        let Some(local) = &self.local else {
            return true;
        };
        self.model.capture_view();
        let write = local.settings(&self.settings).and_then(|_| {
            if self.model.draft_changed {
                if !self.model.drafts_ready || self.settings.active != self.model.scope.account.0 {
                    return Err(oblique_store::Error::Invalid);
                }
                let versions = self.model.draft_marks()?;
                local.save_drafts(
                    self.settings.active,
                    self.model.resume.drafts(&self.model.drafts),
                    &self.model.resume.view,
                    versions,
                )?;
                self.draft_writes += 1;
                self.latest_draft_scope = Some(self.model.scope);
            }
            Ok(())
        });
        if write.is_err() {
            self.model.fail(
                "Не удалось сохранить изменения. Проверьте свободное место и повторите попытку.",
            );
            self.save_error = true;
            return false;
        }
        self.model.draft_changed = false;
        true
    }
    /// Why the account has to stay until an answer arrives.
    fn unanswered(&self) -> Option<&'static str> {
        crate::chats::question::busy(&self.model)
    }
    fn keep_advice(&mut self) {
        if let Some(advice) = self.model.last_advice() {
            self.advice.insert(self.model.scope.account.0, advice);
        }
    }
    fn keep_choices(&mut self) {
        if let Some(choices) = self.model.keep_choices() {
            self.choices.insert(self.model.scope.account.0, choices);
        }
    }
    fn reset_slot(&mut self, slot: u64) {
        self.account_status = Default::default();
        self.model.bot_callback.retire();
        self.model.forward_selection.revoke();
        self.cloud_draft.reset_identity();
        self.self_profile.forget_identity();
        self.diagnostics = Default::default();
        self.keep_advice();
        self.keep_choices();
        self.settings.active = slot;
        self.model = Model::new(Scope {
            account: AccountId(slot),
            generation: self.model.scope.generation + 1,
        });
        if let Some(advice) = self.advice.remove(&slot) {
            self.model.recall_advice(advice);
        }
        if let Some(choices) = self.choices.remove(&slot) {
            self.model.recall_choices(choices);
        }
        self.read_error = false;
        self.go(Page::Login);
    }
    fn activate(&mut self, slot: u64) {
        self.reset_slot(slot);
        if let Some(local) = &self.local {
            self.read_error = local.read(self.model.scope).is_err();
            if self.read_error {
                self.model.fail("Не удалось открыть данные аккаунта.");
            }
        }
    }
    #[cfg(feature = "lab")]
    fn lab_select(&mut self, slot: u64) {
        chats::calls::hide(&mut self.model);
        chats::moderation::cancel(&mut self.model);
        self.model.text_selection.revoke();
        crate::chats::reaction_picker::close_model(&mut self.model);
        if self.model.drafts_ready {
            let drafts = std::mem::take(&mut self.model.drafts);
            let view = std::mem::take(&mut self.model.resume.view);
            self.lab_drafts.insert(self.settings.active, (drafts, view));
        }
        self.activate(slot);
        let view = self
            .wizard
            .current
            .as_ref()
            .and_then(|p| p.fixture_view((slot - 1) as u8));
        let peer = tg::PeerId(view.map_or(1, |v| i64::from(v.dialog)));
        if view.is_some() {
            crate::model::fixture::load_at(&mut self.model, 10_000, 100_000, peer);
        } else {
            crate::model::fixture::demo(&mut self.model, 10_000, 100_000);
        }
        crate::model::profile::stand::load(&mut self.model);
        if view.is_none() {
            self.model.ingest(
                self.model.scope,
                tg::Event::DialogUnreadMark {
                    peer: tg::PeerId(4),
                    marked: Some(true),
                },
            );
            crate::attachment::fixture::install(&mut self.model, peer);
        }
        // The fixture is authorized without the event of a real sign-in.
        self.model.folders.book.activate(self.model.scope);
        let restored = self.lab_drafts.remove(&slot);
        if let Some(v) = view {
            if let Some(t) = self.model.timelines.get_mut(&peer) {
                t.begin_at(tg::MessageId(v.anchor as i32));
                if restored.is_none() {
                    t.restore_cursor = Some(usize::from(v.cursor));
                }
            }
            self.model.drafts.insert(peer.0, v.draft.clone());
            if v.offline {
                self.model.notice=Some("Стенд • для этого аккаунта смоделирована ошибка подключения. Черновик доступен.".into());
            }
        }
        if let Some((drafts, view)) = restored {
            self.model.drafts = drafts;
            self.model.resume.view = view;
            for (&peer, timeline) in &mut self.model.timelines {
                timeline.restore_cursor = self.model.resume.view.cursor(peer);
            }
        }
        self.go(Page::Chats);
    }
    fn switch(&mut self, ctx: &egui::Context, slot: u64) {
        self.model.bot_callback.retire();
        self.model.forward_selection.revoke();
        self.cloud_draft.revoke();
        chats::calls::hide(&mut self.model);
        chats::moderation::cancel(&mut self.model);
        self.model.text_selection.revoke();
        crate::chats::reaction_picker::close_model(&mut self.model);
        if !self.settings.slots.contains(&slot) || self.job.is_some() || self.wizard.busy() {
            return;
        }
        crate::chats::pinned_bar::close_all(&mut self.model);
        crate::chats::revoke_inline_copy(ctx);
        #[cfg(feature = "lab")]
        if self.startup.lab {
            self.lab_select(slot);
            return;
        }
        self.defer(AfterSave::Switch(slot));
        ctx.request_repaint();
    }
    fn defer(&mut self, action: AfterSave) {
        self.model.bot_callback.retire();
        self.model.forward_selection.revoke();
        self.cloud_draft.revoke();
        chats::calls::hide(&mut self.model);
        self.self_profile.revoke();
        crate::chats::moderation::cancel(&mut self.model);
        // Revoke an unfinished document transfer as soon as the user
        // requests a lock, account change or exit, before the save barrier.
        if action != AfterSave::ConfirmProfile {
            chats::forum_topics::close(&mut self.model);
            self.model.shared_history_cancel();
            self.model.text_selection.revoke();
            crate::chats::reaction_picker::close_model(&mut self.model);
            self.photo_viewer_revoke = true;
            crate::chats::pinned_bar::close_all(&mut self.model);
            self.model.change = None;
            self.model.save_document = None;
            self.model.typing.clear();
            crate::chats::shot::cancel(&mut self.model);
            crate::chats::forward::cancel(&mut self.model);
            crate::chats::question::withdraw(&mut self.model);
            self.model.revoke_contact_change();
            crate::chats::poll::cancel(&mut self.model);
            crate::chats::message_link::cancel(&mut self.model);
            self.model.revoke_group();
            self.model.revoke_channel();
            self.model.invite.stop();
        }
        // The answer is told to the account which has asked for it.
        if action.leaves()
            && let Some(reason) = self.unanswered()
        {
            self.model.fail(reason);
            return;
        }
        // Do not snapshot the still-editable composer while the worker may
        // already be placing that exact text in the durable outbox.
        if action.leaves() && !self.model.send_requested.is_empty() {
            self.model.fail("Сначала дождитесь подтверждения отправки.");
            return;
        }
        // The answer would find neither its account nor its screen.
        if action.leaves() && self.model.new_group.busy() {
            self.model.fail(crate::model::new_group::WAIT);
            return;
        }
        if action.leaves() && self.model.new_channel.busy() {
            self.model.fail(crate::model::new_channel::WAIT);
            return;
        }
        // Nor must the next account take the place of an unread result.
        if action.leaves()
            && let Some(reason) = self.model.invite_unsettled()
        {
            self.model.fail(reason);
            return;
        }
        if self.job.is_some()
            || self.wizard.busy()
            || self.pending.is_some()
            || self.save_error
            || !self.save()
        {
            return;
        }
        if let Some(local) = &self.local {
            let barrier = match action {
                AfterSave::Switch(slot) => local.prepare(&self.settings, slot, false),
                AfterSave::Add(slot) => local.prepare(&self.settings, slot, true),
                AfterSave::ConfirmProfile
                | AfterSave::Lock
                | AfterSave::Import
                | AfterSave::Close => local.flush(),
            };
            if barrier.is_ok() {
                self.pending = Some(action);
            } else {
                self.save_error = true;
                self.model
                    .fail("Очередь записи заполнена. Повторите сохранение.");
            }
        }
    }
    fn complete(
        &mut self,
        ctx: &egui::Context,
        action: AfterSave,
        prepared: Option<Box<profile::Selection>>,
    ) {
        // A profile-only operation can run while an earlier send is in
        // flight. Its receipt cannot take the place of a lock/close barrier.
        if action == AfterSave::ConfirmProfile {
            self.advance_protection(ctx);
            return;
        }
        // A lock or close requested during the save reuses its barrier. The
        // destination has only been read and can still be abandoned safely.
        let action = self.protection.take().unwrap_or(action);
        if self.save_error {
            self.protect_on_error(ctx, action);
            return;
        }
        match action {
            AfterSave::Switch(slot)
                if !prepared.as_ref().is_some_and(|p| {
                    p.settings.active == slot && p.settings.slots == self.settings.slots
                }) =>
            {
                self.model.fail("Не удалось проверить данные выбранного аккаунта. Выберите другой аккаунт или повторите попытку.");
                return;
            }
            AfterSave::Add(first)
                if !prepared.as_ref().is_some_and(|p| {
                    self.settings.available() == Some(first)
                        && p.settings
                            .slots
                            .split_last()
                            .is_some_and(|(&added, prior)| {
                                prior == self.settings.slots
                                    && !prior.contains(&added)
                                    && (first..=100).contains(&added)
                                    && p.settings.active == added
                            })
                }) =>
            {
                self.model.fail("Не удалось найти свободное место для аккаунта. Проверьте список аккаунтов и состояние хранилища.");
                return;
            }
            _ => (),
        }
        self.shield = None;
        self.confirm_exit = false;
        forget_inputs(ctx);
        self.player = Default::default();
        match action {
            AfterSave::Lock => return self.lock_saved(ctx),
            AfterSave::Import => return self.disconnect_for_import(ctx),
            AfterSave::Close => {
                self.joining = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            AfterSave::Switch(_) | AfterSave::Add(_) => (),
            AfterSave::ConfirmProfile => unreachable!(),
        }
        let Some(prepared) = prepared else { return };
        let old = self.client.take();
        self.finish_switch(ctx, prepared, move || {
            old.map_or(Ok(()), Telegram::shutdown)
        });
    }
    fn finish_switch(
        &mut self,
        ctx: &egui::Context,
        prepared: Box<profile::Selection>,
        shutdown: impl FnOnce() -> Result<(), tg::Failure> + Send + 'static,
    ) {
        let Some(local) = &self.local else { return };
        let store = local.store.clone();
        let add = !self.settings.slots.contains(&prepared.settings.active);
        // Even a panic while joining must leave no authorized screen behind.
        self.model.forget_account_facts();
        self.desk.submitted(&Command::Disconnect);
        self.desk
            .deliver(&mut self.model, tg::Event::Auth(Auth::Offline));
        self.go(Page::Login);
        let ticket = Arc::new(());
        let consent = Arc::downgrade(&ticket);
        self.switch_ticket = Some(ticket);
        self.run(ctx, move || {
            shutdown().map_err(crate::errors::network)?;
            // If lock or close intervened during shutdown, keep the original
            // selection. Once publication starts, wait for its actual result.
            let Some(_permission) = consent.upgrade() else {
                return Ok(Completion::SwitchCancelled);
            };
            prepared
                .commit(&store, add)
                .map_err(crate::errors::storage)?;
            Ok(Completion::Switched(prepared))
        });
    }
    fn protect_on_error(&mut self, ctx: &egui::Context, action: AfterSave) {
        if !self.save_error
            || self.local.is_none()
            || !matches!(action, AfterSave::Lock | AfterSave::Close)
        {
            return;
        }
        self.shield = Some(action);
        self.entry.zeroize();
        self.repeat.zeroize();
        self.model.qr = None;
        crate::chats::question::cancel(&mut self.model);
        self.model.commands.clear();
        self.player = Default::default();
        forget_inputs(ctx);
        if let Some(connection) = self.client.take() {
            thread::spawn(move || {
                let _ = connection.shutdown();
            });
        }
        ctx.request_repaint();
    }
    fn lock(&mut self, ctx: &egui::Context) {
        self.request_protection(ctx, AfterSave::Lock);
    }
    fn request_protection(&mut self, ctx: &egui::Context, action: AfterSave) {
        self.request_protection_with(ctx, action, Telegram::submit);
    }
    fn request_protection_with(
        &mut self,
        ctx: &egui::Context,
        action: AfterSave,
        submit: impl FnOnce(&Telegram, Scope, Command) -> Result<(), tg::Failure>,
    ) {
        debug_assert!(matches!(action, AfterSave::Lock | AfterSave::Close));
        self.model.bot_callback.retire();
        self.model.forward_selection.revoke();
        self.cloud_draft.revoke();
        chats::calls::hide(&mut self.model);
        self.self_profile.revoke();
        self.sync_self_profile(ctx);
        self.model.text_selection.revoke();
        crate::chats::reaction_picker::close_model(&mut self.model);
        chats::moderation::cancel(&mut self.model);
        self.publish_modal_foregrounds();
        self.photo_viewer_revoke = true;
        if self.joining || self.pending == Some(AfterSave::Close) {
            return;
        }
        // An accepted QR or code could finish while the profile writer is
        // busy. The worker knows whether login is pending even when the UI
        // hasn't polled its latest event. Authorized sessions are unaffected.
        if let Some(client) = &self.client {
            let _ = submit(client, self.model.scope, Command::CancelLogin);
        }
        if self.protection != Some(AfterSave::Close) && self.shield != Some(AfterSave::Close) {
            self.protection = Some(action);
        }
        self.switch_ticket = None;
        self.entry.zeroize();
        self.repeat.zeroize();
        self.login_form = Default::default();
        self.model.qr = None;
        self.model.global_search.close();
        crate::chats::pinned_bar::close_all(&mut self.model);
        crate::chats::revoke_inline_copy(ctx);
        crate::actions::lock(&mut self.model);
        self.model.save_document = None;
        chats::forum_topics::close(&mut self.model);
        self.model.shared_history_cancel();
        self.model.typing.clear();
        self.model.profile.forget();
        self.model.shot = None;
        crate::chats::forward::cancel(&mut self.model);
        crate::chats::question::withdraw(&mut self.model);
        self.model.revoke_contact_change();
        crate::chats::poll::cancel(&mut self.model);
        crate::chats::message_link::cancel(&mut self.model);
        self.keep_advice();
        self.player = Default::default();
        forget_inputs(ctx);
        self.advance_protection(ctx);
        ctx.request_repaint();
    }
    fn advance_protection(&mut self, ctx: &egui::Context) {
        let Some(action) = self.protection else {
            return;
        };
        // Keep the UI covered while jobs settle. Continue reading send
        // acknowledgements until every submitted composer has a known fate.
        // The end of a chat is told as well, or remains a doubt after the lock.
        if self.pending.is_some()
            || self.job.is_some()
            || self.wizard.busy()
            || self.updates.busy()
            || (self.client.is_some()
                && (!self.model.send_requested.is_empty() || self.unanswered().is_some()))
        {
            return;
        }
        self.protection = None;
        if self.local.is_none() {
            if action == AfterSave::Close {
                self.joining = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        self.defer(action);
        self.protect_on_error(ctx, action);
    }
    fn can_retry_write(&self) -> bool {
        self.local.is_some() && self.job.is_none() && !self.wizard.busy() && self.pending.is_none()
    }
    fn retry_write(&mut self, ctx: &egui::Context) {
        if !self.can_retry_write() {
            return;
        }
        let Some(local) = &mut self.local else { return };
        self.save_error = local.recover(ctx).is_err();
        if self.save_error {
            self.model
                .fail("Не удалось возобновить запись. Повторите попытку.");
            return;
        }
        self.overview.refresh();
        if !self.model.drafts_ready && self.read_error {
            self.read_error = local.read(self.model.scope).is_err();
        }
        if let Some(action) = self.shield {
            self.confirm_exit = false;
            self.defer(action);
        } else {
            self.defer(AfterSave::ConfirmProfile);
        }
        ctx.request_repaint();
    }
    /// What the worker may ask Telegram about because it is on the screen.
    fn on_screen(
        &mut self,
        ctx: &egui::Context,
    ) -> ([Option<tg::PeerId>; 2], Vec<tg::WantedPicture>) {
        // The opening frame may still contain measurements from its chat.
        // Never publish them underneath the picker or its closing fence.
        if self.model.reaction_picker.blocking() || chats::moderation::blocking(&self.model) {
            return Default::default();
        }
        let mut pictures = if self.unseen(ctx) {
            Vec::new()
        } else {
            self.model.loads.wanted(ctx)
        };
        // Without a connection nothing, and the next one is asked anew.
        if self.model.held.is_some() {
            return Default::default();
        }
        // An old address of a file may be refused, so its message comes first.
        // That of a face does not grow old.
        let model = &self.model;
        pictures.retain(|p| p.file.is_face() || model.confirmed(p.peer, p.message));
        let told = |peer: &tg::PeerId| !model.untold.contains(peer);
        (model.drawn.map(|peer| peer.filter(told)), pictures)
    }
    /// Only visits of people on the screen may wake the window.
    /// The photographs on the screen are loaded, and no others.
    fn tell_drawn(&mut self, ctx: &egui::Context) {
        let (drawn, pictures) = self.on_screen(ctx);
        #[cfg(feature = "lab")]
        if self.startup.lab && !pictures.is_empty() {
            self.model.stand_loads(&pictures);
            ctx.request_repaint();
        }
        if let Some(client) = &self.client {
            client.show(self.model.scope, drawn);
            client.want(self.model.scope, pictures);
        }
        self.publish_modal_foregrounds();
    }
    /// Whatever is on the screen, the account goes on. Nobody sees a chat which
    /// is `covered` by an open photograph, so nothing says that it is read.
    fn end_frame(&mut self, ctx: &egui::Context, covered: bool, reaction_covered: bool) {
        if covered {
            chats::calls::hide(&mut self.model);
            chats::moderation::cancel(&mut self.model);
            chats::reaction_picker::close_model(&mut self.model);
        } else {
            self.revoke_moderation(ctx);
        }
        let moderation_covered = chats::moderation::blocking(&self.model);
        let modal_covered = moderation_covered
            || reaction_covered
            || self.model.reaction_picker.blocking()
            || self.model.forward_selection.blocking();
        if modal_covered {
            self.model.discard_hidden_chat_reads();
            self.model.text_selection.cover();
            self.model.shared_history_cancel();
            chats::forum_topics::close(&mut self.model);
            chats::pinned_bar::close_all(&mut self.model);
            chats::revoke_inline_copy(ctx);
            if let Some(client) = &self.client {
                client.show(self.model.scope, [None; 2]);
                client.want(self.model.scope, Vec::new());
            }
            self.publish_modal_foregrounds();
        } else {
            self.ask_about_chats(ctx);
            self.tell_drawn(ctx);
        }
        if self.photo_viewer.is_open() || modal_covered {
            chats::forum_topics::close(&mut self.model);
        } else {
            chats::forum_topics::revoke_hidden(&mut self.model, self.settings.theme.streamer);
            chats::forum_topics::check_surface(&mut self.model, self.settings.profile, true);
        }
        self.model.commands.retain(|cmd| match cmd {
            Command::ForumTopics { ticket, .. } | Command::ForumHistory { ticket, .. } => {
                ticket.strong_count() > 0
            }
            _ => true,
        });
        self.revoke_shared_history(ctx);
        if covered || modal_covered {
            chats::calls::hide(&mut self.model);
        } else {
            self.revoke_call_decline(ctx);
        }
        self.model.shared_history_end_frame();
        self.cloud_draft_frame(ctx, covered || modal_covered);
        if covered || modal_covered {
            self.model.bot_callback.revoke(ctx);
        } else {
            self.sync_bot_callback(ctx);
        }
        self.diagnostics.commands(self.model.commands.len());
        for command in std::mem::take(&mut self.model.commands) {
            match command {
                Command::Typing(_) if covered || modal_covered => (),
                Command::Read { .. } if covered => self.model.commands.push(command),
                // A background pane may have queued paging before the
                // foreground action in the other pane was recognized.
                // Keep its exact request/renewal bookkeeping, never dispatch
                // it until the ordinary chat frame returns.
                Command::History { .. } | Command::Answered { .. } if modal_covered => {
                    self.model.commands.push(command)
                }
                command => self.submit(command),
            }
        }
        if reaction_covered && chats::moderation::modal_input_allowed(ctx) {
            self.model.reaction_picker.fence_frame(ctx);
        }
        if moderation_covered && self.model.moderation.is_none() {
            self.model.moderation_covered = false;
            ctx.request_repaint();
        } else if reaction_covered && !self.model.reaction_picker.blocking() {
            ctx.request_repaint();
        }
        if self.local.is_some() {
            self.model.capture_view();
        }
        if !self.save_error && self.model.draft_changed && self.save_at.is_none() {
            self.dirty(ctx);
        }
        if self.job.is_some() || self.wizard.busy() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }
    fn shield_ui(&mut self, ui: &mut Ui, action: AfterSave) {
        egui::CentralPanel::default().show(ui,|ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height()*0.32).max(12.));
                ui.set_max_width(386.);
                ui.heading("Данные скрыты");
                ui.label("Запись на диск прервалась. Освободите место и повторите сохранение, чтобы завершить блокировку или выход.");
                if ui.button("Повторить сохранение").clicked(){
                    self.retry_write(ui.ctx());
                }
                if self.confirm_exit {
                    ui.colored_label(Color32::from_rgb(229,90,90), "Несохранённые изменения и черновики будут потеряны.");
                    let ready = settled(ui.ctx(), "exit");
                    let lose = egui::Button::new("Подтверждаю выход без сохранения");
                    if pressed(&ui.add_enabled(ready, lose)) {
                        self.joining=true;
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if meant(&ui.button("Отмена")) {self.confirm_exit=false;}
                } else if action==AfterSave::Close && ui.button("Закрыть без сохранения…").clicked(){
                    self.confirm_exit=true;
                }
            });
        });
    }
    fn lock_saved(&mut self, ctx: &egui::Context) {
        self.account_status = Default::default();
        crate::chats::pinned_bar::close_all(&mut self.model);
        crate::chats::revoke_inline_copy(ctx);
        self.diagnostics = Default::default();
        let client = self.client.take();
        let store = self.local.take();
        crate::chats::question::cancel(&mut self.model);
        crate::paste_guard::lock(&mut self.model);
        // An answer can have settled it since the lock began.
        self.advice.remove(&self.model.scope.account.0);
        self.keep_advice();
        self.keep_choices();
        self.model = Model::new(Scope {
            account: AccountId(1),
            generation: self.model.scope.generation + 1,
        });
        self.proxy.zeroize();
        self.read_error = false;
        self.updates = Default::default();
        self.settings = Settings::default();
        self.go(Page::Unlock);
        self.run(ctx, move || {
            if let Some(c) = client {
                let _ = c.shutdown();
            }
            if let Some(local) = store {
                local.finish();
            }
            Ok(Completion::Locked)
        });
    }
    fn shared_history_route_allowed(&self) -> bool {
        self.page == Page::Chats
            && self.pending.is_none()
            && self.protection.is_none()
            && self.shield.is_none()
            && !self.joining
            && self.job.is_none()
            && self.model.held.is_none()
            && !self.desk.screen_locked
            && !self.photo_viewer.is_open()
            && !self.model.global_search.is_open()
    }
    fn revoke_shared_history(&mut self, ctx: &egui::Context) {
        self.model
            .shared_history_streamer(self.settings.theme.streamer);
        if !self.shared_history_route_allowed()
            || self.chat_modal_blocking()
            || self.unseen(ctx)
            || !ctx.input(crate::chats::shared_history_input_allowed)
        {
            self.model.shared_history_cancel();
        }
    }
    fn revoke_moderation(&mut self, ctx: &egui::Context) {
        if !self.shared_history_route_allowed()
            || self.model.reaction_picker.blocking()
            || self.unseen(ctx)
            || !self.model.shows_chats()
        {
            chats::moderation::cancel(&mut self.model);
        } else {
            chats::moderation::sync(ctx, &mut self.model, self.settings.theme.streamer);
        }
        // Revoke foreground publication even in a logic-only frame.
        if let Some(client) = &self.client
            && chats::moderation::blocking(&self.model)
        {
            client.show(self.model.scope, [None; 2]);
            client.want(self.model.scope, Vec::new());
        }
        self.publish_modal_foregrounds();
    }
    fn revoke_call_decline(&mut self, ctx: &egui::Context) {
        let allowed = self.shared_history_route_allowed()
            && !self.self_profile.blocking()
            && !self.cloud_draft.foreground()
            && !self.model.bot_callback.busy()
            && chats::calls::modal_free(&self.model)
            && !self.unseen(ctx)
            && !self.settings.theme.streamer.on()
            && chats::calls::input_allowed(ctx);
        if allowed {
            self.model.call_surface_active = true;
        } else {
            chats::calls::hide(&mut self.model);
        }
    }

    fn submit(&mut self, command: Command) {
        if let Command::PressBotCallback {
            request,
            ref intent,
            ref ticket,
        } = command
            && (!self.shared_history_route_allowed()
                || self.self_profile.blocking()
                || self.cloud_draft.foreground()
                || self.chat_modal_blocking()
                || self.settings.theme.streamer.on()
                || self.model.cloud_draft_competing_call()
                || self.confirm_exit
                || !self
                    .model
                    .bot_callback
                    .admits(&self.model, request, intent, ticket))
        {
            self.model.bot_callback.retire();
            return;
        }
        if let Command::DeclineIncoming {
            request,
            ref intent,
        } = command
            && (!self.shared_history_route_allowed()
                || self.self_profile.blocking()
                || self.cloud_draft.foreground()
                || self.model.bot_callback.busy()
                || !chats::calls::modal_free(&self.model)
                || self.settings.theme.streamer.on()
                || !chats::calls::admits(&self.model, request, intent))
        {
            chats::calls::revoke(&mut self.model);
            return;
        }
        if matches!(
            &command,
            Command::OpenModeration { .. } | Command::RemoveBasicMember { .. }
        ) && (!self.shared_history_route_allowed()
            || !chats::moderation::admits_command(
                &self.model,
                &command,
                self.settings.theme.streamer,
            ))
        {
            return;
        }
        if matches!(
            &command,
            Command::InspectReaction { .. } | Command::React { .. }
        ) && (!self.model.reaction_picker.is_open() || chats::moderation::blocking(&self.model))
        {
            return;
        }
        if (self.photo_viewer.is_open() || self.chat_modal_blocking())
            && matches!(
                &command,
                Command::ForumTopics { .. } | Command::ForumHistory { .. }
            )
        {
            chats::forum_topics::close(&mut self.model);
            return;
        }
        if matches!(
            &command,
            Command::SharedHistory { .. } | Command::SharedHistoryOpen { .. }
        ) {
            self.model
                .shared_history_streamer(self.settings.theme.streamer);
            if !self.shared_history_route_allowed() || self.chat_modal_blocking() {
                self.model.shared_history_cancel();
                return;
            }
            if !self.model.shared_history_admits_command(&command) {
                return;
            }
        }
        // Every command of the chats comes through here. While they are only
        // held on the screen none may wait anywhere for the next connection.
        if self.model.held.is_some()
            && !matches!(
                command,
                Command::Connect | Command::Disconnect | Command::CancelLogin
            )
        {
            let refused = command.failure_scope().failed(tg::Failure::Offline);
            self.desk.deliver(&mut self.model, refused);
            return;
        }
        #[cfg(test)]
        {
            self.start.let_through += 1;
            if matches!(command, Command::PressBotCallback { .. }) {
                self.bot_callback_submitted += 1;
            }
        }
        #[cfg(feature = "lab")]
        if self.startup.lab {
            let scope = self.model.scope;
            // Its answers do not come as events.
            self.desk.count.changed = true;
            match command {
                Command::PressBotCallback {
                    request,
                    ref intent,
                    ..
                } => self.model.bot_callback.receipt(
                    request,
                    intent.key(),
                    Err(tg::Failure::Unsupported),
                ),
                Command::Forward {
                    request,
                    ref ticket,
                    ..
                } if self.model.offline_fixture && ticket.strong_count() > 0 => {
                    self.model.ingest(
                        scope,
                        tg::Event::Forwarded {
                            request,
                            outcome: tg::ForwardOutcome::Sent,
                        },
                    );
                }
                Command::CopyMessageLink {
                    request, peer, id, ..
                } => {
                    // Only Telegram knows the public form.
                    let link = tg::MessageLink::private(peer, id);
                    let result = link.ok_or(tg::Failure::Unsupported);
                    self.model
                        .ingest(scope, tg::Event::MessageLink { request, result });
                }
                Command::CheckShot { request, .. } if self.model.offline_fixture => {
                    self.model.ingest(
                        scope,
                        tg::Event::ShotChecked {
                            request,
                            result: Ok(()),
                        },
                    );
                }
                Command::SharedHistory {
                    id,
                    ref request,
                    ref ticket,
                } => {
                    let result = if self.model.offline_fixture && ticket.strong_count() > 0 {
                        Ok(tg::shared_history::RawPage::lab(request))
                    } else {
                        Err(tg::Failure::Unsupported)
                    };
                    self.model
                        .ingest(scope, tg::Event::SharedHistory { id, result });
                }
                Command::SharedHistoryOpen {
                    id,
                    ref jump,
                    ref ticket,
                } => {
                    let result = if self.model.offline_fixture && ticket.strong_count() > 0 {
                        Ok(tg::shared_history::Context::lab(jump))
                    } else {
                        Err(tg::Failure::Unsupported)
                    };
                    self.model
                        .ingest(scope, tg::Event::SharedHistoryContext { id, result });
                }
                Command::Download {
                    ref document,
                    ref ticket,
                    ..
                } => {
                    crate::attachment::fixture::deliver(&mut self.model, document, ticket);
                }
                Command::Folders { ticket } => {
                    let (folders, metadata) = crate::folder_view::fixture(&self.model.dialogs);
                    let result = Ok(folders);
                    self.model.ingest(
                        scope,
                        tg::Event::Folders {
                            ticket,
                            result,
                            metadata,
                        },
                    );
                }
                Command::FolderPage { archived } => self.model.ingest(
                    scope,
                    tg::Event::Dialogs {
                        archived,
                        dialogs: vec![],
                        more: false,
                    },
                ),
                Command::FolderChats { ticket, ref peers } => {
                    // The only one behind the list which has messages.
                    let anna = Some(tg::PeerId(900_001)).filter(|peer| peers.contains(peer));
                    let found = anna.map(crate::model::fixture::contact_dialog);
                    let result = Ok((found.into_iter().collect(), vec![]));
                    self.model
                        .ingest(scope, tg::Event::FolderChats { ticket, result });
                }
                Command::NotifyDefaults => self.model.ingest(
                    scope,
                    tg::Event::NotifyDefaults(tg::NotifyDefaults {
                        users: Some(tg::dialog_mute::MuteSetting::Audible),
                        groups: Some(tg::dialog_mute::MuteSetting::Forever),
                        channels: Some(tg::dialog_mute::MuteSetting::Forever),
                        // Nobody in the list, so that no chat could still be
                        // Saved Messages.
                        owner: Some(tg::PeerId(900_000)),
                    }),
                ),
                Command::OpenModeration {
                    request, target, ..
                } => {
                    let result = if cfg!(test) && !self.model.offline_fixture {
                        Ok(tg::moderation::ModerationView::lab_fixture(
                            scope,
                            target.peer,
                        ))
                    } else {
                        Err(tg::Failure::Unsupported)
                    };
                    self.model
                        .ingest(scope, tg::Event::ModerationViewed { request, result })
                }
                Command::RemoveBasicMember { ref intent } => self.model.ingest(
                    scope,
                    tg::Event::ModerationRemoved {
                        request: intent.request(),
                        result: Err(tg::Failure::Unsupported),
                    },
                ),
                Command::Contacts { request } => {
                    let contacts = crate::contacts::lab::contacts(&self.model);
                    self.model
                        .ingest(scope, tg::Event::Contacts { request, contacts });
                }
                Command::Profile { request, peer, .. } => {
                    let result = crate::model::profile::stand::answer(peer);
                    self.model.ingest(
                        scope,
                        tg::Event::Profile {
                            request,
                            peer,
                            result,
                        },
                    );
                }
                Command::Person { request, ref ask } => {
                    let result = Ok(crate::contacts::lab::answer(&mut self.model, ask));
                    self.model
                        .ingest(scope, tg::Event::Person { request, result });
                }
                Command::PeerDialog { request, peer } => {
                    let dialog = crate::contacts::lab::dialog(&self.model, peer);
                    self.model
                        .ingest(scope, tg::Event::PeerDialog { request, dialog });
                }
                Command::CreateGroup {
                    request,
                    ref people,
                    ref title,
                    ref ticket,
                    ..
                } if ticket.strong_count() > 0 => {
                    let outcome = crate::model::fixture::group(request, title, people);
                    self.model
                        .ingest(scope, tg::Event::GroupCreation { request, outcome });
                }
                Command::CreateChannel {
                    request,
                    ref title,
                    ref ticket,
                    ..
                } if ticket.strong_count() > 0 => {
                    let outcome = crate::model::fixture::channel(request, title);
                    self.model
                        .ingest(scope, tg::Event::ChannelCreation { request, outcome });
                }
                Command::InviteToGroup {
                    request,
                    ref people,
                    ref ticket,
                    ..
                } if ticket.strong_count() > 0 => {
                    let outcome = crate::model::fixture::invitation(people);
                    self.model
                        .ingest(scope, tg::Event::GroupInvitation { request, outcome });
                }
                Command::History { peer, .. } => {
                    let empty = self
                        .model
                        .dialog(peer)
                        .is_some_and(|d| d.top_message.0 == 0);
                    let rows = if empty { 0 } else { 35 };
                    crate::model::fixture::populate(&mut self.model, peer, rows)
                }
                Command::Read {
                    peer,
                    request,
                    through,
                } => self.model.ingest(
                    scope,
                    tg::Event::Read {
                        peer,
                        request,
                        through,
                    },
                ),
                Command::InspectReaction {
                    request, peer, id, ..
                } => {
                    self.model.ingest(
                        scope,
                        tg::Event::ReactionOpened {
                            request,
                            peer,
                            id,
                            result: Err(tg::Failure::Unsupported),
                        },
                    );
                }
                Command::React {
                    request, peer, id, ..
                } => {
                    self.model.ingest(
                        scope,
                        tg::Event::Reacted {
                            request,
                            peer,
                            id,
                            result: Err(tg::Failure::Unsupported),
                        },
                    );
                }
                Command::SendQuote { request, peer, .. } => {
                    // This demonstration has no authoritative Telegram quote
                    // preflight. Never fabricate a sent quote in a live window.
                    self.model.ingest(
                        scope,
                        tg::Event::SendFailed {
                            peer,
                            request,
                            error: tg::Failure::Unsupported,
                        },
                    );
                }
                Command::Send {
                    options,
                    peer,
                    request,
                    ref text,
                    reply_to,
                    ..
                } => {
                    if let Err(error) = options.check_schedule() {
                        self.model.ingest(
                            scope,
                            tg::Event::SendFailed {
                                peer,
                                request,
                                error,
                            },
                        );
                        return;
                    }
                    let id = self.model.timelines[&peer]
                        .rows
                        .back()
                        .map_or(1, |m| m.id.0 + 1);
                    self.model.ingest(
                        scope,
                        tg::Event::Pending {
                            reply_to,
                            options,
                            request: Some(request),
                            peer,
                            random_id: i64::from(id),
                            text: text.clone(),
                        },
                    );
                    let random_id = i64::from(id);
                    if let Some(schedule_date) = options.schedule_date {
                        self.model.ingest(
                            scope,
                            tg::Event::ScheduleAccepted {
                                peer,
                                random_id,
                                schedule_date,
                            },
                        );
                        let time = crate::chats::schedule::label(schedule_date);
                        self.model.notice =
                            Some(format!("Стенд · выбрано {time}. Доставки не будет."));
                    } else {
                        self.model.ingest(
                            scope,
                            tg::Event::Sent {
                                peer,
                                random_id,
                                id: tg::MessageId(id),
                            },
                        );
                    }
                }
                Command::CheckEdit {
                    request,
                    peer,
                    id,
                    ref expected,
                    ref ticket,
                } => {
                    let valid = ticket.strong_count() > 0
                        && self.model.timelines.get(&peer).is_some_and(|t| {
                            t.rows.iter().any(|row| {
                                row.peer == peer
                                    && row.id == id
                                    && row.text == *expected
                                    && crate::actions::Change::eligible(row)
                            })
                        });
                    let result = if valid {
                        tg::Event::EditChecked { peer, id, request }
                    } else {
                        command.failure_scope().failed(tg::Failure::Changed)
                    };
                    self.model.ingest(scope, result);
                }
                Command::Edit {
                    peer,
                    id,
                    ref expected,
                    ref text,
                    ..
                } => {
                    if let Some(mut row) = self
                        .model
                        .timelines
                        .get(&peer)
                        .and_then(|t| {
                            t.rows
                                .iter()
                                .find(|v| v.id == id && v.outgoing && v.text == *expected)
                        })
                        .cloned()
                    {
                        row.text = text.clone();
                        row.edited = true;
                        self.model.ingest(scope, tg::Event::Message(row));
                    }
                }
                Command::CheckDeletion { .. } | Command::DeleteMessages { .. } => {
                    crate::chats::deletion::stand(&mut self.model, &command);
                }
                Command::Archive { peer, archived } => self
                    .model
                    .ingest(scope, tg::Event::Archived { peer, archived }),
                Command::PinDialog { peer, pinned } => self
                    .model
                    .ingest(scope, tg::Event::DialogPinned { peer, pinned }),
                Command::Mute {
                    request,
                    peer,
                    change,
                } => {
                    use tg::dialog_mute::{DialogMute, MuteSetting, UnixTime};
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::SystemTime::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs() as i64);
                    let mute = match change {
                        tg::MuteChange::Off => Ok(MuteSetting::Audible),
                        tg::MuteChange::Forever => Ok(MuteSetting::Forever),
                        tg::MuteChange::For(seconds) => UnixTime::new(now)
                            .and_then(|now| MuteSetting::for_duration(now, i64::from(seconds))),
                    };
                    let mute = mute.map_or(DialogMute::Unknown, DialogMute::Explicit);
                    let answer = tg::Event::Muted {
                        request,
                        peer,
                        result: Ok(mute),
                    };
                    self.model.ingest(scope, answer);
                }
                Command::MarkUnread {
                    request,
                    peer,
                    unread,
                } => self.model.ingest(
                    scope,
                    tg::Event::UnreadMarked {
                        request,
                        peer,
                        result: Ok(unread),
                    },
                ),
                Command::RemoveChat {
                    request,
                    peer,
                    ref ticket,
                    ..
                } => {
                    // Only an ordinary group stays in the list after leaving.
                    let group = self.model.dialog(peer).and_then(|d| d.group.as_deref());
                    let stays = matches!(group, Some(tg::GroupInfo::Active(group))
                        if group.kind == tg::GroupKind::Group);
                    let result = match ticket.strong_count() {
                        0 => Err(tg::Failure::Stale),
                        _ => Ok(!stays),
                    };
                    if result == Ok(false) {
                        let left = vec![(peer, tg::GroupInfo::Left.into())];
                        self.model.ingest(scope, tg::Event::Groups(left));
                    }
                    let answer = tg::Event::ChatRemoved {
                        request,
                        peer,
                        result,
                    };
                    self.model.ingest(scope, answer);
                }
                Command::ReadPins {
                    scope: sent,
                    pane,
                    request,
                    peer,
                    ref ticket,
                } if self.model.offline_fixture && sent == scope && ticket.strong_count() > 0 => {
                    let ids = crate::chats::pinned_bar::fixture_ids(&self.model, pane, peer);
                    let complete = ids.is_some();
                    self.model.ingest(
                        scope,
                        tg::Event::Pins {
                            scope,
                            pane,
                            request,
                            peer,
                            ids,
                            rows: vec![],
                            complete,
                            needs_refresh: false,
                            deferred: false,
                        },
                    );
                }
                Command::ClosePins {
                    scope: sent,
                    pane,
                    request,
                    peer,
                    ..
                } if self.model.offline_fixture && sent == scope => {
                    self.model.ingest(
                        scope,
                        tg::Event::Pins {
                            scope,
                            pane,
                            request,
                            peer,
                            ids: None,
                            rows: vec![],
                            complete: false,
                            needs_refresh: false,
                            deferred: false,
                        },
                    );
                }
                Command::GlobalSearch {
                    request,
                    ref query,
                    ref ticket,
                    ..
                } if self.model.offline_fixture && ticket.strong_count() > 0 => {
                    let answer = tg::Event::GlobalSearch {
                        redactions: Default::default(),
                        request,
                        rows: self.model.stand_found(query),
                        end: tg::GlobalSearchEnd::Complete,
                        hidden: false,
                        count: None,
                    };
                    self.model.ingest(scope, answer);
                }
                Command::Search {
                    peer,
                    request,
                    ref query,
                    before,
                } => self.model.fixture_find(peer, request, Some(query), before),
                Command::ForumTopics { key, ref ticket } => {
                    let result = chats::forum_topics::lab::reply(&self.model, key, ticket);
                    self.model
                        .ingest(scope, tg::Event::ForumTopics { key, result });
                }
                Command::ForumHistory { key, ref ticket } => {
                    let result = chats::forum_topics::lab::reply_history(&self.model, key, ticket);
                    self.model
                        .ingest(scope, tg::Event::ForumHistory { key, result });
                }
                Command::SearchContext {
                    peer,
                    request,
                    around,
                } => self.model.fixture_find(peer, request, None, Some(around)),
                Command::Answered {
                    request,
                    peer,
                    ref ids,
                } => {
                    let result = Ok(self.model.stand_answers(ids));
                    self.model.ingest(
                        scope,
                        tg::Event::Answered {
                            request,
                            peer,
                            result,
                        },
                    );
                }
                _ => (),
            }
            return;
        }
        self.desk.submitted(&command);
        let scope = command.failure_scope();
        let result = self
            .client
            .as_ref()
            .ok_or(tg::Failure::Offline)
            .and_then(|c| c.submit(self.model.scope, command));
        if let Err(e) = result {
            self.desk.deliver(&mut self.model, scope.failed(e));
        }
    }

    fn worker_lost(&mut self, ctx: &egui::Context, error: tg::Failure) {
        self.model.bot_callback.retire();
        self.model.forward_selection.revoke();
        self.cloud_draft.revoke();
        self.model.shared_history_cancel();
        crate::chats::pinned_bar::close_all(&mut self.model);
        crate::chats::revoke_inline_copy(ctx);
        // No more completions can arrive. Apply the offline transition before
        // exposing reconnect so cached rows, requests and consent are revoked.
        self.client = None;
        // The next worker starts without these facts and tells only news.
        self.model.forget_facts();
        self.player = Default::default();
        self.login_form = Default::default();
        forget_inputs(ctx);
        self.change_auth(ctx, Auth::Offline);
        self.desk.deliver(&mut self.model, tg::Event::Failed(error));
    }

    fn receive(&mut self, ctx: &egui::Context, event: tg::Event) {
        // poll_scoped has already checked the worker's exact active scope.
        // Observe every event, not just the value left after a whole batch.
        self.account_status.observe(self.model.scope, &event);
        self.sync_bot_callback(ctx);
        self.model.bot_callback.before_event(ctx, &event);
        self.sync_forward_selection(ctx);
        self.sync_self_profile(ctx);
        let event = match event {
            // Without chats there is nothing to keep.
            tg::Event::Repairing if !self.model.shows_chats() => tg::Event::Auth(Auth::Offline),
            event => event,
        };
        crate::chats::inline_copy_before_event(ctx, &event);
        self.cloud_draft.before_event(self.model.scope, &event);
        self.login_form.observe(&event);
        match event {
            tg::Event::Auth(auth) => self.change_auth(ctx, auth),
            tg::Event::Repairing => self.keep_chats(),
            tg::Event::SyncDelayed(true) => {
                self.self_profile.revoke();
                self.desk
                    .deliver(&mut self.model, tg::Event::SyncDelayed(true));
            }
            tg::Event::Owner(peer) => {
                self.self_profile_owner(peer);
                self.desk.deliver(&mut self.model, tg::Event::Owner(peer));
            }
            tg::Event::CloudDraftRead { request, result } => self.cloud_draft.receive(
                request.serial,
                request.current,
                cloud_draft::Receipt::Read(result),
            ),
            tg::Event::CloudDraftWritten { request, result } => self.cloud_draft.receive(
                request.serial,
                request.current,
                cloud_draft::Receipt::Write(result),
            ),
            tg::Event::CloudDraftHint(key) => self.cloud_draft.hint(key),
            tg::Event::SelfProfileIdentityUnavailable => self.self_profile_identity_failed(),
            tg::Event::SelfProfileRead { request, result } => self.self_profile_receipt(
                ctx,
                request,
                profile::self_edit_panel::Receipt::Read(result),
            ),
            tg::Event::SelfProfileSaved { request, result } => self.self_profile_receipt(
                ctx,
                request,
                profile::self_edit_panel::Receipt::Saved(result),
            ),
            event => self.desk.deliver(&mut self.model, event),
        }
        self.sync_bot_callback(ctx);
        self.sync_forward_selection(ctx);
        self.sync_self_profile(ctx);
        // Keep authorization boundaries sticky across the whole poll batch.
        crate::chats::reconcile_inline_copy(ctx, &self.model, true);
    }

    /// Whatever ends the chats goes through here, so that nothing of them
    /// stays beside an empty page.
    fn change_auth(&mut self, ctx: &egui::Context, auth: Auth) {
        // Manual disconnect and a stopped worker also take this route without
        // an ingress event, so their old positive account facts must retire.
        self.account_status
            .observe(self.model.scope, &tg::Event::Auth(auth));
        if auth != Auth::Authorized || self.model.auth != Auth::Authorized {
            self.model.bot_callback.retire();
            self.model.forward_selection.revoke();
            self.cloud_draft.reset_identity();
            self.self_profile.forget_identity();
        }
        if auth != Auth::Authorized {
            crate::chats::pinned_bar::close_all(&mut self.model);
            crate::chats::revoke_inline_copy(ctx);
        }
        // Refresh slot status without discarding a reorder in progress.
        self.overview.refresh();
        if self.model.shows_chats() && auth != Auth::Authorized {
            self.player = Default::default();
            forget_inputs(ctx);
        }
        self.entry.zeroize();
        self.page = self.page.after_auth(auth);
        self.desk.deliver(&mut self.model, tg::Event::Auth(auth));
    }

    /// The worker repairs the connection by itself. Whoever writes, reads or
    /// listens to music goes on.
    fn keep_chats(&mut self) {
        self.account_status
            .observe(self.model.scope, &tg::Event::Repairing);
        self.model.bot_callback.retire();
        self.model.forward_selection.revoke();
        self.cloud_draft.revoke();
        self.self_profile.forget_identity();
        let signing_out = self.desk.signs_out();
        self.overview.refresh();
        self.page = self.page.after_break();
        self.desk.deliver(&mut self.model, tg::Event::Repairing);
        if signing_out {
            self.model.warn(start::NOT_SIGNED_OUT);
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        self.sync_bot_callback(ctx);
        self.sync_forward_selection(ctx);
        self.cloud_draft_before_poll(ctx);
        self.sync_self_profile(ctx);
        self.sync_reaction_picker(ctx);
        self.revoke_moderation(ctx);
        chats::forum_topics::revoke_hidden(&mut self.model, self.settings.theme.streamer);
        // Raw Escape/focus/close revokes history before worker ingress, even
        // if another widget consumes Escape later this frame.
        if !ctx.input(chats::forum_history::active_frame) {
            self.model.forum_history.close();
        }
        // Never publish late topic labels while the protected UI is covered,
        // unfocused, or not showing this feature.
        if self.page != Page::Chats
            || self.pending.is_some()
            || self.protection.is_some()
            || self.shield.is_some()
            || self.joining
            || self.photo_viewer.is_open()
            || self.chat_modal_blocking()
            || !ctx.input(chats::forum_topics::active_frame)
        {
            chats::forum_topics::close(&mut self.model);
        } else {
            chats::forum_topics::check_surface(&mut self.model, self.settings.profile, false);
        }
        if let Some(rx) = &self.job {
            let res = match rx.try_recv() {
                Ok(res) => Some(res),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(_) => Some(Err("Фоновая операция прервана.".into())),
            };
            if let Some(res) = res {
                self.job = None;
                self.switch_ticket = None;
                match res {
                    Ok(Completion::Unlocked(local, prefs, report)) => {
                        self.wizard.refresh(*report);
                        self.local = Some(local);
                        self.settings = prefs;
                        self.pass_exists = true;
                        self.reset_proxy_input();
                        crate::chats::pinned_bar::close_all(&mut self.model);
                        crate::chats::revoke_inline_copy(ctx);
                        self.activate(self.settings.active);
                        self.start.opened();
                    }
                    Ok(Completion::Connected(client)) => {
                        let closed = self.model.closed_sharing.iter().copied();
                        client.closed(self.model.scope, closed);
                        self.client = Some(client);
                    }
                    Ok(Completion::Switched(selection)) => {
                        crate::chats::pinned_bar::close_all(&mut self.model);
                        crate::chats::revoke_inline_copy(ctx);
                        self.settings = selection.settings;
                        self.reset_slot(self.settings.active);
                        self.model
                            .stage_view(self.model.scope, selection.drafts, selection.view);
                        self.start.opened();
                    }
                    Ok(Completion::Plugins(pane)) => {
                        if self.page == Page::Settings && self.local.is_some() && !self.startup.lab
                        {
                            self.plugins = *pane;
                        }
                    }
                    Ok(Completion::Report) => self.diagnostics.saved(),
                    Ok(Completion::Locked | Completion::SwitchCancelled) => (),
                    Ok(Completion::Stopped) => (),
                    Err(e) => self.model.fail(e),
                }
            }
        }
        let mut saved = None;
        let mut prepared = None;
        if let Some(local) = &mut self.local {
            loop {
                let reply = match local.next_reply() {
                    Ok(Some(reply)) => reply,
                    Ok(None) => break,
                    Err(_) => {
                        self.save_error = true;
                        self.read_error |= !self.model.drafts_ready;
                        self.model.draft_changed |= self.draft_writes != 0;
                        self.draft_writes = 0;
                        self.latest_draft_scope = None;
                        self.model
                            .fail("Запись профиля прервана. Повторите сохранение.");
                        saved = saved.or_else(|| self.pending.take());
                        break;
                    }
                };
                match reply {
                    Reply::DraftSaved => {
                        // The writer is FIFO. A receipt for an older pair must
                        // never unblock a second send ahead of its own save.
                        self.draft_writes = self.draft_writes.saturating_sub(1);
                        if self.draft_writes == 0
                            && self.latest_draft_scope.take() == Some(self.model.scope)
                            && !self.model.draft_changed
                        {
                            if self.save_error {
                                // An explicit retry needs a new draft receipt,
                                // even when only the preferences write failed.
                                self.model.draft_changed = true;
                            } else {
                                self.model.confirm_saved_pairs();
                            }
                        }
                    }
                    Reply::Drafts(scope, drafts, view) if scope == self.model.scope => {
                        self.read_error = false;
                        self.model.stage_view(scope, drafts, view);
                    }
                    Reply::ReadError(scope) if scope == self.model.scope => {
                        self.read_error = true;
                        self.model
                            .fail("Не удалось прочитать черновики. Изменения заблокированы.");
                    }
                    Reply::Error(record) => {
                        self.save_error = true;
                        // A failed preference write must not create an empty
                        // draft record in an unbound, never-authorized slot.
                        if matches!(record, oblique_store::Record::Drafts(slot) if slot == self.settings.active)
                        {
                            self.draft_writes = self.draft_writes.saturating_sub(1);
                            self.model.draft_changed = true;
                        }
                        self.model.fail(
                            "Ошибка записи или чтения. Проверьте диск. Данные не подтверждены.",
                        );
                    }
                    Reply::Saved => saved = self.pending.take(),
                    Reply::Prepared(result) => {
                        saved = self.pending.take();
                        prepared = result.ok();
                    }
                    _ => (),
                }
            }
        }
        if let Some(action) = saved {
            self.complete(ctx, action, prepared);
            return;
        }
        if self.pending.is_some() {
            return;
        }
        if let Some(client) = &mut self.client {
            self.model.clock = client.clock();
            if self.model.auth == Auth::Qr {
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
        let mut cloud_draft_drained = false;
        for event_number in 0..64 {
            let Some(client) = &mut self.client else {
                break;
            };
            let event = match client.poll_scoped(self.model.scope) {
                Ok(Some(e)) => e,
                Ok(None) => {
                    cloud_draft_drained = true;
                    break;
                }
                Err(e) => {
                    self.worker_lost(ctx, e);
                    break;
                }
            };
            self.diagnostics.received(event_number == 63);
            self.sync_reaction_picker(ctx);
            self.revoke_moderation(ctx);
            self.receive(ctx, event);
            self.sync_reaction_picker(ctx);
            self.revoke_moderation(ctx);
            if event_number == 63 {
                ctx.request_repaint();
            }
        }
        self.cloud_draft_after_poll(ctx, cloud_draft_drained);
        // Auth transitions can redirect to Login or Chats without going
        // through the normal navigation buttons.
        if self.page != Page::Settings {
            self.plugins = Default::default();
        }
        if self.page != Page::About {
            self.report_picker = None;
        }
        self.updates.poll(self.page == Page::About);
        let result = self.wizard.poll();
        if let Some(wizard::Action::Restored(settings)) = result {
            self.settings = *settings;
        } else if let Some(wizard::Action::Changed {
            previous,
            undo,
            patch,
        }) = result
        {
            let profile = self.wizard.current.as_ref();
            let restored = self.settings.apply_change(
                previous.as_deref(),
                profile,
                undo,
                patch.as_ref(),
                self.local.is_some(),
            );
            #[cfg(feature = "lab")]
            if self.startup.lab {
                crate::chats::pinned_bar::close_all(&mut self.model);
                crate::chats::revoke_inline_copy(ctx);
                self.lab_drafts.clear();
                self.settings.slots = profile
                    .map(|p| p.slots().iter().map(|&n| u64::from(n) + 1).collect())
                    .unwrap_or_else(|| vec![1]);
                self.settings.active = profile
                    .and_then(|p| p.active())
                    .map_or(1, |n| u64::from(n) + 1);
                self.model = Model::new(Scope {
                    account: AccountId(self.settings.active),
                    generation: self.model.scope.generation + 1,
                });
                self.account_status = Default::default();
            }
            if !restored {
                self.wizard.report_only_notice();
            } else if self.local.is_some() {
                // The journal has been published, but the encrypted preferences
                // may still be queued. Wait for the FIFO acknowledgement
                // before showing success or accepting another change.
                self.defer(AfterSave::ConfirmProfile);
            } else {
                self.dirty(ctx);
            }
        }
        // Until the wizard reply is consumed the UI may still hold the
        // previous checkpoint, even after a successful durable restore.
        if !self.save_error
            && !self.wizard.busy()
            && let Some(deadline) = self.save_at
        {
            let now = Instant::now();
            if now >= deadline {
                self.save();
            } else {
                ctx.request_repaint_after(deadline - now);
            }
        }
        self.advance_protection(ctx);
    }
    fn about(&mut self, ui: &mut Ui, p: Palette) {
        ui.heading("Oblique");
        ui.label(format!(
            "Версия {} • GPL-3.0-or-later",
            env!("CARGO_PKG_VERSION")
        ));
        ui.label("Независимый неофициальный клиент Telegram на Rust для Windows и macOS.");
        ui.strong("Авторы и сопровождающие");
        ui.label("@matveykurtov и @cocainemodel");
        ui.label("Сведения об авторах сторонних компонентов см. в THIRD_PARTY_NOTICES.md.");
        ui.label("github.com/folzy1092/Oblique");
        ui.label("Лицензия и уведомления включены в исходный код и сборку.");
        if let Some(picker) = &mut self.report_picker {
            if let std::task::Poll::Ready(selection) = picker.show(ui) {
                self.report_picker = None;
                if let Some((report, path)) = selection {
                    self.run(ui.ctx(), move || {
                        report.save_to(&path).map_err(crate::errors::migration)?;
                        Ok(Completion::Report)
                    });
                }
            }
            return;
        }
        if !self.updates.busy()
            && !self.updates.picking()
            && let Some(report) = ui
                .collapsing("Диагностика интерфейса", |ui| {
                    self.diagnostics.ui(ui, self.startup.lab)
                })
                .body_returned
                .flatten()
        {
            self.report_picker = Some(crate::picker::Picker::new(ui.ctx(), async move {
                let file = rfd::AsyncFileDialog::new()
                    .set_title("Сохранить локальный отчёт")
                    .add_filter("Измерения Oblique", &["obliquediag"])
                    .set_file_name("ui.obliquediag")
                    .save_file()
                    .await?;
                Some((report, file.path().to_owned()))
            }));
            return;
        }
        if !self.startup.lab {
            self.updates.ui(ui, self.startup.root.join("updates"));
            if self.updates.busy() {
                return;
            }
        }
        if p.action(ui, "Назад", false).clicked() {
            self.back();
        }
    }
    fn settings(&mut self, ui: &mut Ui, p: Palette) {
        ui.heading("Настройки");
        if self.self_profile_settings(ui, p) {
            return;
        }
        ui.strong("Оформление");
        let mut dirty = false;
        ui.horizontal_wrapped(|ui| {
            for mode in Mode::ALL {
                if ui
                    .selectable_label(self.settings.theme.mode == mode, mode.name())
                    .clicked()
                {
                    let before = self.settings.theme;
                    self.settings.theme.select_mode(mode);
                    dirty |= before != self.settings.theme;
                }
            }
        });
        ui.horizontal(|ui| {
            for (night, title) in [
                (None, "Система"),
                (Some(false), "Светлая"),
                (Some(true), "Тёмная"),
            ] {
                dirty |= ui
                    .selectable_value(&mut self.settings.theme.night, night, title)
                    .changed();
            }
        });
        ui.horizontal(|ui| {
            dirty |= ui
                .color_edit_button_srgb(&mut self.settings.theme.accent)
                .changed();
            ui.label("Акцент");
            for rgb in [
                [166, 151, 156],
                [213, 117, 73],
                [80, 128, 179],
                [147, 87, 196],
            ] {
                if ui
                    .add(
                        egui::Button::new("")
                            .min_size(vec2(26., 26.))
                            .corner_radius(13)
                            .fill(Color32::from_rgb(rgb[0], rgb[1], rgb[2])),
                    )
                    .on_hover_text("Выбрать цвет")
                    .clicked()
                {
                    self.settings.theme.accent = rgb;
                    dirty = true;
                }
            }
        });
        if self.settings.theme.mode == Mode::Glass {
            dirty |= ui
                .add(
                    egui::Slider::new(&mut self.settings.theme.opacity, 20..=95)
                        .text("Плотность стекла"),
                )
                .on_hover_text("Поверх обоев Studio подложка сообщения может стать плотнее, чтобы текст и время оставались читаемыми.")
                .changed();
        }
        if self.settings.theme.mode == Mode::Glass {
            dirty |= ui
                .add(
                    egui::Slider::new(&mut self.settings.theme.panel_opacity, 15..=85)
                        .text("Плотность панелей"),
                )
                .changed();
            dirty |= ui
                .checkbox(
                    &mut self.settings.theme.unified_background,
                    "Единый фон в режиме стекла",
                )
                .changed();
            dirty |= ui
                .checkbox(
                    &mut self.settings.theme.glass_border,
                    "Обводка стеклянных панелей и сообщений",
                )
                .changed();
        }
        if self.settings.theme.mode != Mode::Classic {
            dirty |= ui
                .add(egui::Slider::new(&mut self.settings.theme.radius, 3..=28).text("Скругление"))
                .changed();
        }
        dirty |= ui
            .checkbox(&mut self.settings.compact, "Компактный список")
            .changed();
        dirty |= ui
            .checkbox(&mut self.settings.quick, "Панель быстрых чатов")
            .changed();
        dirty |= ui
            .checkbox(&mut self.settings.profile, "Сведения о чате справа")
            .changed();
        dirty |= account_keys::setting(ui, &mut self.settings.account_keys);
        dirty |= self.settings.theme.navigation.edit(ui);
        if !self.settings.theme.atmospheric_background() && self.settings.wallpaper.is_active() {
            ui.weak("Выбранные обои сохранятся. В чате они видны в режиме MD3 Expressive и в режиме стекла с единым фоном.");
        }
        dirty |= self.wallpaper.settings_ui(
            ui,
            &mut self.settings.wallpaper,
            self.settings.theme.accent,
            p.dark,
            p.motion,
        );
        #[cfg(feature = "lab")]
        if self.startup.lab {
            oblique_supporters::preview(ui, p.primary);
        }
        ui.collapsing("Аватары", |ui| {
            ui.horizontal_wrapped(|ui| {
                for kind in 0..crate::avatar::LABELS.len() {
                    let name = crate::avatar::label(kind as u8, self.settings.theme.avatar_corners);
                    let (rect, response) =
                        ui.allocate_exact_size(Vec2::splat(39.), egui::Sense::click());
                    let selected = kind == usize::from(self.settings.theme.shape);
                    crate::avatar::draw(
                        ui,
                        rect.center(),
                        15.,
                        kind as u8,
                        self.settings.theme.avatar_corners,
                        p.rotation.filter(|_| selected),
                        if selected { p.primary } else { p.muted },
                    );
                    response
                        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                    if response.on_hover_text(name).clicked() {
                        self.settings.theme.shape = kind as u8;
                        dirty = true;
                    }
                }
            });
            dirty |= crate::avatar::corner_control(ui, &mut self.settings.theme);
            dirty |= ui
                .checkbox(&mut self.settings.theme.spin, "Вращать форму аватара")
                .changed();
        });
        dirty |= ui
            .checkbox(
                &mut self.settings.theme.seconds,
                "Показывать секунды в сообщениях",
            )
            .changed();
        let mut load = !self.settings.photos_by_hand;
        dirty |= ui
            .checkbox(&mut load, "Загружать фотографии автоматически")
            .on_hover_text("Иначе фотография загрузится после щелчка по ней.")
            .changed();
        self.settings.photos_by_hand = !load;
        ui.collapsing("Ввод и правки", |ui| {
            dirty |= crate::chat_keys::enter::controls(ui, &mut self.settings.enter_sends);
            dirty |= ui
                .checkbox(
                    &mut self.settings.theme.chars_counter,
                    "Счётчик символов при вводе",
                )
                .changed();
            dirty |= ui
                .checkbox(
                    &mut self.settings.theme.edited_icon,
                    "Значок вместо подписи «изм.»",
                )
                .changed();
            dirty |= self.settings.theme.tail_control(ui);
        });
        ui.collapsing("Двойной щелчок по сообщению", |ui| {
            dirty |= self.settings.theme.double_click_controls(ui);
        });
        ui.collapsing("Панели и анимация", |ui| {
            dirty |= self.settings.theme.list_controls(ui);
            dirty |= ui
                .checkbox(
                    &mut self.settings.theme.hide_avatars,
                    "Скрыть аватары в списке",
                )
                .changed();
            dirty |= ui
                .checkbox(&mut self.settings.theme.compact_rail, "Узкое боковое меню")
                .changed();
            dirty |= ui
                .checkbox(
                    &mut self.settings.theme.quick_names,
                    "Имена в быстрых чатах",
                )
                .changed();
            dirty |= ui
                .checkbox(
                    &mut self.settings.theme.rounded_selection,
                    "Скруглять выделение",
                )
                .changed();
            dirty |= self.settings.theme.motion_controls(ui);
        });
        dirty |= self.notice_settings(ui);
        dirty |= idle_lock::controls(ui, &mut self.settings.auto_lock);
        ui.strong("Безопасность сообщений");
        dirty |= self.settings.theme.streamer.controls(ui);
        dirty |= ui
            .checkbox(
                &mut self.settings.paste_guard,
                "Спрашивать перед отправкой паролей и ключей",
            )
            .changed();
        ui.weak("Проверка проходит на этом устройстве. Возможные секреты не сохраняются в черновиках даже при отключённых предупреждениях.");
        if !self.startup.lab
            && self
                .wizard
                .current
                .as_ref()
                .is_some_and(|p| !p.presets().is_empty())
        {
            if self.client.is_none() {
                if p.action(ui, "Наборы настроек", false).clicked() {
                    self.go(Page::Wizard);
                }
            } else {
                ui.weak("Наборы настроек находятся в мастере переноса. Его открывает кнопка ниже.");
            }
        }
        if !self.startup.lab {
            ui.separator();
            if let Some(local) = &self.local
                && let Some(action) = ui
                    .collapsing("Карантин плагинов", |ui| {
                        self.plugins.ui(ui)
                    })
                    .body_returned
                    .flatten()
            {
                let store = local.store.clone();
                self.run(ui.ctx(), move || {
                    Ok(Completion::Plugins(Box::new(action.perform(store))))
                });
            }
            dirty |= self.network_controls(ui);
        }
        if dirty {
            self.dirty(ui.ctx());
        }
        if p.action(ui, "Готово", true).clicked() {
            self.back();
        }
        self.import_entry(ui, p);
        if p.action(ui, "О программе", false).clicked() {
            self.go(Page::About);
        }
        if self.local.is_some() && p.action(ui, "Заблокировать", false).clicked() {
            self.lock(ui.ctx());
        }
        if self.client.is_some() && self.model.shows_chats() {
            let held = self.model.held.is_some();
            if p.action(ui, "Отключиться от сети", false).clicked() {
                if held && self.job.is_none() {
                    // The worker answers only between two attempts.
                    self.stop_connection(ui.ctx());
                } else {
                    crate::chats::question::withdraw(&mut self.model);
                    self.start.hold();
                    self.submit(Command::Disconnect);
                }
                self.back();
            } else if !held && p.action(ui, "Завершить этот сеанс…", false).clicked()
            {
                self.go(Page::SignOut);
            }
        }
    }
    fn login(&mut self, ui: &mut Ui, p: Palette) {
        if matches!(self.model.auth, Auth::Offline | Auth::RestoreRejected) {
            ui.heading(format!("Место №{}", self.settings.active));
            if self.local.is_some() && self.wizard.mismatch(&self.settings) {
                ui.colored_label(p.danger, "Перенос не согласован с профилем. До подключения проверьте настройки и предупреждения перед отправкой.");
                if self.client.is_none() && p.action(ui, "Проверить перенос", false).clicked()
                {
                    self.go(Page::Wizard);
                    return;
                }
            }
            use crate::roster::OfflineStatus::{Failed, Known, Waiting};
            use oblique_store::LocalStatus::{Bound, MissingOwner, SessionRecord, Unbound};
            let status = if self.model.auth == Auth::Offline {
                self.local
                    .as_ref()
                    .map(|local| self.overview.offline_status(local, self.settings.active))
            } else {
                None
            };
            if let Some(status) = &status {
                ui.label(match status {
                    Known(Unbound) => "Место свободно. Вход не выполнен.",
                    Known(Bound) => "После выхода здесь может войти только прежний владелец.",
                    Known(SessionRecord) => {
                        "Есть запись Oblique. Telegram проверит сеанс при подключении."
                    }
                    Known(MissingOwner) => {
                        "Нет привязки владельца. Выберите другое место в «Аккаунтах»."
                    }
                    Failed => "Не удалось проверить запись Oblique. Откройте «Аккаунты».",
                    Waiting => "Проверяем локальную запись Oblique…",
                });
            }
            ui.weak("Действующие сеансы останутся в прежнем клиенте. Для подключения нужны параметры API Oblique в системном хранилище.");
            let pending_proxy = self.proxy_edited();
            if pending_proxy {
                ui.colored_label(
                    p.danger,
                    "Сохраните или отмените правку прокси в настройках сети.",
                );
            } else {
                ui.horizontal(|ui| {
                    ui.weak("Сеть");
                    ui.label(self.route_label());
                });
            }
            if !pending_proxy && self.model.auth == Auth::RestoreRejected && self.client.is_some() {
                ui.push_id(("new-login", self.model.scope.generation), |ui| {
                    ui.collapsing("Войти заново в тот же аккаунт", |ui| {
                        ui.label("Telegram отклонил сохранённый сеанс Oblique. Новый вход заменит его только после проверки прежнего владельца. Черновики и очередь отправки сохранятся.");
                        ui.weak("Если выбрать другой аккаунт, Telegram может создать для него отдельный сеанс. Проверьте «Устройства» в Telegram.");
                        if p.action(ui, "Подтвердить новый вход", false).clicked() {
                            self.start.by_hand(self.settings.active);
                            self.submit(Command::Reauthorize);
                        }
                    });
                });
            }
            let unavailable = matches!(status, Some(Known(MissingOwner) | Failed));
            if !self.show_attempt(ui, p) && !unavailable && !pending_proxy {
                ui.add_enabled_ui(!matches!(status, Some(Waiting)), |ui| {
                    if self.client.is_none() {
                        if p.action(ui, "Подключиться к Telegram", true).clicked() {
                            self.start.by_hand(self.settings.active);
                            self.dial(ui.ctx(), Command::Connect);
                        }
                    } else if p.action(ui, "Повторить подключение", true).clicked()
                    {
                        self.connect_now();
                    }
                });
            }
            if p.action(ui, "Аккаунты", unavailable).clicked() {
                self.go(Page::Accounts);
            }
            if self.local.is_some() && p.action(ui, "Локальный плеер", false).clicked()
            {
                self.go(Page::Player);
            }
            if p.action(ui, "Настройки", false).clicked() {
                self.go(Page::Settings);
            }
            if p.action(ui, "Заблокировать", false).clicked() {
                self.lock(ui.ctx());
            }
            return;
        }
        if let Some(command) = self
            .login_form
            .show(ui, p, &mut self.model, &mut self.entry)
        {
            let result = self
                .client
                .as_ref()
                .filter(|_| !self.startup.lab)
                .ok_or(tg::Failure::Offline)
                .and_then(|client| client.submit(self.model.scope, command));
            if let Err(error) = result {
                self.login_form = Default::default();
                self.model
                    .ingest(self.model.scope, tg::Event::Failed(error));
            }
        }
    }
    fn unlock(&mut self, ui: &mut Ui, p: Palette) {
        let create = !self.pass_exists;
        ui.heading(if create {
            "Защита профиля Oblique"
        } else {
            "Открыть Oblique"
        });
        if create && let Some(setup) = self.setup.as_mut() {
            setup.show(ui, p);
            if setup.editing() {
                return;
            }
        }
        ui.label(
            "Локальная парольная фраза защищает данные на этом устройстве. Никому её не сообщайте.",
        );
        let field = egui::Id::unique("local-pass");
        // A lock forgets the state. A hidden window has not drawn it since.
        let opened = ui.ctx().read_response(field).is_none()
            || TextEdit::load_state(ui.ctx(), field).is_none();
        let pass = ui.add_sized(
            [ui.available_width(), 40.],
            TextEdit::singleline(&mut *self.entry)
                .id(field)
                .password(true)
                .char_limit(1024)
                // It would also take the focus away from an empty field.
                .return_key(None)
                .hint_text("Локальная фраза"),
        );
        if opened && !create {
            pass.request_focus();
        }
        let enter = !create
            && pass.has_focus()
            && !self.entry.is_empty()
            && ui.input(|i| {
                i.events.iter().any(|event| {
                    matches!(event, egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, modifiers, .. }
                        if modifiers.is_none())
                })
            });
        clear_undo(pass);
        if create {
            clear_undo(
                ui.add_sized(
                    [ui.available_width(), 40.],
                    TextEdit::singleline(&mut *self.repeat)
                        .id_salt("repeat")
                        .password(true)
                        .char_limit(1024)
                        .hint_text("Повторите фразу"),
                ),
            );
            ui.label(
                "Минимум 12 символов. Без фразы восстановить зашифрованный профиль не получится.",
            );
        }
        if p.action(
            ui,
            if create {
                "Создать локальный профиль"
            } else {
                "Разблокировать"
            },
            true,
        )
        .clicked()
            || enter
        {
            if create && (self.entry.chars().count() < 12 || self.entry != self.repeat) {
                self.model
                    .fail("Проверьте длину фразы и совпадение обоих полей.");
            } else {
                let pass = std::mem::take(&mut self.entry);
                self.repeat.zeroize();
                let root = self.startup.root.clone();
                let mut initial = if create && self.setup.is_none() {
                    Settings::default()
                } else {
                    self.settings.clone()
                };
                if let Some(setup) = &self.setup
                    && (!create
                        || self.local.is_some()
                        || self.startup.lab
                        || !setup.initialize(&mut initial))
                {
                    self.model
                        .fail("Состав профиля изменился. Откройте мастер заново.");
                    return;
                }
                let expected =
                    (create && self.setup.is_some()).then(|| self.wizard.current.clone());
                let ctx = ui.ctx().clone();
                self.run(ui.ctx(), move || {
                    let destination = root.join("import");
                    let open = |settings| Local::unlock(&root, pass, create, settings, ctx);
                    let result = if let Some(selected) = expected {
                        oblique_migration::with_selection_history(
                            &destination,
                            selected.as_ref(),
                            |history| {
                                initial.prepare_first_undo(history)?;
                                Ok(open(initial))
                            },
                        )
                        .map_err(crate::errors::migration)?
                    } else if create {
                        oblique_migration::with_fresh_vault(&destination, || open(initial))
                            .map_err(crate::errors::migration)?
                    } else {
                        open(initial)
                    };
                    let (local, prefs) = result.map_err(crate::errors::storage)?;
                    let report = oblique_migration::reopen_for_vault(
                        &destination,
                        prefs.applied_selection(),
                    );
                    Ok(Completion::Unlocked(local, prefs, Box::new(report)))
                });
            }
        }
        if create && ui.button("Назад").clicked() {
            self.go(if self.setup.is_some() {
                Page::Wizard
            } else {
                Page::Welcome
            });
        }
    }
    fn accounts(&mut self, ui: &mut Ui, p: Palette) {
        ui.heading("Аккаунты");
        ui.label("При переключении Oblique закрывает соединение с предыдущим аккаунтом. Его сеанс сохраняется.");
        if let Some(local) = &self.local {
            use crate::roster::Choice;
            let available = self.settings.available();
            let worker = self.client.as_ref().map(|client| {
                let link = client.link();
                #[cfg(test)]
                let link = self.start.link.unwrap_or(link);
                (client.scope(), link)
            });
            let current = crate::roster::current::Current::observe(
                self.settings.active,
                &self.model,
                &self.account_status,
                worker,
                self.pending.is_some()
                    || self.job.is_some()
                    || self.protection.is_some()
                    || self.shield.is_some()
                    || self.joining
                    || self.desk.screen_locked
                    || self.confirm_exit,
                self.settings.theme.streamer.on(),
                desktop::server_time(&self.model),
            );
            let choice = self.overview.show(
                ui,
                p,
                local,
                crate::roster::View {
                    slots: &self.settings.slots,
                    active: self.settings.active,
                    can_add: !self.startup.lab && available.is_some(),
                    current,
                },
            );
            match choice {
                Some(Choice::Switch(slot)) if slot != self.settings.active => {
                    self.switch(ui.ctx(), slot);
                }
                Some(Choice::Switch(_) | Choice::Back) => self.back(),
                Some(Choice::SaveOrder(order)) => {
                    self.settings.slots = order;
                    self.overview = Default::default();
                    self.defer(AfterSave::ConfirmProfile);
                    ui.ctx().request_repaint();
                }
                Some(Choice::Add) if let Some(slot) = available => {
                    self.defer(AfterSave::Add(slot));
                    ui.ctx().request_repaint();
                }
                _ => (),
            }
            return;
        }
        // The isolated visual lab has no unlocked database to inspect.
        for slot in self.settings.slots.clone() {
            if p.action(
                ui,
                &format!("Аккаунт №{slot}"),
                slot == self.settings.active,
            )
            .clicked()
            {
                if slot == self.settings.active {
                    self.back();
                } else {
                    self.switch(ui.ctx(), slot);
                }
                return;
            }
        }
        if ui.button("Назад").clicked() {
            self.back();
        }
    }

    fn card(&mut self, ui: &mut Ui, p: Palette) {
        // Leave an active worker's cancellation button reachable. A stopped
        // writer must never make a journal receipt look like a saved vault.
        if self.save_error
            && self.local.is_some()
            && matches!(self.page, Page::Wizard | Page::Accounts)
            && !self.wizard.busy()
        {
            ui.heading(if self.page == Page::Wizard {
                "Перенос настроек"
            } else {
                "Аккаунты"
            });
            ui.colored_label(p.danger, "Запись профиля не подтверждена.");
            ui.label("Чтобы продолжить, нажмите «Повторить запись» вверху окна. Затем проверьте настройки и выбранное место.");
            if p.action(ui, "Назад", false).clicked() {
                self.back();
            }
            return;
        }
        if self.job.is_some() {
            ui.spinner();
            ui.label("Обработка запроса…");
            return;
        }
        match self.page {
            Page::Welcome => {
                ui.vertical_centered(|ui| {
                    ui.image((self.logo.id(), Vec2::splat(88.)));
                    ui.label(RichText::new("Oblique").size(34.).strong());
                    ui.label(
                        RichText::new("Неофициальный клиент Telegram")
                            .size(16.)
                            .color(p.muted),
                    );
                });
                ui.add_space(15.);
                if self.wizard.current.is_some() {
                    ui.label("Настройки уже перенесены. Откройте мастер, чтобы продолжить или откатить перенос. При выборе нового профиля сохранённый отчёт останется доступен.");
                }
                let label = if self.wizard.current.is_some() {
                    "Открыть отчёт о переносе"
                } else {
                    "Открыть мастер переноса"
                };
                if p.action(ui, label, true).clicked() {
                    self.go(Page::Wizard);
                }
                if p.action(ui, "Начать с нуля", false).clicked() {
                    #[cfg(feature = "lab")]
                    if self.startup.lab {
                        self.settings.slots = vec![1];
                        self.lab_select(1);
                        return;
                    }
                    self.go(Page::Unlock);
                }
                ui.add_space(7.);
                ui.label(RichText::new("Тестовая версия. Перенос авторизации пока недоступен. Используйте только синтетические данные.").color(p.muted));
                if ui.link("О программе").clicked() {
                    self.go(Page::About);
                }
            }
            Page::Unlock => self.unlock(ui, p),
            Page::Wizard => {
                let action = self.wizard.render(
                    ui,
                    p,
                    self.startup.root.join("import"),
                    self.startup.lab,
                    &self.settings,
                    !self.pass_exists && !self.startup.lab,
                );
                if let Some(wizard::Action::FinishUndo) = action
                    && !self.save_error
                    && let Some(local) = self.local.as_ref()
                {
                    self.wizard.finish_undo(
                        ui.ctx(),
                        self.startup.root.join("import"),
                        &self.settings,
                        local.restorer(),
                    );
                } else if let Some(wizard::Action::Return { proceed }) = action {
                    if !proceed {
                        self.back();
                        return;
                    }
                    #[cfg(feature = "lab")]
                    if self.startup.lab && self.wizard.current.is_some() {
                        self.lab_select(self.settings.active);
                        return;
                    }
                    if !self.startup.lab
                        && !self.pass_exists
                        && self.local.is_none()
                        && self.wizard.current.is_some()
                    {
                        self.setup = Some(Default::default());
                        self.go(Page::Unlock);
                    } else {
                        self.back();
                    }
                }
            }
            Page::Accounts => self.accounts(ui, p),
            Page::Contacts => {
                use crate::contacts::Choice;
                match crate::contacts::show(ui, &mut self.model, p) {
                    Some(Choice::Open(peer)) if self.model.open_contact(peer) => {
                        self.go(Page::Chats);
                    }
                    Some(Choice::Back) => self.back(),
                    _ => (),
                }
            }
            Page::Login => self.login(ui, p),
            Page::Settings => self.settings(ui, p),
            Page::About => self.about(ui, p),
            Page::SignOut => {
                ui.heading(format!("Завершить сеанс №{}?", self.settings.active));
                ui.label("Для этого аккаунта в Oblique потребуется новый вход в Telegram. Локальные черновики сохранятся. Другие сеансы остаются открыты.");
                if meant(&p.action(ui, "Отмена", true)) {
                    self.back();
                }
                if self.model.auth == Auth::Authorized && self.client.is_some() {
                    let end = |ui: &mut Ui| {
                        let ready = settled(ui.ctx(), "sign-out");
                        ui.add_enabled_ui(ready, |ui| p.action(ui, "Завершить этот сеанс", false))
                            .inner
                    };
                    if !self.model.pending.is_empty() || !self.model.send_requested.is_empty() {
                        ui.label("Сначала проверьте неподтверждённые сообщения.");
                    } else if pressed(&end(ui)) {
                        self.model.drop_group();
                        crate::chats::question::withdraw(&mut self.model);
                        self.model.drop_channel();
                        self.model.drop_invite();
                        self.submit(Command::Logout);
                        self.back();
                    }
                }
            }
            Page::Player => {
                if ui.button("Назад").clicked() {
                    self.back();
                    return;
                }
                if self.local.is_some() && !self.startup.lab {
                    self.player.ui(ui);
                } else {
                    ui.label("Стенд не открывает файлы из личных папок.");
                }
            }
            Page::Chats => (),
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.sync_bot_callback(ctx);
        self.sync_forward_selection(ctx);
        self.revoke_call_decline(ctx);
        self.diagnostics.begin_frame();
        self.sync_self_profile(ctx);
        if ctx.input(chats::message_link::left) {
            chats::message_link::interrupt(&mut self.model);
        }
        // A window which nobody sees draws no question which could end itself.
        if self.unseen(ctx) {
            chats::question::close(&mut self.model);
        }
        // A privacy boundary may be observed in logic even when eframe skips
        // the UI, or focus may leave and return within the same raw batch.
        self.photo_viewer_revoke |= self.desk.screen_locked
            || self.unseen(ctx)
            || ctx.input(|i| {
                !chats::active_window(i)
                    || !i.raw.focused
                    || i.viewport().focused == Some(false)
                    || i.viewport().minimized == Some(true)
                    || i.raw
                        .events
                        .iter()
                        .any(|e| matches!(e, egui::Event::WindowFocused(false)))
                    || i.events
                        .iter()
                        .any(|e| matches!(e, egui::Event::WindowFocused(false)))
            });
        self.lock_when_idle(ctx);
        self.follow_signals(ctx);
        self.photo_viewer_revoke |= self.desk.screen_locked || self.unseen(ctx);
        self.sync_text_selection(ctx);
        self.sync_reaction_picker(ctx);
        self.model.away = self.desk.screen_locked || !self.idle.attended();
        // A prepared selection may already be waiting. Record protection
        // before polling so this frame cannot start publishing it first.
        if self.close_to_tray(ctx) {
            // The program goes on without its window.
        } else if ctx.input(|i| i.viewport().close_requested())
            && !self.joining
            && (self.job.is_some()
                || self.wizard.busy()
                || self.local.is_some()
                || self.updates.busy())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.request_protection(ctx, AfterSave::Close);
        } else if (self.local.is_some() || (self.page == Page::Unlock && self.job.is_some()))
            && self.shield.is_none()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::L))
        {
            self.lock(ctx);
        }
        self.sync_inline_copy(ctx);
        if self.page != Page::Chats
            || self.settings.theme.streamer.on()
            || self.desk.screen_locked
            || self.unseen(ctx)
            || self.pending.is_some()
            || self.protection.is_some()
            || self.shield.is_some()
            || self.joining
            || self.photo_viewer.is_open()
            || crate::chats::privacy_lost(ctx)
        {
            crate::chats::pinned_bar::close_all(&mut self.model);
            crate::chats::revoke_inline_copy(ctx);
        } else {
            crate::chats::pinned_bar::reconcile_before_poll(
                &mut self.model,
                self.settings.theme.streamer,
                crate::chats::pinned_bar::viewport_width(ctx),
            );
        }
        // A glance at another window leaves the search over all chats as it is.
        // Before other eyes and in the tray nothing of it stays.
        if self.page != Page::Chats
            || self.settings.theme.streamer.on()
            || self.desk.screen_locked
            || self.desk.hidden
            || ctx.input(|i| i.viewport().minimized == Some(true))
        {
            self.model.global_search.close();
        }
        crate::chats::global_search::tidy(ctx, &self.model);
        self.sync_self_profile(ctx);
        self.sync_forward_selection(ctx);
        let account = if self.photo_viewer.is_open()
            || self.chat_modal_blocking()
            || self.self_profile.blocking()
        {
            None
        } else {
            self.account_key(ctx)
        };
        self.revoke_shared_history(ctx);
        self.revoke_call_decline(ctx);
        self.sync_bot_callback(ctx);
        self.poll(ctx);
        self.sync_bot_callback(ctx);
        self.sync_forward_selection(ctx);
        self.sync_self_profile(ctx);
        // Before anything of the new events is drawn.
        if let Some(wait) = self.model.expire() {
            ctx.request_repaint_after(wait);
        }
        self.sync_inline_copy(ctx);
        self.sync_text_selection(ctx);
        self.sync_reaction_picker(ctx);
        self.model.previews.tidy();
        if self.model.stale_passes > 0 {
            // egui forgets the text of a row at the start of the second pass
            // without it. A hidden window has no pass unless it asks for one.
            self.model.stale_passes -= 1;
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint();
        }
        let unseen = self.unseen(ctx);
        self.photo_viewer.freeze(&mut self.model);
        self.model.loads.tidy(ctx, unseen);
        if let Some(account) = account {
            account.apply(self, ctx);
        }
        #[cfg(feature = "lab")]
        self.stand_calls(ctx);
        self.connect_by_itself(ctx);
        self.notify(ctx);
        self.work_unseen(ctx);
        crate::contacts::tidy(ctx, &mut self.model);
        // An unlocked or imported profile may have brought its own choice.
        self.settings.theme.streamer.protect(ctx);
    }
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.model.forum_topics.begin_frame();
        chats::forum_topics::revoke_hidden(&mut self.model, self.settings.theme.streamer);
        let ctx = ui.ctx().clone();
        self.sync_forward_selection(&ctx);
        self.sync_self_profile(&ctx);
        self.sync_inline_copy(&ctx);
        self.sync_text_selection(&ctx);
        self.sync_reaction_picker(&ctx);
        crate::chats::global_search::tidy(&ctx, &self.model);
        crate::streamer::Streamer::cover(&ctx);
        self.model.moderation_wanted = None;
        self.sync_bot_callback(&ctx);
        self.cloud_draft_protect_frame(&ctx);
        self.model.drawn = [None; 2];
        self.model.loads.begin(&ctx);
        let revoked = std::mem::take(&mut self.photo_viewer_revoke);
        let allowed = !revoked && self.photo_can_show(&ctx);
        let outcome =
            self.photo_viewer
                .draw(&ctx, &mut self.model, self.settings.theme.streamer, allowed);
        if outcome != crate::photo_viewer_egui::Outcome::Hidden {
            chats::forum_topics::close(&mut self.model);
            self.model.shared_history_cancel();
            self.model.text_selection.cover();
            crate::chats::reaction_picker::close_model(&mut self.model);
            crate::chats::pinned_bar::close_all(&mut self.model);
            self.model.typing.clear();
            match outcome {
                crate::photo_viewer_egui::Outcome::Showing => self.end_frame(&ctx, true, false),
                // Nobody needs its larger file any more. The chats say in the
                // next frame what they need.
                crate::photo_viewer_egui::Outcome::Dismissed => ctx.request_repaint(),
                // A lock may have closed it, and nothing leaves behind that.
                _ => self.tell_drawn(&ctx),
            }
            return;
        }
        // Not under an open photograph, so that the list behind it stays ready.
        self.model.previews.begin();
        self.model.shared_history_begin_frame();
        if self.pending.is_some() || self.protection.is_some() || self.joining {
            chats::forum_topics::close(&mut self.model);
            self.model.shared_history_cancel();
            self.tell_drawn(&ctx);
            // A panicking worker may not get to issue a repaint.
            ctx.request_repaint_after(Duration::from_millis(150));
            egui::CentralPanel::default().show(ui, |ui| {
                ui.centered_and_justified(|ui| ui.label("Сохранение…"));
            });
            return;
        }
        if let Some(action) = self.shield {
            chats::forum_topics::close(&mut self.model);
            self.model.shared_history_cancel();
            self.tell_drawn(&ctx);
            self.shield_ui(ui, action);
            return;
        }
        if self.skip_picture(&ctx) {
            chats::forum_topics::close(&mut self.model);
            self.model.shared_history_cancel();
            return;
        }
        if self.self_profile.blocking() {
            let p = self
                .settings
                .theme
                .palette(ctx.system_theme().is_none_or(|t| t == egui::Theme::Dark));
            p.apply(ui);
            egui::CentralPanel::default()
                .frame(Frame::new().fill(p.surface))
                .show(ui, |_| {});
            self.show_self_profile(&ctx);
            self.end_frame(&ctx, true, false);
            return;
        }
        if self.model.forward_selection.blocking() && self.page == Page::Chats {
            // The source is genuinely rendered by the native selection panel,
            // but hidden ordinary chats must not publish reads or typing.
            let p = self
                .settings
                .theme
                .palette(ctx.system_theme().is_none_or(|t| t == egui::Theme::Dark));
            p.apply(ui);
            let allowed = self.forward_selection_allowed(&ctx);
            egui::CentralPanel::default()
                .frame(Frame::new().fill(p.surface).inner_margin(8))
                .show(ui, |ui| {
                    chats::forward::selection::host::show_model(ui, &mut self.model, p, allowed);
                });
            self.model.drawn = [None; 2];
            self.end_frame(&ctx, false, false);
            return;
        }
        if self.model.reaction_picker.blocking() && self.page == Page::Chats {
            // Modal owns the entire frame; no background chat read, typing,
            // shortcuts or old popup release may reach an underlying row.
            self.model.text_selection.cover();
            self.model.shared_history_cancel();
            chats::forum_topics::close(&mut self.model);
            crate::chats::pinned_bar::close_all(&mut self.model);
            crate::chats::revoke_inline_copy(&ctx);
            self.model.typing.clear();
            let p = self
                .settings
                .theme
                .palette(ctx.system_theme().is_none_or(|t| t == egui::Theme::Dark));
            p.apply(ui);
            egui::CentralPanel::default()
                .frame(Frame::new().fill(p.surface))
                .show(ui, |_| {});
            let command = crate::chats::reaction_picker::show_model(&mut self.model, &ctx);
            // Refresh rotates the lease. The shared end-frame publishes that
            // witness before dispatch, while the closing frame stays blank.
            if let Some(command) = command {
                self.model.commands.push(command);
            }
            self.end_frame(&ctx, false, true);
            return;
        }
        if chats::moderation::blocking(&self.model) && self.page == Page::Chats {
            chats::forum_topics::close(&mut self.model);
            self.model.shared_history_cancel();
            chats::pinned_bar::close_all(&mut self.model);
            self.model.typing.clear();
            egui::CentralPanel::default().show(ui, |_| {});
            chats::moderation::present(&ctx, &mut self.model, self.settings.theme.streamer);
            self.end_frame(&ctx, false, false);
            return;
        }
        #[cfg(feature = "lab")]
        if self.startup.lab && self.page == Page::Chats {
            use egui::Key;
            for (key, mode) in [Key::F1, Key::F2, Key::F3, Key::F4]
                .into_iter()
                .zip(Mode::ALL)
            {
                if ctx.input(|i| i.key_pressed(key)) {
                    self.settings.theme.select_mode(mode);
                }
            }
            if ctx.input(|i| i.key_pressed(Key::F5)) {
                self.settings.theme.night = Some(true);
            }
            if ctx.input(|i| {
                i.events.iter().any(|event| {
                    matches!(event, egui::Event::Key {
                        key: Key::F6, pressed: true, modifiers, ..
                    } if modifiers.is_none())
                })
            }) {
                self.settings.theme.night = Some(false);
            }
            if ctx.input(|i| i.key_pressed(Key::F8)) {
                if self.model.secondary.is_some() {
                    self.model.secondary = None;
                } else {
                    self.model.split_pick = true;
                    self.model.open(tg::PeerId(2));
                }
            }
            if self.model.offline_fixture
                && let Some(peer) = self.model.primary
                && ctx.memory(|m| m.top_modal_layer().is_none())
                && !egui::Popup::is_any_open(&ctx)
            {
                let pressed = |key| {
                    ctx.input(|i| {
                        chats::active_window(i)
                            && i.events.iter().any(|e| {
                                matches!(e, egui::Event::Key {
                                key: actual, pressed: true, repeat: false, modifiers, ..
                            } if *actual == key && modifiers.is_none())
                            })
                    })
                };
                if pressed(Key::F9) {
                    let observed = Instant::now();
                    let active = self.model.typing.remaining(peer, observed).is_none();
                    self.model.ingest(
                        self.model.scope,
                        tg::Event::Typing {
                            peer,
                            active,
                            observed,
                        },
                    );
                }
                if pressed(Key::F10)
                    && let Some(t) = self.model.timelines.get(&peer)
                    && let Some(id) = t
                        .rows
                        .iter()
                        .rev()
                        .find(|row| row.text_kind == tg::TextKind::Plain && row.document.is_none())
                        .map(|row| row.id)
                {
                    let counts = if t.reaction_counts(id).is_empty() {
                        vec![("👍", 2), ("🔥", 1)]
                    } else {
                        Vec::new()
                    };
                    self.model.ingest(
                        self.model.scope,
                        tg::Event::ReactionCounts { peer, id, counts },
                    );
                }
            }
        }
        let p = self
            .settings
            .theme
            .palette(ctx.system_theme().is_none_or(|t| t == egui::Theme::Dark));
        p.apply(ui);
        if matches!(
            self.page,
            Page::Settings
                | Page::About
                | Page::Accounts
                | Page::Contacts
                | Page::Player
                | Page::SignOut
        ) && self.model.change.is_none()
            && self.job.is_none()
            && !self.wizard.busy()
            && !self.updates.busy()
            && !egui::Popup::is_any_open(&ctx)
            && ctx.memory(|mem| mem.top_modal_layer().is_none())
            // A single press must not also close a chat after back() changes pages.
            && ctx.input_mut(|i| i.focused && i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.back();
        }
        if self.startup.lab {
            egui::Panel::top("lab")
                .frame(Frame::new().fill(p.tertiary).inner_margin(5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Синтетический стенд   •   сеть отключена");
                        #[cfg(feature = "lab")]
                        if self.page == Page::Chats
                            && self.model.offline_fixture
                            && self.model.shows_chats()
                        {
                            let button = ui.add_enabled(
                                self.model.auth == Auth::Authorized,
                                egui::Button::new("Тестовый форум").small(),
                            );
                            if button.clicked() && ui.input(chats::forum_topics::active_frame) {
                                chats::forum_topics::lab::open(&mut self.model, button.id);
                            }
                        }
                    });
                });
        }
        if self.model.sync_delayed {
            egui::Panel::top("sync-delayed")
                .frame(Frame::new().fill(p.high).inner_margin(8))
                .show(ui, |ui| {
                    ui.colored_label(
                        p.danger,
                        "Синхронизация задерживается. Часть сообщений может отсутствовать.",
                    );
                });
        }
        if self.page != Page::Chats {
            self.model.tell_invite();
        }
        self.leave_wait_to_page();
        if let Some(notice) = self.model.notice.clone().or_else(|| {
            (self.save_error || self.read_error).then(|| "Хранилище недоступно.".to_owned())
        }) {
            egui::Panel::top("notice")
                .frame(Frame::new().fill(p.high).inner_margin(8))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(if self.model.error { p.danger } else { p.text }, notice);
                        if ui
                            .add_enabled(
                                !self.save_error || self.can_retry_write(),
                                egui::Button::new(if self.save_error {
                                    "Повторить запись"
                                } else if self.read_error {
                                    "Повторить чтение"
                                } else {
                                    "Закрыть"
                                }),
                            )
                            .clicked()
                        {
                            self.model.notice = None;
                            if self.save_error {
                                self.retry_write(&ctx);
                            } else if self.read_error
                                && let Some(local) = &self.local
                            {
                                self.read_error = local.read(self.model.scope).is_err();
                            }
                        }
                    });
                });
        }
        // A retry in the banner can start a barrier during this frame.
        if self.pending == Some(AfterSave::ConfirmProfile) {
            chats::forum_topics::close(&mut self.model);
            self.model.shared_history_cancel();
            ui.label("Сохранение…");
            ctx.request_repaint();
            return;
        }
        if self.page != Page::Player {
            self.player.cancel_picker();
        }
        if self.local.is_some()
            && self.page != Page::Player
            && self.job.is_none()
            && !self.wizard.busy()
            && !self.updates.busy()
            && self.player.has_selection()
        {
            egui::Panel::top("audio")
                .frame(Frame::new().fill(p.low).inner_margin(6))
                .show(ui, |ui| {
                    if self.player.compact_ui(ui) {
                        self.go(Page::Player);
                    }
                });
        }
        let chats = self.page == Page::Chats && self.model.shows_chats();
        if chats {
            self.line_link();
        } else {
            self.model.line.begin_frame();
        }
        if chats {
            // Re-evaluate the exact route before any action label reaches the
            // skinned renderer or accessibility surface (photo/modal included).
            self.revoke_call_decline(&ctx);
            let gate = self.cloud_draft_gate(&ctx);
            let forward_allowed = self.forward_selection_allowed(&ctx);
            let callback_allowed = self.bot_callback_allowed(&ctx);
            let action = chats::render_with_cloud(
                ui,
                &mut self.model,
                &mut self.settings,
                p,
                &mut self.wallpaper,
                Some(cloud_draft::Surface {
                    host: &mut self.cloud_draft,
                    gate,
                }),
                chats::InteractionGates {
                    forward: forward_allowed,
                    bot_callback: callback_allowed,
                },
            );
            if self.model.forward_selection.blocking() {
                self.model.drawn = [None; 2];
                self.end_frame(&ctx, false, false);
                return;
            }
            self.line_pressed(&ctx);
            crate::actions::confirm(&ctx, &mut self.model, p);
            crate::chats::removal::show(&ctx, &mut self.model, p);
            crate::chats::deletion::show(&ctx, &mut self.model, p);
            crate::chats::links::show(&ctx, &mut self.model, p);
            crate::chats::links::open_chosen(&ctx, &mut self.model, self.startup.lab);
            crate::contacts::new_group::report(&ctx, &mut self.model, p);
            crate::contacts::invite::report(&ctx, &mut self.model, p);
            if let Some(group) = self.model.invite.take_asked() {
                self.go(Page::Contacts);
                self.model.invite_to(group);
            }
            match action {
                Some(chats::Route::Player) => self.go(Page::Player),
                Some(chats::Route::Accounts) => self.go(Page::Accounts),
                // They are asked for, so without a connection the page is bare.
                Some(chats::Route::Contacts) if self.model.held.is_some() => {
                    self.model.not_yet(crate::model::held::Waits::Connection);
                }
                Some(chats::Route::Contacts) => self.go(Page::Contacts),
                Some(chats::Route::Settings) => self.go(Page::Settings),
                Some(chats::Route::Save) => self.dirty(&ctx),
                None => (),
            }
            let allowed = self.photo_can_show(&ctx) && !self.chat_modal_blocking();
            if self
                .photo_viewer
                .begin(&ctx, &mut self.model, self.settings.theme.streamer, allowed)
            {
                // The new modal covers forum details; revoke before dispatch.
                chats::forum_topics::close(&mut self.model);
                self.model.shared_history_cancel();
                // The photo covers selection; the search remains behind the modal.
                self.model.text_selection.cover();
                crate::chats::reaction_picker::close_model(&mut self.model);
                crate::chats::pinned_bar::close_all(&mut self.model);
                crate::chats::revoke_inline_copy(&ctx);
            } else {
                self.photo_viewer.restore_focus(
                    &ctx,
                    &self.model,
                    self.settings.theme.streamer,
                    allowed,
                );
            }
        } else {
            egui::CentralPanel::default()
                .frame(Frame::new().fill(p.surface))
                .show(ui, |ui| {
                    let w = ui.available_width().min(if self.page == Page::Player {
                        720.
                    } else {
                        506.
                    });
                    let target = match self.page {
                        Page::Welcome => 424.,
                        Page::Unlock if self.setup.is_some() => 575.,
                        Page::Unlock | Page::Login => 385.,
                        Page::About => 370.,
                        // The list takes the whole height by itself.
                        Page::Contacts => ui.available_height(),
                        _ => 740.,
                    };
                    let offset = ((ui.available_height() - target) * 0.44).max(12.);
                    egui::ScrollArea::vertical()
                        .id_salt(self.page as u8)
                        .show(ui, |ui| {
                            ui.add_space(offset);
                            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                                ui.allocate_ui_with_layout(
                                    vec2(w - 20., 0.),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        Frame::new()
                                            .fill(p.low)
                                            .inner_margin(26)
                                            .corner_radius(27)
                                            .show(ui, |ui| {
                                                ui.set_width((w - 72.).max(240.));
                                                self.card(ui, p);
                                            });
                                    },
                                );
                            });
                            ui.add_space(12.);
                        });
                });
        }
        crate::contacts::window::show(&ctx, &mut self.model, p);
        crate::attachment::revoke_if_stale(&mut self.model);
        crate::chats::poll::revoke(&mut self.model);
        self.sync_inline_copy(&ctx);
        let pin_visible = self.photo_can_show(&ctx)
            && !self.photo_viewer.is_open()
            && !self.model.reaction_picker.blocking()
            && !chats::moderation::blocking(&self.model);
        crate::chats::pinned_bar::auto_load_drawn(
            &ctx,
            &mut self.model,
            self.settings.theme.streamer,
            pin_visible,
        );
        self.sync_text_selection(&ctx);
        self.sync_reaction_picker(&ctx);
        if self.model.reaction_picker.is_open() {
            crate::chats::pinned_bar::close_all(&mut self.model);
            crate::chats::revoke_inline_copy(&ctx);
            self.model.typing.clear();
        }
        let reaction_covered = self.model.reaction_picker.blocking();
        self.end_frame(&ctx, false, reaction_covered);
    }
    fn output_hook(&mut self, _: &egui::Context, _: &mut egui::FullOutput) {
        self.diagnostics.end_frame();
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.account_status = Default::default();
        self.model.bot_callback.retire();
        chats::forward::selection::host::revoke_model(&mut self.model);
        self.cloud_draft.revoke();
        chats::calls::hide(&mut self.model);
        self.self_profile.revoke();
        chats::reaction_picker::close_model(&mut self.model);
        chats::moderation::cancel(&mut self.model);
        if let Some(client) = &self.client {
            client.show_reaction(self.model.scope, None);
            client.show_moderation(self.model.scope, None);
        }
        self.wallpaper.on_exit(gl);
        self.player = Default::default();
        if let Some(c) = self.client.take() {
            let _ = c.shutdown();
        }
        if let Some(local) = self.local.take() {
            local.finish();
        }
    }
}

#[cfg(all(test, feature = "lab"))]
mod tests {
    mod forum;
    use super::*;
    use eframe::App as _;
    use egui::{Event, PointerButton, Pos2, RawInput, Rect, Shape};
    use oblique_telegram::Network;

    mod account_keys;
    mod account_status;
    #[cfg(feature = "lab")]
    mod bot_callback;
    #[cfg(feature = "lab")]
    mod call_decline;
    mod chat_details;
    mod chat_removal;
    mod contacts;
    mod deletion;
    mod desktop;
    mod dialog_order;
    mod enter;
    mod expiry;
    mod forward;
    mod global_search;
    mod held;
    mod idle_lock;
    mod inline_copy;
    mod invite;
    mod login;
    mod migration_layout;
    mod moderation_foreground;
    mod network;
    mod new_channel;
    mod new_forms;
    mod new_group;
    mod next_send;
    mod notify_defaults;
    mod photo_viewer;
    mod pinned_bar;
    mod reaction_foreground;
    mod self_profile;
    mod start;
    mod streamer;
    mod unlock;

    struct Lab {
        ctx: egui::Context,
        app: App,
        viewport: Vec2,
    }
    impl Lab {
        fn new(root: std::path::PathBuf, fixture: bool) -> Self {
            oblique_store::private_directory(&root).unwrap();
            let ctx = egui::Context::default();
            let app = App::new(
                Startup {
                    root,
                    fixture,
                    lab: true,
                    _temp: None,
                },
                &ctx,
            );
            Self {
                ctx,
                app,
                viewport: vec2(1340., 950.),
            }
        }
        fn draw(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.draw_input(RawInput {
                events,
                ..Default::default()
            })
        }
        fn draw_input(&mut self, mut input: RawInput) -> egui::FullOutput {
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, self.viewport));
            let mut frame = eframe::Frame::_new_kittest();
            let mut out = self.ctx.run_ui(input, |ui| {
                self.app.logic(ui.ctx(), &mut frame);
                self.app.ui(ui, &mut frame);
            });
            self.app.output_hook(&self.ctx, &mut out);
            out.textures_delta.clear();
            out
        }
        fn wait_for_labels(&mut self, ready: &str, required: &[(&str, usize)]) {
            let start = Instant::now();
            loop {
                let out = self.draw(vec![]);
                let visible = |label: &str| {
                    out.shapes
                        .iter()
                        .filter(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == label))
                        .count()
                };
                if visible(ready) > 0 {
                    for &(label, count) in required {
                        assert_eq!(visible(label), count, "{label}");
                    }
                    return;
                }
                assert!(start.elapsed() < Duration::from_secs(20), "missing {ready}");
                thread::sleep(Duration::from_millis(5));
            }
        }
        fn assert_selected_slot(&mut self, slot: u64) {
            self.wait_for_labels("Выбрано", &[]);
            let out = self.draw(vec![]);
            let center = |label: &str| {
                out.shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        Shape::Text(t) if t.galley.text() == label => {
                            Some(crate::text_layout_bounds(t).center())
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {label}"))
            };
            let selected = center("Выбрано");
            for n in 1..=7 {
                let row = center(&format!("Место №{n}"));
                assert!(selected.x > row.x);
                assert_eq!((selected.y - row.y).abs() < 22., n == slot);
            }
        }
        fn click(&mut self, label: &str) {
            let start = Instant::now();
            let pos = loop {
                let find = |out: &egui::FullOutput, label: &str| {
                    out.shapes.iter().find_map(|s| match &s.shape {
                        Shape::Text(text) if text.galley.text() == label => {
                            Some(crate::text_layout_bounds(text).center())
                        }
                        _ => None,
                    })
                };
                let before = self.draw(vec![]);
                let out = self.draw(vec![]);
                // A place whose record has just been read may connect in the
                // next frame, and a click in the middle of it would be lost.
                let reading = "Проверяем локальную запись Oblique…";
                let reading = find(&before, reading).or(find(&out, reading)).is_some();
                if let Some(pos) = find(&out, label).filter(|_| !reading) {
                    break pos;
                }
                // The program can start some work by itself. The page has no
                // buttons until that is done.
                assert!(
                    (reading || self.app.job.is_some() || self.app.pending.is_some())
                        && start.elapsed() < Duration::from_secs(20),
                    "{label} absent in {:?}",
                    self.app.page
                );
                thread::sleep(Duration::from_millis(5));
            };
            assert!(
                Rect::from_min_size(Pos2::ZERO, self.viewport).contains(pos),
                "offscreen {label}"
            );
            let button = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Default::default(),
            };
            self.draw(vec![Event::PointerMoved(pos), button(true)]);
            self.draw(vec![button(false)]);
            let start = Instant::now();
            while self.app.wizard.busy() || self.app.pending == Some(AfterSave::ConfirmProfile) {
                assert!(start.elapsed() < Duration::from_secs(10));
                thread::sleep(Duration::from_millis(5));
                self.app.poll(&self.ctx);
            }
            self.draw(vec![]);
        }
    }
    #[test]
    fn saved_preset_preview_cancel_explicit_load_and_undo_restore_native_choices() {
        use oblique_migration::{MawGramVersion, preview_mawgram, reopen};
        use std::{fs, sync::atomic::AtomicBool};

        let temp = tempfile::tempdir().unwrap();
        let base = crate::lab_dir(&temp).unwrap();
        let root = base.join("profile");
        oblique_store::private_directory(&root).unwrap();
        let source = base.join("tdata");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("extera.json"), r#"{"maw_glass":false}"#).unwrap();
        let bytes = br##"{"a-private":{"maw_glass_radius":7},"b-private":{
            "maw_accent_color":"#1177BB","exd_paste_guard":false,"ai_chat_key":"discarded"
        }}"##;
        fs::write(source.join("exd_presets.json"), bytes).unwrap();
        let dest = root.join("import");
        let initial = preview_mawgram(&source, MawGramVersion::V0_7_0)
            .unwrap()
            .review_against(None)
            .unwrap()
            .commit(&dest, &AtomicBool::new(false))
            .unwrap();
        let mut lab = Lab::new(root.clone(), false);
        lab.app.startup.lab = false;
        lab.viewport.y = 2200.;
        let mut settings = lab.app.settings.clone();
        settings.theme.accent = [1, 2, 3];
        settings.theme.night = Some(true);
        settings.theme.shape = 6;
        settings.slots = vec![1, 7];
        settings.active = 7;
        let prior = serde_json::to_vec(&settings).unwrap();
        let pass = "disposable test material";
        let (local, settings) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            true,
            settings,
            lab.ctx.clone(),
        )
        .unwrap();
        lab.app.local = Some(local);
        lab.app.pass_exists = true;
        lab.app.settings = settings;
        lab.app.go(Page::Settings);
        lab.click("Наборы настроек");
        assert_eq!(lab.app.page, Page::Wizard);
        lab.click("Посмотреть набор №2");
        let preview = lab.draw(vec![]);
        let has = |needle: &str| {
            preview
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text().contains(needle)))
        };
        assert!(has("Акцент  #010203 → #1177BB"));
        assert!(has(
            "предупреждения перед отправкой паролей и ключей отключатся"
        ));
        assert!(!has("private") && !has("discarded") && !has("ai_chat_key"));
        assert_eq!(serde_json::to_vec(&lab.app.settings).unwrap(), prior);
        assert_eq!(reopen(&dest).unwrap().as_ref(), Some(&initial));
        lab.click("Отменить");
        assert_eq!(serde_json::to_vec(&lab.app.settings).unwrap(), prior);
        assert_eq!(reopen(&dest).unwrap().as_ref(), Some(&initial));
        lab.click("Посмотреть набор №2");
        lab.click("Применить набор");
        let applied = reopen(&dest).unwrap().unwrap();
        assert_eq!(applied.summary().loaded_preset(), Some(1));
        assert!(applied.presets() == initial.presets());
        assert!(!lab.app.settings.paste_guard);
        assert_eq!(lab.app.settings.theme.accent, [17, 119, 187]);
        assert_eq!(lab.app.settings.theme.shape, 6);
        assert_eq!(lab.app.settings.theme.night, Some(true));
        assert_eq!(lab.app.settings.active, 7);
        assert!(!lab.app.wizard.mismatch(&lab.app.settings));

        // A native edit after applying the same saved set needs its own undo.
        lab.app.settings.paste_guard = true;
        let edited = serde_json::to_vec(&lab.app.settings).unwrap();
        lab.click("Посмотреть набор №2");
        lab.click("Применить набор");
        assert!(!lab.app.settings.paste_guard);
        lab.click("Откатить перенос");
        lab.click("Подтвердить откат");
        assert_eq!(serde_json::to_vec(&lab.app.settings).unwrap(), edited);
        assert_eq!(reopen(&dest).unwrap(), Some(applied));
        lab.click("Откатить перенос");
        lab.click("Подтвердить откат");
        assert_eq!(serde_json::to_vec(&lab.app.settings).unwrap(), prior);
        assert_eq!(reopen(&dest).unwrap(), Some(initial));
        assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
        lab.app.local.take().unwrap().finish();
        let (local, restored) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            false,
            Settings::default(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(serde_json::to_vec(&restored).unwrap(), prior);
        local.finish();
        assert_eq!(fs::read(source.join("exd_presets.json")).unwrap(), bytes);
    }

    #[test]
    fn saved_preset_undo_survives_cold_first_run_and_new_vault_creation() {
        use oblique_migration::{MawGramVersion, preview_mawgram, reopen};
        use std::{fs, sync::atomic::AtomicBool};

        let temp = tempfile::tempdir().unwrap();
        let base = crate::lab_dir(&temp).unwrap();
        let root = base.join("profile");
        oblique_store::private_directory(&root).unwrap();
        let source = base.join("tdata");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("extera.json"), "{}").unwrap();
        fs::write(source.join("exd_presets.json"),
            r##"{"a":{"exd_paste_guard":false,"maw_accent_color":"#012345"},"b":{"exd_paste_guard":true}}"##,
        ).unwrap();
        let dest = root.join("import");
        let initial = preview_mawgram(&source, MawGramVersion::V0_7_0)
            .unwrap()
            .review_against(None)
            .unwrap()
            .commit(&dest, &AtomicBool::new(false))
            .unwrap();
        let new_app = || {
            let mut app = Lab::new(root.clone(), false);
            app.app.startup.lab = false;
            app.viewport.y = 1300.;
            app
        };
        let mut first = new_app();
        first.click("Открыть отчёт о переносе");
        for choice in ["Посмотреть набор №1", "Посмотреть набор №2"]
        {
            first.click(choice);
            first.click("Применить набор");
        }
        assert!(first.app.settings.paste_guard);
        assert_eq!(first.app.settings.theme.accent, [1, 35, 69]);
        drop(first);

        // Reopen before creating a vault. Only the last record is in memory.
        let mut cold = new_app();
        assert_eq!(cold.app.settings.import_undo.len(), 1);
        cold.click("Открыть отчёт о переносе");
        cold.click("Откатить перенос");
        let warning = cold.draw(vec![]);
        assert!(warning.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
            if t.galley.text().contains("После отката предупреждения перед отправкой паролей и ключей отключатся"))));
        cold.click("Оставить как есть");
        assert!(cold.app.settings.paste_guard);
        assert_eq!(
            reopen(&dest).unwrap().unwrap().summary().loaded_preset(),
            Some(1)
        );
        cold.click("Откатить перенос");
        cold.click("Подтвердить откат");
        assert!(!cold.app.settings.paste_guard);
        assert!(!cold.app.wizard.mismatch(&cold.app.settings));
        assert_eq!(
            reopen(&dest).unwrap().unwrap().summary().loaded_preset(),
            Some(0)
        );
        cold.click("Продолжить");
        cold.click("Семь");
        cold.click("Последний");
        let pass = "disposable test material";
        cold.app.entry.push_str(pass);
        cold.app.repeat.push_str(pass);
        cold.click("Создать локальный профиль");
        let start = Instant::now();
        while cold.app.job.is_some() {
            assert!(start.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(20));
            cold.app.poll(&cold.ctx);
        }
        assert_eq!(cold.app.page, Page::Login);
        assert!(!cold.app.wizard.mismatch(&cold.app.settings));
        assert_eq!(cold.app.settings.import_undo.len(), 2);
        assert_eq!(cold.app.settings.active, 7);
        cold.app.local.take().unwrap().finish();
        drop(cold);

        let mut unlocked = new_app();
        let (local, settings) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            false,
            Settings::default(),
            unlocked.ctx.clone(),
        )
        .unwrap();
        unlocked.app.local = Some(local);
        unlocked.app.settings = settings;
        assert!(!unlocked.app.settings.paste_guard);
        assert_eq!(unlocked.app.settings.theme.accent, [1, 35, 69]);
        unlocked.app.go(Page::Wizard);
        unlocked.click("Откатить перенос");
        unlocked.click("Подтвердить откат");
        assert_eq!(reopen(&dest).unwrap(), Some(initial));
        assert!(unlocked.app.settings.paste_guard);
        assert!(unlocked.app.settings.theme == Settings::default().theme);
        assert!(!unlocked.app.wizard.mismatch(&unlocked.app.settings));
        assert_eq!(unlocked.app.settings.active, 7);
        assert!(unlocked.app.client.is_none() && unlocked.app.model.commands.is_empty());
        unlocked.app.local.take().unwrap().finish();
    }

    #[test]
    fn stale_first_run_cannot_create_a_vault_from_rolled_back_settings() {
        use std::sync::atomic::AtomicBool;

        let temp = tempfile::tempdir().unwrap();
        let base = crate::lab_dir(&temp).unwrap();
        let root = base.join("profile");
        oblique_store::private_directory(&root).unwrap();
        let source = base.join("sample.mawpreset");
        let bytes = br#"{"format":"mawgram-preset-v1","settings":{"exd_paste_guard":false}}"#;
        std::fs::write(&source, bytes).unwrap();
        let dest = root.join("import");
        let reviewed = oblique_migration::preview_preset(&source)
            .unwrap()
            .review_against(None)
            .unwrap()
            .commit(&dest, &AtomicBool::new(false))
            .unwrap();
        let mut first = Lab::new(root.clone(), false);
        first.app.startup.lab = false;
        first.click("Открыть отчёт о переносе");
        first.click("Продолжить");
        first.click("Семь");
        first.click("Последний");
        assert_eq!(first.app.page, Page::Unlock);
        assert!(!first.app.settings.paste_guard);

        // Another first-run window publishes its undo after this form opens.
        assert!(
            oblique_migration::rollback_if(&dest, &reviewed, &AtomicBool::new(false))
                .unwrap()
                .is_none()
        );
        first.app.entry.push_str("disposable test material");
        first.app.repeat.push_str("disposable test material");
        first.click("Создать локальный профиль");
        let start = Instant::now();
        while first.app.job.is_some() {
            assert!(start.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(20));
            first.app.poll(&first.ctx);
        }
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert!(oblique_migration::reopen(&dest).unwrap().is_none());
        assert!(first.app.client.is_none() && first.app.model.commands.is_empty());
        assert!(!root.join("profile.redb").exists());
        assert!(first.app.local.is_none());
    }

    #[test]
    fn interrupted_journal_publication_does_not_discard_existing_vault_choices_on_undo() {
        use std::sync::atomic::AtomicBool;

        let temp = tempfile::tempdir().unwrap();
        let base = crate::lab_dir(&temp).unwrap();
        let root = base.join("profile");
        let source = base.join("sample.mawpreset");
        let bytes = br#"{"format":"mawgram-preset-v1","settings":{"exd_paste_guard":true}}"#;
        std::fs::write(&source, bytes).unwrap();
        let pass = "disposable test material";
        let mut initial = Settings {
            slots: vec![1, 7],
            active: 7,
            quick: false,
            paste_guard: false,
            ..Default::default()
        };
        initial.theme.night = Some(true);
        initial.theme.accent = [11, 22, 33];
        let (local, _) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            true,
            initial.clone(),
            Default::default(),
        )
        .unwrap();
        local.finish();
        let dest = root.join("import");
        let published = oblique_migration::preview_preset(&source)
            .unwrap()
            .review_against(None)
            .unwrap()
            .commit(&dest, &AtomicBool::new(false))
            .unwrap();

        // Reconstruct the on-disk boundary after the journal commit but before
        // the UI consumes the worker reply or saves the encrypted checkpoint.
        let mut resumed = Lab::new(root.clone(), false);
        resumed.app.startup.lab = false;
        resumed.app.entry.push_str(pass);
        resumed.click("Разблокировать");
        let start = Instant::now();
        while resumed.app.job.is_some() {
            assert!(start.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(20));
            resumed.app.poll(&resumed.ctx);
        }
        assert_eq!(resumed.app.page, Page::Login);
        assert!(resumed.app.local.is_some());
        assert!(resumed.app.client.is_none() && resumed.app.model.commands.is_empty());
        assert_eq!(resumed.app.wizard.current.as_ref(), Some(&published));
        assert_eq!(published.bool("exd_paste_guard"), Some(true));
        resumed.click("Проверить перенос");
        resumed.click("Откатить перенос");
        resumed.click("Подтвердить откат");
        assert!(oblique_migration::reopen(&dest).unwrap().is_none());
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert!(resumed.app.save());
        resumed.app.local.take().unwrap().finish();
        let (local, restored) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            false,
            Settings::default(),
            Default::default(),
        )
        .unwrap();
        local.finish();
        assert_eq!(restored.slots, initial.slots);
        assert_eq!(restored.active, initial.active);
        assert_eq!(
            (
                restored.theme.accent,
                restored.theme.night,
                restored.quick,
                restored.paste_guard
            ),
            (
                initial.theme.accent,
                initial.theme.night,
                initial.quick,
                initial.paste_guard
            ),
        );
    }

    #[test]
    fn approved_first_run_preset_chain_matches_restart_before_creating_vault() {
        let temp = tempfile::tempdir().unwrap();
        let base = crate::lab_dir(&temp).unwrap();
        let root = base.join("profile");
        let source = base.join("sample.mawpreset");
        let mut first = Lab::new(root.clone(), false);
        first.app.startup.lab = false;
        first.click("Открыть мастер переноса");
        for flags in [
            r#"{"md3":false,"maw_glass":true,"maw_opt_static_md3e":true}"#,
            r#"{"maw_glass":false,"maw_opt_static_md3e":false}"#,
        ] {
            let bytes = format!(r#"{{"format":"mawgram-preset-v1","settings":{flags}}}"#);
            std::fs::write(&source, &bytes).unwrap();
            first.app.wizard.stage_test_preset(&source);
            first.click("Перенести настройки");
            assert_eq!(std::fs::read_to_string(&source).unwrap(), bytes);
            assert!(first.app.wizard.current.is_some());
        }
        let live = first.app.settings.theme;
        assert!(first.app.client.is_none() && first.app.model.commands.is_empty());
        drop(first);
        assert!(!root.join("profile.redb").exists());
        let reopened = Lab::new(root, false);
        let cold = reopened.app.settings.theme;
        assert_eq!((live.mode, live.motion), (cold.mode, cold.motion));
        assert_eq!((cold.mode, cold.motion), (Mode::Classic, true));
    }

    #[test]
    fn requiring_mawgram_sessions_stops_before_source_selection_or_profile_creation() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap().join("synthetic");
        let mut app = Lab::new(root.clone(), false);
        app.app.startup.lab = false;
        for accept_then_back in [false, true, false] {
            app.click("Открыть мастер переноса");
            let out = app.draw(vec![]);
            let visible = |label: &str| {
                out.shapes.iter().any(|s| {
                    matches!(&s.shape,
                Shape::Text(text) if text.galley.text() == label)
                })
            };
            assert!(visible("Перенос без повторного входа недоступен"));
            assert!(!visible("Выбрать папку tdata") && !visible("Открыть файл пресета"));
            if accept_then_back {
                app.click("Перенести только настройки");
                let out = app.draw(vec![]);
                assert!(out.shapes.iter().any(|s| matches!(&s.shape,
                    Shape::Text(text) if text.galley.text() == "Открыть файл пресета")));
                app.click("Назад");
            } else {
                app.click("Оставить всё как есть");
            }
            assert_eq!(app.app.page, Page::Welcome);
            assert!(app.app.client.is_none() && app.app.model.commands.is_empty());
            assert!(app.app.local.is_none() && app.app.wizard.current.is_none());
            assert!(app.app.setup.is_none() && !app.app.wizard.busy());
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        }
    }
    #[test]
    fn seven_bound_accounts_reorder_cancel_and_cold_open_keep_owner_and_active_slot() {
        use oblique_store::{LocalStatus, Record};
        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap().join("synthetic");
        let pass = "isolated-reorder-fixture";
        let initial = Settings {
            slots: vec![7, 2, 4, 3, 6, 5, 1],
            active: 7,
            ..Default::default()
        };
        let (local, _) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            true,
            initial.clone(),
            Default::default(),
        )
        .unwrap();
        for &slot in &initial.slots {
            local
                .store
                .write(Record::Owner(slot), &(slot as i64).to_le_bytes())
                .unwrap();
            local
                .store
                .write(Record::Session(slot), &[slot as u8])
                .unwrap();
        }
        local.finish();
        let mut app = Lab::new(root.clone(), false);
        app.app.startup.lab = false;
        app.app.entry.push_str(pass);
        app.click("Разблокировать");
        let start = Instant::now();
        while app.app.job.is_some() || !app.app.model.drafts_ready {
            assert!(start.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(10));
            app.app.poll(&app.ctx);
        }
        app.wait_for_labels(
            "Есть запись Oblique. Telegram проверит сеанс при подключении.",
            &[("Место №7", 1), ("Место свободно. Вход не выполнен.", 0)],
        );
        assert!(app.app.client.is_none() && app.app.model.commands.is_empty());
        app.click("Аккаунты");
        app.wait_for_labels(
            "Записи сеансов Oblique  7 из 7",
            &[
                ("Запись сеанса", 7),
                ("Выбрано", 1),
                ("Вход не выполнен", 0),
            ],
        );
        app.assert_selected_slot(7);
        app.click("Изменить порядок");
        app.click("Ниже");
        app.click("Отменить");
        assert_eq!(app.app.settings.slots, initial.slots);
        app.click("Изменить порядок");
        app.click("Ниже");
        app.click("Сохранить порядок");
        app.wait_for_labels("Записи сеансов Oblique  7 из 7", &[("Выбрано", 1)]);
        app.assert_selected_slot(7);
        let reordered = [2, 7, 4, 3, 6, 5, 1];
        assert_eq!(app.app.settings.slots, reordered);
        assert_eq!(app.app.settings.active, 7);
        assert_eq!(app.app.model.scope.account, AccountId(7));
        assert!(app.app.client.is_none() && app.app.model.commands.is_empty());
        app.app.local.take().unwrap().finish();
        drop(app);
        let (local, settings) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            false,
            Settings::default(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(settings.slots, reordered);
        assert_eq!(settings.active, 7);
        assert_eq!(
            local
                .overview(&settings.slots)
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap(),
            reordered.map(|slot| (slot, LocalStatus::SessionRecord))
        );
        for slot in reordered {
            assert_eq!(
                local
                    .store
                    .read(Record::Session(slot))
                    .unwrap()
                    .unwrap()
                    .as_slice(),
                [slot as u8]
            );
            let lease = local.store.lease(slot).unwrap();
            assert!(lease.verify_owner(Some(slot as i64)).unwrap());
        }
        local.finish();
    }
    #[test]
    fn offline_slot_without_an_owner_offers_a_switch_instead_of_connect() {
        use oblique_store::Record;
        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap().join("synthetic");
        let mut app = Lab::new(root.clone(), false);
        app.app.startup.lab = false;
        let initial = Settings {
            slots: vec![1, 4, 2, 7, 6, 5, 3],
            active: 7,
            ..Default::default()
        };
        let (local, settings) = Local::unlock(
            &root,
            Zeroizing::new("synthetic test phrase".into()),
            true,
            initial,
            app.ctx.clone(),
        )
        .unwrap();
        app.app.local = Some(local);
        app.app.settings = settings;
        app.app.reset_slot(7);
        let empty = "Место свободно. Вход не выполнен.";
        app.wait_for_labels(empty, &[("Подключиться к Telegram", 1)]);
        app.app
            .local
            .as_ref()
            .unwrap()
            .store
            .write(Record::Session(7), b"synthetic orphan")
            .unwrap();
        // A worker can disappear without a page change. A previous snapshot
        // must no longer describe this place as available after that event.
        app.app.worker_lost(&app.ctx, tg::Failure::Stopped);
        app.wait_for_labels(
            "Нет привязки владельца. Выберите другое место в «Аккаунтах».",
            &[
                (empty, 0),
                ("Подключиться к Telegram", 0),
                ("Повторить подключение", 0),
                ("Аккаунты", 1),
            ],
        );
        app.click("Аккаунты");
        app.wait_for_labels("Нет привязки", &[("Вход не выполнен", 6), ("Выбрано", 1)]);
        app.assert_selected_slot(7);
        assert!(app.app.client.is_none() && app.app.model.commands.is_empty());
        let local = app.app.local.take().unwrap();
        assert_eq!(
            local
                .store
                .read(Record::Session(7))
                .unwrap()
                .unwrap()
                .as_slice(),
            b"synthetic orphan"
        );
        local.finish();
    }

    #[test]
    fn interrupted_second_import_preserves_prior_checkpoint_and_seven_vault_slots() {
        use oblique_store::Record;
        use std::sync::atomic::AtomicBool;

        let temp = tempfile::tempdir().unwrap();
        let base = crate::lab_dir(&temp).unwrap();
        let root = base.join("profile");
        let source = base.join("sample.mawpreset");
        let dest = root.join("import");
        let pass = "disposable test material";
        let initial: Settings =
            serde_json::from_slice(include_bytes!("../../../qa/seven-oblique.json")).unwrap();
        assert_eq!(initial.slots, [1, 4, 2, 7, 6, 5, 3]);
        assert_eq!(initial.active, 7);
        assert_eq!(initial.theme.accent, [1, 2, 3]);
        let (local, _) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            true,
            initial.clone(),
            Default::default(),
        )
        .unwrap();
        let mut records = Vec::new();
        for slot in 1..=7 {
            for (name, record) in [
                ("owner", Record::Owner(slot)),
                ("session", Record::Session(slot)),
                ("outbox", Record::Outbox(slot)),
                ("draft", Record::Drafts(slot)),
            ] {
                // Opaque generated sentinels. No session parser or connection.
                let data = if matches!(record, Record::Owner(_)) {
                    (slot as i64).to_le_bytes().to_vec()
                } else {
                    format!(r#"{{"42":"synthetic-{name}-{slot}"}}"#).into_bytes()
                };
                local.store.write(record, &data).unwrap();
                records.push((record, data));
            }
        }
        local.finish();
        let unlock = || {
            let mut app = Lab::new(root.clone(), false);
            app.app.startup.lab = false;
            app.app.entry.push_str(pass);
            app.click("Разблокировать");
            let start = Instant::now();
            while app.app.job.is_some() || !app.app.model.drafts_ready {
                assert!(start.elapsed() < Duration::from_secs(60));
                thread::sleep(Duration::from_millis(20));
                app.app.poll(&app.ctx);
            }
            assert_eq!(app.app.page, Page::Login);
            assert!(app.app.client.is_none() && app.app.model.commands.is_empty());
            app
        };
        let mut first = unlock();
        let bytes =
            br##"{"format":"mawgram-preset-v1","settings":{"maw_accent_color":"#113355"}}"##;
        std::fs::write(&source, bytes).unwrap();
        first.app.go(Page::Wizard);
        first.app.wizard.stage_test_preset(&source);
        first.click("Перенести настройки");
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        let accepted = first.app.wizard.current.clone().unwrap();
        assert_eq!(first.app.settings.theme.accent, [17, 51, 85]);
        assert_eq!(first.app.settings.import_undo.len(), 1);
        let previous = serde_json::to_vec(&first.app.settings).unwrap();
        assert!(first.app.save());
        first.app.local.take().unwrap().finish();
        drop(first);

        // A second publication completes before the UI can save the vault.
        let bytes = br#"{"format":"mawgram-preset-v1","settings":{"exd_paste_guard":false}}"#;
        std::fs::write(&source, bytes).unwrap();
        let published = oblique_migration::preview_preset(&source)
            .unwrap()
            .review_against(Some(&accepted))
            .unwrap()
            .commit(&dest, &AtomicBool::new(false))
            .unwrap();
        let mut resumed = unlock();
        assert_eq!(resumed.app.wizard.current.as_ref(), Some(&published));
        assert_eq!(serde_json::to_vec(&resumed.app.settings).unwrap(), previous);
        resumed.click("Проверить перенос");
        resumed.click("Откатить перенос");
        resumed.click("Подтвердить откат");
        assert_eq!(resumed.app.wizard.current.as_ref(), Some(&accepted));
        assert_eq!(serde_json::to_vec(&resumed.app.settings).unwrap(), previous);
        resumed.click("Откатить перенос");
        resumed.click("Подтвердить откат");
        assert!(oblique_migration::reopen(&dest).unwrap().is_none());
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert!(resumed.app.save());
        resumed.app.local.take().unwrap().finish();
        let (local, restored) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            false,
            Settings::default(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_vec(&restored).unwrap(),
            serde_json::to_vec(&initial).unwrap()
        );
        for (record, bytes) in records {
            assert_eq!(local.store.read(record).unwrap().unwrap().as_slice(), bytes);
        }
        local.finish();
    }

    #[test]
    fn stale_locked_window_refreshes_seven_slots_and_rejects_a_replaced_undo() {
        use std::sync::atomic::AtomicBool;
        let tmp = tempfile::tempdir().unwrap();
        let base = crate::lab_dir(&tmp).unwrap();
        let root = base.join("profile");
        let dest = root.join("import");
        let pass = "disposable test material";
        let settings: Settings =
            serde_json::from_str(include_str!("../../../qa/seven-oblique.json")).unwrap();
        let (instance, mut prefs) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            true,
            settings,
            Default::default(),
        )
        .unwrap();
        let mut stale = Lab::new(root.clone(), false);
        assert!(stale.app.wizard.current.is_none());
        let source = base.join("sample.mawpreset");
        std::fs::write(
            &source,
            br#"{"format":"mawgram-preset-v1","settings":{"exd_paste_guard":false}}"#,
        )
        .unwrap();
        let plan = oblique_migration::preview_preset(&source)
            .unwrap()
            .review_against(None)
            .unwrap();
        let cancel = AtomicBool::new(false);
        let current = plan.commit(&dest, &cancel).unwrap();
        assert!(prefs.apply_change(None, Some(&current), false, plan.sparse_overrides(), true));
        assert!(!prefs.paste_guard);
        instance.settings(&prefs).unwrap();
        instance.finish();

        let unlock = |window: &mut Lab| {
            window.app.startup.lab = false;
            window.app.entry.push_str(pass);
            window.click("Разблокировать");
            let start = Instant::now();
            while window.app.job.is_some() {
                assert!(start.elapsed() < Duration::from_secs(60));
                thread::sleep(Duration::from_millis(10));
                window.app.poll(&window.ctx);
            }
            assert_eq!(window.app.page, Page::Login);
            assert_eq!(window.app.settings.active, 7);
            assert_eq!(window.app.settings.slots, [1, 4, 2, 7, 6, 5, 3]);
            assert!(window.app.client.is_none() && window.app.model.commands.is_empty());
        };
        unlock(&mut stale);
        assert_eq!(stale.app.wizard.current.as_ref(), Some(&current));
        assert!(!stale.app.wizard.mismatch(&stale.app.settings));
        stale.app.local.take().unwrap().finish();
        drop(stale);

        let mut second = Lab::new(root.clone(), false);
        assert!(
            oblique_migration::rollback_if(&dest, &current, &cancel)
                .unwrap()
                .is_none()
        );
        unlock(&mut second);
        assert!(second.app.wizard.current.is_none());
        second.click("Проверить перенос");
        // The displayed empty selection is now obsolete.
        plan.commit(&dest, &cancel).unwrap();
        second.click("Завершить прерванный откат");
        assert!(!second.app.settings.paste_guard);
        assert_eq!(second.app.settings.import_undo.len(), 1);
        // Rejecting a stale restoration must not re-enable imports or exports.
        second.wait_for_labels(
            "Назад",
            &[
                ("Завершить прерванный откат", 1),
                ("Открыть файл пресета", 0),
                ("Выбрать папку tdata", 0),
                ("Экспортировать текущее оформление", 0),
            ],
        );
        let local = second.app.local.take().unwrap();
        let mut different = prefs.clone();
        different.paste_guard = true;
        assert_eq!(
            local.restorer()(&different, Arc::new(AtomicBool::new(true))),
            Err(oblique_migration::Error::Cancelled)
        );
        let stored = local
            .store
            .read(oblique_store::Record::Preferences)
            .unwrap()
            .unwrap();
        assert_eq!(stored.as_slice(), serde_json::to_vec(&prefs).unwrap());
        local.finish();
    }

    #[test]
    fn interrupted_undo_to_a_saved_report_blocks_other_actions_until_recovered() {
        use oblique_migration::{MawGramVersion, preview_mawgram, reopen, rollback_if};
        use std::{fs, sync::atomic::AtomicBool};

        let temp = tempfile::tempdir().unwrap();
        let base = crate::lab_dir(&temp).unwrap();
        let root = base.join("profile");
        oblique_store::private_directory(&root).unwrap();
        let dest = root.join("import");
        let source = base.join("tdata");
        fs::create_dir(&source).unwrap();
        let main = br##"{"maw_accent_color":"#113355","exd_paste_guard":true}"##;
        let preset = br##"{"one":{"maw_accent_color":"#2468AC","exd_paste_guard":false}}"##;
        fs::write(source.join("extera.json"), main).unwrap();
        fs::write(source.join("exd_presets.json"), preset).unwrap();
        let cancel = AtomicBool::new(false);
        let first = preview_mawgram(&source, MawGramVersion::V0_7_0)
            .unwrap()
            .review_against(None)
            .unwrap()
            .commit(&dest, &cancel)
            .unwrap();
        let mut prefs: Settings =
            serde_json::from_slice(include_bytes!("../../../qa/seven-oblique.json")).unwrap();
        let original = serde_json::to_vec(&prefs).unwrap();
        assert!(prefs.apply_change(None, Some(&first), false, None, true));
        assert!(prefs.paste_guard);
        let prior = serde_json::to_vec(&prefs).unwrap();
        let plan = first.preview_saved_preset(0, false).unwrap();
        let second = plan.commit(&dest, &cancel).unwrap();
        assert!(prefs.apply_change(
            Some(&first),
            Some(&second),
            false,
            plan.sparse_overrides(),
            true
        ));
        assert!(!prefs.paste_guard);
        assert_eq!(prefs.import_undo.len(), 2);
        let applied = serde_json::to_vec(&prefs).unwrap();
        let pass = "disposable test material";
        let (local, _) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            true,
            prefs,
            Default::default(),
        )
        .unwrap();
        local.finish();

        // Interrupt B → A after publishing the journal but before saving the vault.
        assert_eq!(
            rollback_if(&dest, &second, &cancel).unwrap().as_ref(),
            Some(&first)
        );
        let unlock = || {
            let mut lab = Lab::new(root.clone(), false);
            lab.app.startup.lab = false;
            lab.viewport.y = 2600.;
            lab.app.entry.push_str(pass);
            lab.click("Разблокировать");
            wait_for_slot(&mut lab);
            assert_eq!(lab.app.page, Page::Login);
            assert_eq!(lab.app.settings.slots, [1, 4, 2, 7, 6, 5, 3]);
            assert_eq!(lab.app.settings.active, 7);
            let store = &lab.app.local.as_ref().unwrap().store;
            assert!((1..=7).all(|n| store.vacant(n).unwrap()));
            assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
            lab
        };
        let check_actions = |lab: &mut Lab, recovering: bool| {
            assert_eq!(lab.app.page, Page::Wizard);
            let available = usize::from(!recovering);
            lab.wait_for_labels(
                "Назад",
                &[
                    ("Завершить прерванный откат", usize::from(recovering)),
                    ("Откатить перенос", available),
                    ("Посмотреть набор №1", available),
                    ("Продолжить", available),
                    ("Экспортировать текущее оформление", available),
                    ("Экспортировать набор из журнала", available),
                    ("Выбрать папку tdata", available),
                    ("Открыть файл пресета", available),
                    ("Подтвердить откат", 0),
                    ("Перенести настройки", 0),
                    ("Применить набор", 0),
                ],
            );
        };
        let mut resumed = unlock();
        assert_eq!(resumed.app.wizard.current.as_ref(), Some(&first));
        assert_eq!(serde_json::to_vec(&resumed.app.settings).unwrap(), applied);
        resumed.click("Проверить перенос");
        check_actions(&mut resumed, true);
        resumed.click("Назад");
        assert_eq!(resumed.app.page, Page::Login);
        resumed.click("Настройки");
        resumed.click("Наборы настроек");
        check_actions(&mut resumed, true);
        assert_eq!(reopen(&dest).unwrap().as_ref(), Some(&first));
        assert_eq!(serde_json::to_vec(&saved_slot(&resumed)).unwrap(), applied);
        resumed.click("Завершить прерванный откат");
        check_actions(&mut resumed, false);
        assert_eq!(serde_json::to_vec(&resumed.app.settings).unwrap(), prior);
        assert_eq!(serde_json::to_vec(&saved_slot(&resumed)).unwrap(), prior);
        resumed.app.local.take().unwrap().finish();
        drop(resumed);

        // Only the original A → empty undo should remain after another restart.
        let mut cold = unlock();
        assert_eq!(cold.app.wizard.current.as_ref(), Some(&first));
        assert!(!cold.app.wizard.mismatch(&cold.app.settings));
        assert_eq!(serde_json::to_vec(&cold.app.settings).unwrap(), prior);
        cold.click("Настройки");
        cold.click("Наборы настроек");
        check_actions(&mut cold, false);
        cold.click("Откатить перенос");
        cold.click("Подтвердить откат");
        assert!(reopen(&dest).unwrap().is_none());
        assert_eq!(serde_json::to_vec(&saved_slot(&cold)).unwrap(), original);
        assert!(cold.app.client.is_none() && cold.app.model.commands.is_empty());
        cold.app.local.take().unwrap().finish();
        assert_eq!(fs::read(source.join("extera.json")).unwrap(), main);
        assert_eq!(fs::read(source.join("exd_presets.json")).unwrap(), preset);
    }

    #[test]
    fn interrupted_undo_cannot_silently_leave_send_warnings_disabled() {
        use std::sync::atomic::AtomicBool;

        let temp = tempfile::tempdir().unwrap();
        let base = crate::lab_dir(&temp).unwrap();
        let root = base.join("profile");
        oblique_store::private_directory(&root).unwrap();
        let source = base.join("sample.mawpreset");
        let bytes = br#"{"format":"mawgram-preset-v1","settings":{"exd_paste_guard":false}}"#;
        std::fs::write(&source, bytes).unwrap();
        let dest = root.join("import");
        let plan = oblique_migration::preview_preset(&source)
            .unwrap()
            .review_against(None)
            .unwrap();
        let current = plan.commit(&dest, &AtomicBool::new(false)).unwrap();
        let mut initial = Settings::default();
        assert!(initial.paste_guard);
        let original = serde_json::to_vec(&initial).unwrap();
        assert!(initial.apply_change(None, Some(&current), false, plan.sparse_overrides(), true));
        assert!(!initial.paste_guard);
        assert_eq!(initial.import_undo.len(), 1);
        let pass = "disposable test material";
        let (local, _) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            true,
            initial,
            Default::default(),
        )
        .unwrap();
        local.finish();

        // Stop after publishing the undo but before persisting it to the vault.
        assert!(
            oblique_migration::rollback_if(&dest, &current, &AtomicBool::new(false))
                .unwrap()
                .is_none()
        );
        let mut resumed = Lab::new(root.clone(), false);
        resumed.app.startup.lab = false;
        resumed.app.entry.push_str(pass);
        resumed.click("Разблокировать");
        let start = Instant::now();
        while resumed.app.job.is_some() {
            assert!(start.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(20));
            resumed.app.poll(&resumed.ctx);
        }
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert_eq!(resumed.app.page, Page::Login);
        assert!(resumed.app.client.is_none() && resumed.app.model.commands.is_empty());
        assert!(resumed.app.wizard.current.is_none());
        assert!(!resumed.app.settings.paste_guard);
        resumed.click("Проверить перенос");
        assert_eq!(resumed.app.page, Page::Wizard);
        resumed.app.local.as_ref().unwrap().stop_at_next_barrier();
        resumed.app.defer(AfterSave::ConfirmProfile);
        wait_for_slot(&mut resumed);
        assert!(resumed.app.save_error && resumed.app.shield.is_none());
        resumed.wait_for_labels(
            "Запись профиля не подтверждена.",
            &[("Повторить запись", 1), ("Завершить прерванный откат", 0)],
        );
        resumed.click("Повторить запись");
        assert!(!resumed.app.save_error);
        assert!(!resumed.app.settings.paste_guard);
        resumed.click("Завершить прерванный откат");
        assert!(resumed.app.settings.paste_guard);
        assert!(resumed.app.settings.import_undo.is_empty());
        assert!(oblique_migration::reopen(&dest).unwrap().is_none());
        assert!(resumed.app.client.is_none() && resumed.app.model.commands.is_empty());
        // Finish must persist the restored choices without another UI edit.
        resumed.app.local.take().unwrap().finish();
        let (local, restored) = Local::unlock(
            &root,
            Zeroizing::new(pass.into()),
            false,
            Settings::default(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(serde_json::to_vec(&restored).unwrap(), original);
        local.finish();
    }

    #[test]
    fn new_vault_from_reviewed_preferences_prepares_only_empty_slots() {
        check_new_vault(7, [1, 2, 3, 4, 5, 6, 7], |lab| {
            lab.click("Семь");
            lab.click("Последний");
            lab.click("Назад");
            assert_eq!(lab.app.page, Page::Wizard);
            assert!(lab.app.setup.is_none());
            assert_eq!(lab.app.settings.slots, [1]);
            assert!(!lab.app.startup.root.join("profile.redb").exists());
            lab.click("Назад");
            assert_eq!(lab.app.page, Page::Welcome);
            lab.click("Открыть отчёт о переносе");
            lab.click("Продолжить");
            lab.click("Семь");
            lab.click("Последний");
        });
    }

    #[test]
    fn setup_count_edit_keeps_the_order_and_form_reachable_at_the_window_minimum() {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&tmp).unwrap().join("empty");
        let mut lab = Lab::new(root.clone(), false);
        lab.app.startup.lab = false;
        lab.app.setup = Some(Default::default());
        lab.app.go(Page::Unlock);
        lab.viewport = vec2(420., 480.);
        let preview = |lab: &Lab| {
            let mut settings = Settings::default();
            assert!(lab.app.setup.as_ref().unwrap().initialize(&mut settings));
            (settings.slots, settings.active)
        };
        assert_eq!(preview(&lab), (vec![1], 1));
        lab.click("Два");
        lab.click("№2");
        lab.click("Изменить порядок");
        lab.click("№1");
        lab.click("Сохранить порядок");
        lab.wait_for_labels("Порядок мест", &[("Создать локальный профиль", 0)]);
        lab.click("№2");
        lab.click("Сохранить порядок");
        assert_eq!(preview(&lab), (vec![2, 1], 2));
        lab.click("Последний");
        assert_eq!(preview(&lab), (vec![2, 1], 1));
        lab.click("№2");
        lab.click("2");
        lab.draw(vec![Event::Text("1".into())]);
        assert_eq!(preview(&lab), (vec![2, 1], 2));
        lab.draw(vec![Event::Text("00".into())]);
        lab.draw(vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        lab.click("Последний");
        let mut expected: Vec<u64> = (1..=100).collect();
        expected.swap(0, 1);
        assert_eq!(preview(&lab), (expected, 100));
        jump_to_setup_phrase(&mut lab);
        lab.click("Локальная фраза");
        lab.draw(vec![Event::Text("discard on back".into())]);
        lab.click("Повторите фразу");
        lab.click("Назад");
        assert_eq!(lab.app.page, Page::Wizard);
        assert!(lab.app.entry.is_empty() && lab.app.setup.is_none());
        assert!(!root.join("profile.redb").exists());
    }

    fn jump_to_setup_phrase(lab: &mut Lab) {
        lab.click("К парольной фразе");
        // Advance the synthetic clock past the scroll animation.
        lab.draw_input(RawInput {
            time: Some(lab.ctx.input(|i| i.time) + 1.),
            ..Default::default()
        });
    }

    #[test]
    fn setup_each_of_seven_starting_numbers_survives_reorder_and_cold_open_offline() {
        // Every number moves. Treating the initial choice as a row index would
        // select the wrong slot after the permutation in every case.
        let order = [7, 5, 4, 3, 2, 1, 6];
        for first in 1..=7 {
            check_new_vault(first, order, |lab| {
                lab.viewport = vec2(420., 480.);
                lab.click("Семь");
                lab.click(&format!("№{first}"));
                lab.click("Изменить порядок");
                lab.click("№2");
                lab.click("№1");
                lab.click("Отменить");
                lab.wait_for_labels(
                    &format!("Открыть место №{first}"),
                    &[("Изменить порядок", 1)],
                );
                lab.click("Изменить порядок");
                for (a, b) in [(1, 7), (2, 5), (3, 4), (6, 1)] {
                    lab.click(&format!("№{a}"));
                    lab.click(&format!("№{b}"));
                }
                lab.click("Сохранить порядок");
                let displayed = lab
                    .draw(vec![])
                    .shapes
                    .into_iter()
                    .filter_map(|s| match s.shape {
                        Shape::Text(t) => t.galley.text().strip_prefix('№')?.parse::<u64>().ok(),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(displayed, order);
                lab.wait_for_labels(
                    &format!("Открыть место №{first}"),
                    &[("Изменить порядок", 1)],
                );
                jump_to_setup_phrase(lab);
            });
        }
    }

    fn check_new_vault(first: u64, order: [u64; 7], choose: impl FnOnce(&mut Lab)) {
        use oblique_store::Record;
        use std::sync::atomic::AtomicBool;
        let tmp = tempfile::tempdir().unwrap();
        let base = crate::lab_dir(&tmp).unwrap();
        let root = base.join("profile");
        oblique_store::private_directory(&root).unwrap();
        let src = base.join("sample.mawpreset");
        let bytes =
            br##"{"format":"mawgram-preset-v1","settings":{"maw_accent_color":"#30517C"}}"##;
        std::fs::write(&src, bytes).unwrap();
        let import = root.join("import");
        let current = oblique_migration::preview_preset(&src)
            .unwrap()
            .review_against(None)
            .unwrap()
            .commit(&import, &AtomicBool::new(false))
            .unwrap();
        // Only generated settings and a new disposable vault. No network command.
        let new_app = || {
            let mut lab = Lab::new(root.clone(), false);
            lab.app.startup.lab = false;
            lab
        };
        let wait_local = |lab: &mut Lab| {
            let start = Instant::now();
            while lab.app.job.is_some() {
                assert!(start.elapsed() < Duration::from_secs(60));
                thread::sleep(Duration::from_millis(20));
                lab.app.poll(&lab.ctx);
            }
            assert!(lab.app.local.is_some());
            assert_eq!(lab.app.model.auth, Auth::Offline);
            assert_eq!(lab.app.page, Page::Login);
            assert_eq!(lab.app.settings.slots, order);
            assert_eq!(lab.app.settings.active, first);
            assert_eq!(lab.app.model.scope.account, AccountId(first));
            assert_eq!(lab.app.settings.theme.accent, [48, 81, 124]);
            assert_eq!(lab.app.settings.theme.mode, Mode::Expressive);
            assert_eq!(
                lab.app.settings.theme.opacity,
                Settings::default().theme.opacity
            );
            let title = format!("Место №{first}");
            lab.wait_for_labels(
                "Место свободно. Вход не выполнен.",
                &[(&title, 1), (&format!("Аккаунт №{first}"), 0)],
            );
            lab.click("Аккаунты");
            lab.wait_for_labels(
                "Записи сеансов Oblique  0 из 7",
                &[("Вход не выполнен", 7), ("Выбрано", 1), ("Активный", 0)],
            );
            lab.assert_selected_slot(first);
            lab.click(&title);
            assert_eq!(lab.app.page, Page::Login);
            assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
            let local = lab.app.local.take().unwrap();
            for slot in 1..=7 {
                for key in [
                    Record::Session(slot),
                    Record::Owner(slot),
                    Record::Outbox(slot),
                    Record::Drafts(slot),
                ] {
                    assert!(local.store.read(key).unwrap().is_none());
                }
            }
            local.finish();
        };
        let mut lab = new_app();
        lab.click("Открыть отчёт о переносе");
        lab.click("Продолжить");
        choose(&mut lab);
        assert_eq!(lab.app.settings.slots, [1]);
        assert_eq!(lab.app.settings.active, 1);
        assert!(!root.join("profile.redb").exists());
        let phrase = "disposable test material";
        for field in ["Локальная фраза", "Повторите фразу"] {
            lab.click(field);
            lab.draw(vec![Event::Text(phrase.into())]);
        }
        lab.click("Создать локальный профиль");
        lab.viewport = vec2(1340., 950.);
        wait_local(&mut lab);
        drop(lab);
        let mut reopened = new_app();
        assert_eq!(reopened.app.page, Page::Unlock);
        assert!(reopened.app.setup.is_none());
        reopened.click("Локальная фраза");
        reopened.draw(vec![Event::Text(phrase.into())]);
        reopened.click("Разблокировать");
        wait_local(&mut reopened);
        assert!(oblique_migration::reopen(&import).unwrap().as_ref() == Some(&current));
        assert_eq!(std::fs::read(&src).unwrap(), bytes);
    }

    #[test]
    fn edit_is_discarded_before_waiting_for_a_lock_or_account_switch() {
        let tmp = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&tmp).unwrap().join("edit"), false);
        crate::model::fixture::load(&mut lab.app.model, 1, 2);
        for action in [AfterSave::Switch(2), AfterSave::Lock] {
            let m = &mut lab.app.model;
            let row = &m.timelines[&tg::PeerId(1)].rows[1];
            m.change = crate::actions::Change::new(m.scope, row, crate::actions::Operation::Edit);
            assert!(m.change.is_some());
            lab.app.pending = Some(AfterSave::ConfirmProfile);
            if action == AfterSave::Lock {
                lab.app.request_protection(&lab.ctx, action);
            } else {
                lab.app.defer(action);
            }
            assert!(lab.app.model.change.is_none());
            assert_eq!(lab.app.pending, Some(AfterSave::ConfirmProfile));
        }
    }

    #[test]
    fn lab_schedule_keeps_history_and_preview_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&tmp).unwrap().join("schedule"), false);
        let peer = tg::PeerId(1);
        let m = &mut lab.app.model;
        crate::model::fixture::load(m, 2, 5);
        let preview = m.dialog(peer).unwrap().preview.clone();
        let rows = m.timelines[&peer].rows.len();
        m.drafts.insert(1, "lab".into());
        let mut options = tg::SendOptions {
            silent: true,
            no_webpage: true,
            schedule_date: Some(1),
        };
        m.set_send_options(peer, options);
        m.request_send(peer);
        assert!(m.commands.is_empty() && m.error && m.send_requested.is_empty());
        assert_eq!(m.composer(peer), "lab");
        let date = i32::try_from(jiff::Timestamp::now().as_second() + 600).unwrap();
        options.schedule_date = Some(date);
        m.set_send_options(peer, options);
        m.request_send(peer);
        let cmd = m.commands.pop().unwrap();
        lab.app.submit(cmd);
        let m = &lab.app.model;
        assert!(m.pending.is_empty() && m.send_requested.is_empty());
        assert!(m.composer(peer).is_empty() && !m.error);
        assert_eq!(m.send_options(peer), tg::SendOptions::default());
        assert_eq!(m.timelines[&peer].rows.len(), rows);
        assert_eq!(m.dialog(peer).unwrap().preview, preview);
        assert!(
            m.notice
                .as_ref()
                .unwrap()
                .contains(&crate::chats::schedule::label(date))
        );
    }

    #[test]
    fn background_auth_redirects_only_the_pending_login_or_lost_chat_session() {
        for page in [
            Page::Accounts,
            Page::Settings,
            Page::About,
            Page::Player,
            Page::Wizard,
            Page::Unlock,
        ] {
            assert_eq!(page.after_auth(Auth::Offline), page);
            assert_eq!(page.after_auth(Auth::RestoreRejected), page);
            assert_eq!(page.after_auth(Auth::Authorized), page);
        }
        for step in [
            Auth::Offline,
            Auth::Login,
            Auth::Code,
            Auth::Password,
            Auth::Qr,
        ] {
            assert_eq!(Page::Login.after_auth(step), Page::Login);
        }
        assert_eq!(Page::Login.after_auth(Auth::Authorized), Page::Chats);
        assert_eq!(Page::Chats.after_auth(Auth::Offline), Page::Login);
        assert_eq!(Page::Contacts.after_auth(Auth::Offline), Page::Login);
        assert_eq!(Page::SignOut.after_auth(Auth::Offline), Page::Login);
        assert_eq!(Page::SignOut.after_auth(Auth::Authorized), Page::SignOut);
    }

    #[test]
    fn background_auth_keeps_the_page_chosen_after_starting_the_worker() {
        let dir = tempfile::tempdir().unwrap();
        let mut lab = slot_lab(&crate::lab_dir(&dir).unwrap().join("background-auth"), true);
        assert_eq!(lab.app.page, Page::Login);
        // An idle worker only posts its initial Offline. Never submit Connect.
        lab.app.client = Some(
            Telegram::with_profile(
                lab.app.model.scope,
                lab.app.local.as_ref().unwrap().store.clone(),
                tg::Credentials::new(1, "0".repeat(32)).unwrap(),
                Network::default(),
                Arc::new(|| {}),
            )
            .unwrap(),
        );
        lab.app.go(Page::Settings);
        // Wait for consumption, not a fixed number of frames. Auth always
        // wipes this input, even when the visible page should not change.
        lab.app.entry.push_str("synthetic");
        let start = Instant::now();
        while !lab.app.entry.is_empty() {
            lab.app.poll(&lab.ctx);
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::yield_now();
        }
        lab.app.client.take().unwrap().shutdown().unwrap();
        lab.app.local.take().unwrap().finish();
        assert_eq!(lab.app.page, Page::Settings);
        assert!(lab.app.model.commands.is_empty());
    }

    #[test]
    fn lost_worker_drops_authorized_state_without_replaying_commands() {
        let tmp = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&tmp).unwrap().join("worker"), false);
        let peer = tg::PeerId(1);
        let m = &mut lab.app.model;
        crate::model::fixture::load(m, 2, 5);
        m.drafts.insert(1, "draft".into());
        m.request_send(peer);
        m.dialogs[m.indices[&peer]].unread = 1;
        m.request_read(peer, tg::MessageId(5), false);
        assert_eq!(m.commands.len(), 2);
        lab.app.entry.push_str("temporary");
        lab.app.worker_lost(&lab.ctx, tg::Failure::Stopped);
        assert_eq!(lab.app.page, Page::Login);
        assert!(lab.app.entry.is_empty() && lab.app.client.is_none());
        let m = &mut lab.app.model;
        assert_eq!(m.auth, Auth::Offline);
        assert!(m.commands.is_empty() && m.send_requested.is_empty());
        assert!(m.dialogs.is_empty() && m.timelines.is_empty() && m.drafts.is_empty());
        m.ingest(m.scope, tg::Event::Auth(Auth::Authorized));
        assert_eq!(m.drafts[&1], "draft");
        assert!(matches!(
            m.commands.as_slice(),
            [Command::Dialogs { archived: false }]
        ));
    }

    #[test]
    fn lab_typing_key_ignores_repeats_and_never_queues_a_command() {
        let dir = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("lab"), false);
        crate::model::fixture::load(&mut lab.app.model, 3, 10);
        lab.app.go(Page::Chats);
        let key = |repeat, pressed| Event::Key {
            key: egui::Key::F9,
            physical_key: None,
            pressed,
            repeat,
            modifiers: Default::default(),
        };
        let shown = |f: egui::FullOutput| {
            f.shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text()=="печатает…"))
        };
        assert!(!shown(lab.draw(vec![])));
        assert!(shown(lab.draw(vec![key(false, true)])));
        assert!(shown(lab.draw(vec![key(true, true), key(false, false)])));
        assert!(!shown(lab.draw(vec![key(false, true)])));
        assert!(lab.app.model.commands.is_empty() && lab.app.client.is_none());
    }

    #[test]
    fn lab_counts_key_toggles_last_text_without_submitting_anything() {
        let dir = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("lab"), false);
        crate::model::fixture::load(&mut lab.app.model, 3, 10);
        lab.app.go(Page::Chats);
        let key = |repeat, pressed, modifiers| Event::Key {
            key: egui::Key::F10,
            physical_key: None,
            pressed,
            repeat,
            modifiers,
        };
        let empty = |lab: &Lab| {
            lab.app.model.timelines[&tg::PeerId(1)]
                .reaction_counts(tg::MessageId(10))
                .is_empty()
        };
        lab.draw(vec![]);
        lab.draw(vec![
            key(false, true, egui::Modifiers::CTRL),
            key(false, false, egui::Modifiers::CTRL),
        ]);
        assert!(empty(&lab));
        lab.draw(vec![key(false, true, Default::default())]);
        assert!(!empty(&lab));
        lab.draw(vec![
            key(true, true, Default::default()),
            key(false, false, Default::default()),
        ]);
        assert!(!empty(&lab));
        lab.draw(vec![key(false, true, Default::default())]);
        assert!(empty(&lab));
        assert!(lab.app.model.commands.is_empty() && lab.app.client.is_none());
    }

    #[test]
    fn lock_revokes_shot_before_profile_save() {
        let dir = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("lab"), false);
        crate::model::fixture::load(&mut lab.app.model, 3, 10);
        crate::chats::shot::begin(&mut lab.app.model, tg::PeerId(1), tg::MessageId(6));
        assert!(lab.app.model.shot.is_some());
        lab.app.lock(&lab.ctx);
        assert!(lab.app.model.shot.is_none());
    }

    #[test]
    fn a_link_reaches_the_clipboard_only_while_its_chat_is_in_front() {
        use crate::chats::message_link;
        type Leave = fn(&mut Lab);
        let cases: [Leave; 7] = [
            |_| (),
            |lab| lab.app.go(Page::Settings),
            |lab| lab.app.defer(AfterSave::Switch(2)),
            |lab| lab.app.lock(&lab.ctx.clone()),
            |lab| {
                lab.draw(vec![Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                }]);
            },
            |lab| {
                lab.draw([false, true].map(Event::WindowFocused).into());
            },
            |lab| {
                let scope = lab.app.model.scope;
                lab.app.model.ingest(scope, tg::Event::Auth(Auth::Offline));
                lab.app.page = lab.app.page.after_auth(Auth::Offline);
            },
        ];
        for (i, leave) in cases.into_iter().enumerate() {
            let dir = tempfile::tempdir().unwrap();
            let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("lab"), false);
            crate::model::fixture::load(&mut lab.app.model, 3, 10);
            lab.app.go(Page::Chats);
            lab.draw(vec![]);
            let (peer, id) = (tg::PeerId(-1_000_000_000_003), tg::MessageId(6));
            let link = tg::MessageLink::private(peer, id).unwrap();
            let front = lab.app.model.primary.unwrap();
            message_link::begin(&lab.ctx, &mut lab.app.model, front, id);
            // The lab would answer by itself.
            lab.app.model.commands.clear();
            leave(&mut lab);
            assert_eq!(lab.app.model.message_link.is_some(), i == 0, "{i}");
            // Escape and another window. Someone may be about to paste the link.
            let told = lab.app.model.notice.as_deref();
            let told = told.is_some_and(|n| n.starts_with("Ссылка не скопирована"));
            assert_eq!(told, matches!(i, 4 | 5), "{i}");
            let answer = |app: &mut App, result| {
                let event = tg::Event::MessageLink { request: 1, result };
                app.model.ingest(app.model.scope, event);
            };
            answer(&mut lab.app, Ok(link));
            let out = lab.draw(vec![]);
            let copy = |c: &_| matches!(c, egui::OutputCommand::CopyText(_));
            let copied = out.platform_output.commands.iter().any(copy);
            assert_eq!(copied, i == 0, "{i}");
            // The worker loses the connection first and explains it next.
            lab.app.model.notice = None;
            answer(&mut lab.app, Err(tg::Failure::Timeout));
            assert_eq!(lab.app.model.notice.is_some(), i == 6, "{i}");
        }
        // The lab answers without a network.
        let dir = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("lab"), false);
        crate::model::fixture::demo(&mut lab.app.model, 9, 10);
        lab.app.go(Page::Chats);
        let (peer, id) = (tg::PeerId(-1_000_000_000_007), tg::MessageId(6));
        lab.app.model.open(peer);
        message_link::begin(&lab.ctx, &mut lab.app.model, peer, id);
        lab.draw(vec![]);
        let copied = lab.draw(vec![]).platform_output.commands;
        assert!(
            copied
                .iter()
                .any(|c| matches!(c, egui::OutputCommand::CopyText(text)
            if text == "https://t.me/c/7/6"))
        );
    }

    #[test]
    fn leaving_the_chats_or_the_account_reports_a_lost_copy_and_a_lock_does_not() {
        for case in 0..3 {
            let dir = tempfile::tempdir().unwrap();
            let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("lab"), false);
            let m = &mut lab.app.model;
            crate::model::fixture::load(m, 3, 10);
            crate::chats::shot::begin(m, tg::PeerId(1), tg::MessageId(6));
            crate::chats::shot::tests::start_copy(m, false);
            m.notice = None;
            // A write in progress keeps the old account on the screen.
            lab.app.pending = Some(AfterSave::ConfirmProfile);
            match case {
                0 => lab.app.go(Page::Settings),
                1 => lab.app.defer(AfterSave::Switch(2)),
                _ => lab.app.lock(&lab.ctx),
            }
            let m = &lab.app.model;
            let expected = (case < 2).then_some(crate::chats::shot::NOT_COPIED);
            assert!(
                m.shot.is_none() && m.notice.as_deref() == expected,
                "{case}"
            );
        }
    }

    #[test]
    fn chat_keys_do_not_leak_across_back_or_lock() {
        use egui::{Key, Modifiers};
        let dir = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("lab"), false);
        crate::model::fixture::load(&mut lab.app.model, 3, 10);
        let key = |key, modifiers| {
            [true, false]
                .map(|pressed| Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                })
                .into()
        };
        lab.app.go(Page::Settings);
        lab.draw(vec![]);
        lab.draw(key(Key::Escape, Modifiers::NONE));
        assert_eq!(lab.app.page, Page::Chats);
        assert_eq!(lab.app.model.primary, Some(tg::PeerId(1)));
        let before = lab.app.settings.theme.night;
        lab.draw(key(Key::F6, Modifiers::COMMAND));
        assert_eq!(lab.app.settings.theme.night, before);
        let id = crate::chat_keys::composer_id(lab.app.model.scope, tg::PeerId(1));
        assert!(lab.ctx.memory(|mem| mem.has_focus(id)));
        forget_inputs(&lab.ctx);
        lab.app.go(Page::Unlock);
        lab.draw(key(Key::PageDown, Modifiers::COMMAND));
        assert_eq!(lab.app.page, Page::Unlock);
        assert_eq!(lab.app.model.primary, Some(tg::PeerId(1)));
    }

    #[test]
    fn session_boundary_clears_label_selection_and_open_context_menus() {
        let ctx = egui::Context::default();
        let frame = |events| {
            let mut rect = Rect::NOTHING;
            ctx.run_ui(
                RawInput {
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    rect = ui
                        .add(egui::Label::new("Synthetic search result").selectable(true))
                        .rect;
                },
            )
            .drop_without_applying_deltas();
            rect
        };
        let rect = frame(vec![]);
        let start = rect.left_center() + vec2(4., 0.);
        let end = rect.right_center() - vec2(4., 0.);
        let button = |pos, pressed| Event::PointerButton {
            button: PointerButton::Primary,
            pos,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![Event::PointerMoved(start), button(start, true)]);
        frame(vec![Event::PointerMoved(end)]);
        frame(vec![button(end, false)]);
        let selection = ctx.plugin::<egui::text_selection::LabelSelectionState>();
        assert!(selection.lock().has_selection());
        egui::Popup::open_id(&ctx, egui::Id::unique("previous-account-menu"));
        assert!(egui::Popup::is_any_open(&ctx));
        forget_inputs(&ctx);
        assert!(!selection.lock().has_selection());
        assert!(!egui::Popup::is_any_open(&ctx));
    }

    #[test]
    fn cleared_secret_does_not_remain_in_undo() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("protected-entry");
        let mut secret = String::from("synthetic-widget-only");
        for i in 0..3 {
            let mut out = ctx.run_ui(
                RawInput {
                    time: Some(i as f64),
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    let response = ui.add(TextEdit::singleline(&mut secret).id(id).password(true));
                    response.request_focus();
                    clear_undo(response);
                },
            );
            out.textures_delta.clear();
        }
        secret.zeroize();
        assert!(
            !TextEdit::load_state(&ctx, id)
                .unwrap()
                .undoer()
                .has_undo(&Default::default())
        );
        forget_inputs(&ctx);
        assert!(TextEdit::load_state(&ctx, id).is_none());
    }
    // These tests go through the ordinary application switch, never the
    // lab_select shortcut. Only a new temporary vault and generated data exist.
    fn slot_lab(root: &std::path::Path, create: bool) -> Lab {
        let mut lab = Lab::new(root.to_owned(), false);
        lab.app.startup.lab = false;
        let (local, settings) = Local::unlock(
            root,
            Zeroizing::new("synthetic-local-pass".into()),
            create,
            Settings {
                slots: vec![1, 4, 2, 7, 6, 5, 3],
                ..Default::default()
            },
            lab.ctx.clone(),
        )
        .unwrap();
        lab.app.local = Some(local);
        lab.app.settings = settings;
        lab.app.pass_exists = true;
        lab.app.activate(lab.app.settings.active);
        wait_for_slot(&mut lab);
        lab
    }

    fn wait_for_slot(lab: &mut Lab) {
        let start = Instant::now();
        while lab.app.pending.is_some()
            || lab.app.job.is_some()
            || lab.app.protection.is_some()
            || (lab.app.local.is_some() && !lab.app.model.drafts_ready && !lab.app.read_error)
        {
            lab.app.poll(&lab.ctx);
            // A busy machine needs many seconds for one passphrase.
            assert!(start.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(3));
        }
    }

    fn saved_slot(lab: &Lab) -> Settings {
        let bytes = lab
            .app
            .local
            .as_ref()
            .unwrap()
            .store
            .read(oblique_store::Record::Preferences)
            .unwrap()
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn slot_switch_rejects_corrupt_target_and_can_leave_unreadable_active_after_restart() {
        use oblique_store::Record;
        let dir = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&dir).unwrap().join("switch");
        let mut lab = slot_lab(&root, true);
        let store = lab.app.local.as_ref().unwrap().store.clone();
        for n in 1..=7 {
            store
                .write(Record::Owner(n), &(n as i64).to_le_bytes())
                .unwrap();
            store
                .write(
                    Record::Drafts(n),
                    format!(r#"{{"1":"draft {n}"}}"#).as_bytes(),
                )
                .unwrap();
        }
        let bad = b"invalid test record";
        store.write(Record::Drafts(4), bad).unwrap();
        crate::model::fixture::load(&mut lab.app.model, 3, 4);
        lab.app.model.drafts.insert(1, "draft 1".into());
        lab.app.model.draft_changed = true;
        let source = lab.app.model.scope;
        lab.app.switch(&lab.ctx, 4);
        wait_for_slot(&mut lab);
        assert_eq!(lab.app.model.scope, source);
        assert_eq!(lab.app.model.auth, Auth::Authorized);
        assert_eq!(lab.app.model.drafts[&1], "draft 1");
        assert!(lab.app.model.error && !lab.app.read_error && !lab.app.save_error);
        assert_eq!(saved_slot(&lab).active, 1);
        assert_eq!(&**store.read(Record::Drafts(4)).unwrap().unwrap(), bad);
        for n in [5, 2, 7, 6, 3, 1] {
            let stale = lab.app.model.scope;
            lab.app.switch(&lab.ctx, n);
            wait_for_slot(&mut lab);
            assert_eq!(saved_slot(&lab).active, n);
            assert_eq!(lab.app.settings.active, n);
            let model = &mut lab.app.model;
            assert_eq!(model.scope.account.0, n);
            assert!(model.scope.generation > stale.generation);
            model.ingest(stale, tg::Event::Auth(Auth::Authorized));
            assert_eq!(model.auth, Auth::Offline);
            assert!(model.drafts.is_empty() && model.commands.is_empty());
            model.ingest(model.scope, tg::Event::Auth(Auth::Authorized));
            assert_eq!(model.drafts[&1], format!("draft {n}"));
        }
        // Damage only the selected slot between opens. Other slots must
        // remain reachable, and neither malformed record may be rewritten.
        store.write(Record::Drafts(1), bad).unwrap();
        drop(store);
        lab.app.local.take().unwrap().finish();
        drop(lab);
        let mut lab = slot_lab(&root, false);
        assert!(lab.app.read_error);
        lab.app.switch(&lab.ctx, 7);
        wait_for_slot(&mut lab);
        assert!(!lab.app.read_error && lab.app.model.drafts.is_empty());
        assert_eq!(saved_slot(&lab).active, 7);
        let local = lab.app.local.take().unwrap();
        for n in [1, 4] {
            assert_eq!(
                &**local.store.read(Record::Drafts(n)).unwrap().unwrap(),
                bad
            );
        }
        local.finish();
        let mut reopened = slot_lab(&root, false);
        assert_eq!(reopened.app.settings.active, 7);
        assert!(reopened.app.model.drafts.is_empty());
        let model = &mut reopened.app.model;
        model.ingest(model.scope, tg::Event::Auth(Auth::Authorized));
        assert_eq!(model.drafts[&1], "draft 7");
        reopened.app.local.take().unwrap().finish();
    }

    #[test]
    fn slot_switch_waits_for_pending_send_and_invalidates_the_screen_on_shutdown_failure() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&dir).unwrap().join("send");
        let mut lab = slot_lab(&root, true);
        let peer = tg::PeerId(1);
        let m = &mut lab.app.model;
        crate::model::fixture::load(m, 3, 4);
        m.drafts.insert(1, "queued".into());
        m.draft_changed = true;
        m.request_send(peer);
        let Some(Command::Send { request, .. }) = m.commands.pop() else {
            panic!()
        };
        lab.app.switch(&lab.ctx, 7);
        assert!(lab.app.pending.is_none() && lab.app.job.is_none());
        assert_eq!(lab.app.settings.active, 1);
        assert!(lab.app.model.send_requested.contains_key(&peer));
        assert_eq!(lab.app.model.drafts[&1], "queued");
        let m = &mut lab.app.model;
        m.ingest(
            m.scope,
            tg::Event::Pending {
                reply_to: None,
                options: Default::default(),
                request: Some(request),
                peer,
                random_id: 123,
                text: "queued".into(),
            },
        );
        assert!(m.send_requested.is_empty() && m.drafts.is_empty());
        // A failed join cannot leave an authorized model without a worker.
        let mut settings = lab.app.settings.clone();
        settings.active = 7;
        lab.app.finish_switch(
            &lab.ctx,
            Box::new(profile::Selection {
                settings,
                drafts: Default::default(),
                view: Default::default(),
            }),
            || Err(tg::Failure::Stopped),
        );
        wait_for_slot(&mut lab);
        lab.app.back();
        assert_eq!(lab.app.page, Page::Login);
        assert_eq!(lab.app.model.auth, Auth::Offline);
        assert!(lab.app.client.is_none() && lab.app.model.dialogs.is_empty());
        assert!(lab.app.model.commands.is_empty() && lab.app.model.timelines.is_empty());
        assert_eq!(saved_slot(&lab).active, 1);
        lab.app.switch(&lab.ctx, 7);
        wait_for_slot(&mut lab);
        assert_eq!(saved_slot(&lab).active, 7);
        lab.app.local.take().unwrap().finish();
    }

    #[test]
    fn slot_switch_add_skips_occupied_gap_and_preserves_orphaned_records() {
        use oblique_store::Record;
        let dir = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&dir).unwrap().join("gap");
        let mut lab = slot_lab(&root, true);
        lab.app.settings.slots = vec![1];
        let store = lab.app.local.as_ref().unwrap().store.clone();
        store.write(Record::Outbox(2), b"orphan fixture").unwrap();
        lab.app.defer(AfterSave::Add(2));
        assert_eq!(lab.app.settings.slots, [1]);
        wait_for_slot(&mut lab);
        assert_eq!(lab.app.settings.slots, [1, 3]);
        assert_eq!(lab.app.settings.active, 3);
        assert_eq!(saved_slot(&lab).slots, [1, 3]);
        assert!(store.vacant(3).unwrap());

        // When every other number is taken, reject the Add without claiming
        // the gap or reshuffling the user's existing account order.
        let full: Vec<_> = (1..=100).rev().filter(|&n| n != 2).collect();
        lab.app.settings.slots = full.clone();
        let scope = lab.app.model.scope;
        lab.app.defer(AfterSave::Add(2));
        wait_for_slot(&mut lab);
        assert_eq!(lab.app.model.scope, scope);
        assert!(lab.app.model.error && !lab.app.save_error);
        assert_eq!(saved_slot(&lab).slots, full);
        assert_eq!(
            &**store.read(Record::Outbox(2)).unwrap().unwrap(),
            b"orphan fixture"
        );
        drop(store);
        lab.app.local.take().unwrap().finish();
    }

    #[test]
    fn slot_switch_late_lock_cancels_before_commit_and_rejected_publication_stays_offline() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&dir).unwrap().join("late");
        let mut lab = slot_lab(&root, true);
        let candidate = |slot| {
            Box::new(profile::Selection {
                settings: Settings {
                    slots: (1..=7).collect(),
                    active: slot,
                    ..Default::default()
                },
                drafts: Default::default(),
                view: Default::default(),
            })
        };
        // Simulate a rejected preference record at the final publish step.
        lab.app.finish_switch(&lab.ctx, candidate(8), || Ok(()));
        wait_for_slot(&mut lab);
        assert!(lab.app.model.error);
        assert_eq!(lab.app.model.auth, Auth::Offline);
        assert_eq!(saved_slot(&lab).active, 1);
        assert_eq!(lab.app.settings.active, 1);

        let (release, wait) = mpsc::sync_channel(1);
        lab.app.finish_switch(&lab.ctx, candidate(7), move || {
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(())
        });
        assert!(lab.app.job.is_some());
        lab.draw(vec![Event::Key {
            key: egui::Key::L,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }]);
        assert_eq!(lab.app.protection, Some(AfterSave::Lock));
        assert!(lab.app.switch_ticket.is_none());
        release.send(()).unwrap();
        wait_for_slot(&mut lab);
        assert!(lab.app.local.is_none());
        assert_eq!(lab.app.page, Page::Unlock);
        let mut reopened = slot_lab(&root, false);
        assert_eq!(reopened.app.settings.active, 1);
        assert_eq!(reopened.app.settings.slots, [1, 4, 2, 7, 6, 5, 3]);
        reopened.app.defer(AfterSave::Add(8));
        wait_for_slot(&mut reopened);
        let after = saved_slot(&reopened);
        assert_eq!(after.active, 8);
        assert_eq!(after.slots, [1, 4, 2, 7, 6, 5, 3, 8]);
        assert!(reopened.app.model.drafts.is_empty());
        reopened.app.local.take().unwrap().finish();
    }

    #[test]
    fn lock_and_close_signal_login_cancellation_before_a_pending_save_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&dir).unwrap().join("protection");
        let mut lab = slot_lab(&root, true);
        let store = lab.app.local.as_ref().unwrap().store.clone();
        let scope = lab.app.model.scope;
        // This worker stays offline. Observe the command without constructing
        // a transport or reading credentials from the system.
        lab.app.client = Some(
            Telegram::with_profile(
                scope,
                store.clone(),
                tg::Credentials::new(1, "0".repeat(32)).unwrap(),
                Network::default(),
                Arc::new(|| {}),
            )
            .unwrap(),
        );
        lab.app.switch(&lab.ctx, 7);
        for (action, auth) in [
            (AfterSave::Lock, Auth::Qr),
            (AfterSave::Close, Auth::Offline),
        ] {
            // The worker may already have started a login whose first event
            // has not reached the model yet.
            lab.app.model.auth = auth;
            lab.app.entry.push_str("synthetic input");
            let mut signalled = false;
            lab.app
                .request_protection_with(&lab.ctx, action, |client, active, command| {
                    assert_eq!(client.scope(), scope);
                    assert_eq!(active, scope);
                    assert!(matches!(command, Command::CancelLogin));
                    signalled = true;
                    // Idle and already-authorized workers both reject this
                    // signal. Neither result should interrupt protection.
                    let result = client.submit(active, command);
                    assert_eq!(result, Err(tg::Failure::State));
                    result
                });
            assert!(signalled && lab.app.entry.is_empty());
            assert_eq!(lab.app.protection, Some(action));
            assert_eq!(lab.app.pending, Some(AfterSave::Switch(7)));
            assert!(!lab.app.model.error);
        }
        wait_for_slot(&mut lab);
        assert!(lab.app.joining);
        assert_eq!(saved_slot(&lab).active, 1);
        lab.app.client.take().unwrap().shutdown().unwrap();
        assert!(store.vacant(1).unwrap());
        lab.app.local.take().unwrap().finish();
    }

    #[test]
    fn slot_switch_ready_in_same_frame_as_lock_or_close_does_not_publish() {
        use egui::{ViewportCommand, ViewportEvent, ViewportId};
        for close in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = crate::lab_dir(&dir).unwrap().join("frame");
            let mut lab = slot_lab(&root, true);
            let mut input = RawInput::default();
            if close {
                lab.app.defer(AfterSave::Add(8));
                input
                    .viewports
                    .get_mut(&ViewportId::ROOT)
                    .unwrap()
                    .events
                    .push(ViewportEvent::Close);
            } else {
                lab.app.switch(&lab.ctx, 7);
                input.events.push(Event::Key {
                    key: egui::Key::L,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                });
            }
            // The overview runs on the same FIFO writer, so its receipt proves
            // Prepared is already waiting before the frame handles this input.
            let local = lab.app.local.as_ref().unwrap();
            let store = local.store.clone();
            local
                .overview(&[1])
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert!(lab.app.pending.is_some());
            let output = lab.draw_input(input);
            assert!(lab.app.pending.is_none() && lab.app.protection.is_none());
            if close {
                let commands = &output.viewport_output[&ViewportId::ROOT].commands;
                assert!(commands.contains(&ViewportCommand::CancelClose));
                assert!(commands.contains(&ViewportCommand::Close));
                assert!(lab.app.joining);
                lab.app.local.take().unwrap().finish();
            } else {
                assert!(lab.app.local.is_none());
                assert_eq!(lab.app.page, Page::Unlock);
                wait_for_slot(&mut lab);
            }
            let bytes = store
                .read(oblique_store::Record::Preferences)
                .unwrap()
                .unwrap();
            let settings: Settings = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(settings.active, 1);
            assert_eq!(settings.slots, [1, 4, 2, 7, 6, 5, 3]);
        }
    }

    #[test]
    fn profile_receipt_does_not_end_protection_while_a_send_is_pending() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&dir).unwrap().join("confirm-lock");
        let mut lab = slot_lab(&root, true);
        let scope = lab.app.model.scope;
        let store = lab.app.local.as_ref().unwrap().store.clone();
        lab.app.client = Some(
            Telegram::with_profile(
                scope,
                store,
                tg::Credentials::new(1, "0".repeat(32)).unwrap(),
                Network::default(),
                Arc::new(|| {}),
            )
            .unwrap(),
        );
        let peer = tg::PeerId(1);
        let m = &mut lab.app.model;
        crate::model::fixture::load(m, 3, 4);
        m.drafts.insert(1, "queued".into());
        m.request_send(peer);
        let Some(Command::Send { request, .. }) = m.commands.pop() else {
            panic!()
        };
        lab.app.defer(AfterSave::ConfirmProfile);
        assert_eq!(lab.app.pending, Some(AfterSave::ConfirmProfile));
        lab.app.lock(&lab.ctx);
        let start = Instant::now();
        while lab.app.pending.is_some() {
            lab.app.poll(&lab.ctx);
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(lab.app.protection, Some(AfterSave::Lock));
        assert!(lab.app.client.is_some() && lab.app.local.is_some());
        assert!(lab.app.model.send_requested.contains_key(&peer));
        lab.app.model.ingest(
            scope,
            tg::Event::Pending {
                reply_to: None,
                options: Default::default(),
                request: Some(request),
                peer,
                random_id: 123,
                text: "queued".into(),
            },
        );
        assert!(lab.app.model.send_requested.is_empty());
        lab.app.advance_protection(&lab.ctx);
        assert_eq!(lab.app.pending, Some(AfterSave::Lock));
        wait_for_slot(&mut lab);
        assert_eq!(lab.app.page, Page::Unlock);
        assert!(lab.app.client.is_none() && lab.app.local.is_none());
    }

    #[test]
    fn seven_places_wait_for_writer_ack_before_claiming_import_or_switching() {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::lab_dir(&dir).unwrap();
        let root = base.join("confirm");
        let source = base.join("style.mawpreset");
        let bytes = br#"{"format":"mawgram-preset-v1","settings":{"exd_paste_guard":false}}"#;
        std::fs::write(&source, bytes).unwrap();
        let mut lab = slot_lab(&root, true);
        lab.viewport.y = 1800.;
        let slots = lab.app.settings.slots.clone();
        lab.app.go(Page::Wizard);
        lab.app.wizard.stage_test_preset(&source);
        lab.app.local.as_ref().unwrap().stop_at_next_barrier();
        lab.click("Перенести настройки");
        assert!(lab.app.save_error && lab.app.shield.is_none());
        assert!(!lab.app.settings.paste_guard);
        let (_hold, rx) = std::sync::mpsc::channel();
        lab.app.job = Some(rx);
        lab.app.retry_write(&lab.ctx);
        assert!(lab.app.save_error && lab.app.pending.is_none());
        lab.app.job = None;
        lab.wait_for_labels(
            "Запись профиля не подтверждена.",
            &[
                ("Повторить запись", 1),
                ("Настройки сохранены. Проверьте оформление.", 0),
                ("Откатить перенос", 0),
            ],
        );
        lab.click("Повторить запись");
        lab.wait_for_labels(
            "Настройки сохранены. Проверьте оформление.",
            &[("Откатить перенос", 1)],
        );
        assert!(!lab.app.save_error && lab.app.pending.is_none());
        assert!(!saved_slot(&lab).paste_guard);
        assert_eq!(saved_slot(&lab).slots, slots);
        lab.click("Продолжить");
        lab.click("Аккаунты");
        lab.wait_for_labels("Место №4", &[("Выбрано", 1)]);
        lab.click("Изменить порядок");
        lab.click("Ниже");
        lab.app.local.as_ref().unwrap().stop_at_next_barrier();
        lab.click("Сохранить порядок");
        lab.wait_for_labels(
            "Запись профиля не подтверждена.",
            &[("Добавить аккаунт", 0), ("Место №4", 0), ("Назад", 1)],
        );
        lab.click("Назад");
        let failed = "Не удалось проверить запись Oblique. Откройте «Аккаунты».";
        lab.wait_for_labels(failed, &[("Подключиться к Telegram", 0)]);
        lab.click("Повторить запись");
        lab.wait_for_labels(
            "Место свободно. Вход не выполнен.",
            &[(failed, 0), ("Подключиться к Telegram", 1)],
        );
        assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
        lab.app.local.take().unwrap().finish();
        drop(lab);
        let cold = slot_lab(&root, false);
        assert_eq!(cold.app.settings.slots, [4, 1, 2, 7, 6, 5, 3]);
        assert_eq!(cold.app.settings.active, 1);
        assert!(!cold.app.settings.paste_guard);
        assert_eq!(std::fs::read(source).unwrap(), bytes);
    }

    /// Many people press Enter and change the window in the same moment.
    #[test]
    fn a_sent_quote_goes_out_although_the_person_leaves_at_once() {
        type Leave = fn(&mut Lab);
        let ways: [(&str, Leave, usize); 4] = [
            (
                "another window",
                |lab| {
                    lab.draw_input(RawInput {
                        events: vec![egui::Event::WindowFocused(false)],
                        ..Default::default()
                    });
                },
                1,
            ),
            ("another page", |lab| lab.app.go(Page::Settings), 1),
            ("another chat", |lab| lab.app.model.open(tg::PeerId(2)), 1),
            (
                "another account",
                |lab| lab.app.switch(&lab.ctx.clone(), 2),
                0,
            ),
        ];
        let dir = tempfile::tempdir().unwrap();
        for (number, (name, leave, left)) in ways.into_iter().enumerate() {
            let place = crate::lab_dir(&dir).unwrap().join(number.to_string());
            let mut lab = Lab::new(place, false);
            lab.app.settings.slots = vec![1, 2];
            lab.app.go(Page::Chats);
            let (model, peer, _) = crate::chats::text_selection::tests::staged_quote_model();
            lab.app.model = model;
            lab.app.model.request_send(peer);
            let command = lab.app.model.commands.pop().unwrap();
            let Command::SendQuote { ticket, .. } = &command else {
                panic!("typed quote expected")
            };
            leave(&mut lab);
            lab.app.sync_text_selection(&lab.ctx.clone());
            assert_eq!(ticket.strong_count(), left, "{name}");
        }
    }

    #[test]
    fn attempted_account_switch_revokes_quote_even_when_defer_refuses() {
        let dir = tempfile::tempdir().unwrap();
        for durable in [false, true] {
            let mut lab = Lab::new(
                crate::lab_dir(&dir)
                    .unwrap()
                    .join(if durable { "staged" } else { "waiting" }),
                false,
            );
            lab.app.startup.lab = false;
            lab.app.settings.slots = vec![1, 2];
            let (model, peer, target) = crate::chats::text_selection::tests::staged_quote_model();
            lab.app.model = model;
            lab.app.go(Page::Chats);
            lab.app.model.request_send(peer);
            let command = lab.app.model.commands.pop().unwrap();
            let (request, ticket) = match &command {
                Command::SendQuote {
                    request, ticket, ..
                } => (*request, ticket.clone()),
                _ => panic!("typed quote expected"),
            };
            if durable {
                lab.app.model.ingest(
                    lab.app.model.scope,
                    tg::Event::Pending {
                        request: Some(request),
                        peer,
                        random_id: 38,
                        text: "response".into(),
                        reply_to: Some(target),
                        options: tg::SendOptions::default(),
                    },
                );
                lab.app.save_error = true;
            }
            assert_eq!(ticket.strong_count(), 1);
            let scope = lab.app.model.scope;
            lab.app.switch(&lab.ctx, 2);
            assert_eq!(ticket.strong_count(), 0);
            assert_eq!(lab.app.model.scope, scope);
            assert!(lab.app.pending.is_none());
            if durable {
                assert!(lab.app.model.pending.iter().any(|p| p.id == 38));
                assert!(!lab.app.model.text_selection.has_pending(peer));
            } else {
                assert!(lab.app.model.text_selection.blocked(peer));
                assert!(
                    lab.app
                        .model
                        .notice
                        .as_deref()
                        .is_some_and(|s| s.contains("дождитесь подтверждения отправки"))
                );
            }
        }
    }

    #[test]
    fn slot_switch_lost_writer_recovers_and_protection_supersedes_pending_selection() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&dir).unwrap().join("writer");
        let mut lab = slot_lab(&root, true);
        lab.app.local.as_ref().unwrap().stop_at_next_barrier();
        lab.app.switch(&lab.ctx, 3);
        assert_eq!(lab.app.pending, Some(AfterSave::Switch(3)));
        wait_for_slot(&mut lab);
        assert!(lab.app.save_error && lab.app.shield.is_none());
        assert_eq!(saved_slot(&lab).active, 1);
        lab.app.retry_write(&lab.ctx);
        assert_eq!(lab.app.pending, Some(AfterSave::ConfirmProfile));
        wait_for_slot(&mut lab);
        assert!(!lab.app.save_error);
        lab.app.switch(&lab.ctx, 6);
        assert_eq!(lab.app.pending, Some(AfterSave::Switch(6)));
        lab.app.lock(&lab.ctx);
        assert_eq!(lab.app.protection, Some(AfterSave::Lock));
        wait_for_slot(&mut lab);
        assert_eq!(lab.app.page, Page::Unlock);
        assert!(lab.app.local.is_none());
        let mut lab = slot_lab(&root, false);
        assert_eq!(lab.app.settings.active, 1);
        assert!(lab.app.local.as_ref().unwrap().store.vacant(1).unwrap());

        lab.app.local.as_ref().unwrap().stop_at_next_barrier();
        lab.app.lock(&lab.ctx);
        wait_for_slot(&mut lab);
        assert_eq!(lab.app.shield, Some(AfterSave::Lock));
        lab.app.request_protection(&lab.ctx, AfterSave::Close);
        assert_eq!(lab.app.shield, Some(AfterSave::Close));
        assert!(!lab.app.joining);
        lab.app.retry_write(&lab.ctx);
        wait_for_slot(&mut lab);
        assert!(lab.app.joining && lab.app.shield.is_none());
        assert_eq!(saved_slot(&lab).active, 1);
        lab.app.local.take().unwrap().finish();
    }

    #[test]
    fn only_a_current_clean_save_allows_sending_the_promoted_draft() {
        let dir = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("paired"), false);
        let (local, settings) = Local::unlock(
            &lab.app.startup.root,
            Zeroizing::new("synthetic-local-pass".into()),
            true,
            Settings::default(),
            lab.ctx.clone(),
        )
        .unwrap();
        lab.app.local = Some(local);
        lab.app.settings = settings;
        let peer = tg::PeerId(1);
        let m = &mut lab.app.model;
        crate::model::fixture::load(m, 1, 2);
        m.offline_fixture = false;
        m.update_composer(&lab.ctx, peer, "Первая".into());
        m.request_send(peer);
        let Some(Command::Send {
            request,
            ref text,
            options,
            ..
        }) = m.commands.pop()
        else {
            panic!("expected the first submission")
        };
        m.update_composer(&lab.ctx, peer, "Вторая".into());
        assert_eq!(m.resume.view.second(peer), Some("Вторая"));
        assert!(lab.app.save());

        let m = &mut lab.app.model;
        m.ingest(
            m.scope,
            tg::Event::Pending {
                reply_to: None,
                peer,
                request: Some(request),
                text: text.clone(),
                options,
                random_id: 66,
            },
        );
        assert_eq!(m.composer(peer), "Вторая");
        assert!(m.draft_changed);
        let drain = |lab: &mut Lab| {
            let start = Instant::now();
            while lab.app.draft_writes != 0 {
                lab.app.poll(&lab.ctx);
                assert!(start.elapsed() < Duration::from_secs(15));
                thread::sleep(Duration::from_millis(5));
            }
        };
        drain(&mut lab);
        lab.app.model.request_send(peer);
        assert!(lab.app.model.commands.is_empty());
        // A concurrent preferences error requires a fresh confirmation.
        assert!(lab.app.save());
        lab.app.save_error = true;
        drain(&mut lab);
        assert!(lab.app.model.draft_changed);
        lab.app.model.request_send(peer);
        assert!(lab.app.model.commands.is_empty());
        lab.app.save_error = false;
        assert!(lab.app.save());
        drain(&mut lab);
        assert!(!lab.app.save_error);
        lab.app.model.request_send(peer);
        assert!(
            matches!(lab.app.model.commands.as_slice(), [Command::Send {text, ..}] if text == "Вторая")
        );
        lab.app.local.take().unwrap().finish();
    }

    #[test]
    fn lab_slots_keep_both_drafts_and_independent_cursors() {
        let dir = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("paired-slots"), false);
        let peer = tg::PeerId(1);
        let m = &mut lab.app.model;
        crate::model::fixture::load(m, 1, 2);
        m.drafts.insert(peer.0, "Первая".into());
        m.resume.view.set_cursor(peer, Some(4));
        m.resume.view.set_second(peer, "Вторая".into());
        m.resume.view.set_cursor(peer, Some(2));
        lab.app.lab_select(2);
        assert!(lab.app.model.composer(peer).is_empty());
        assert!(lab.app.model.resume.view.second(peer).is_none());
        lab.app.lab_select(1);
        let m = &mut lab.app.model;
        assert_eq!(m.composer(peer), "Вторая");
        assert_eq!(m.timelines[&peer].restore_cursor, Some(2));
        m.resume.view.drop_second(peer);
        assert_eq!(m.composer(peer), "Первая");
        assert_eq!(m.resume.view.cursor(peer), Some(4));
    }

    #[test]
    fn slot_switch_waits_for_storage_and_keeps_failed_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("lab"), false);
        let mut settings = Settings::default();
        settings.slots.push(2);
        let (local, settings) = Local::unlock(
            &lab.app.startup.root,
            Zeroizing::new("synthetic-local-pass".into()),
            true,
            settings,
            lab.ctx.clone(),
        )
        .unwrap();
        lab.app.local = Some(local);
        lab.app.settings = settings;
        lab.app.model.drafts_ready = true;
        lab.app.model.draft_changed = true;
        lab.app.model.drafts.insert(7, "synthetic".into());
        lab.app.defer(AfterSave::Switch(2));
        assert_eq!(lab.app.pending, Some(AfterSave::Switch(2)));
        assert_eq!(lab.app.settings.active, 1);
        lab.app.save_error = true;
        let start = Instant::now();
        while lab.app.pending.is_some() {
            lab.app.poll(&lab.ctx);
            assert!(start.elapsed() < Duration::from_secs(15));
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(lab.app.settings.active, 1);
        assert_eq!(lab.app.model.drafts[&7], "synthetic");
        lab.app.lock(&lab.ctx);
        assert_eq!(lab.app.shield, Some(AfterSave::Lock));
        let out = lab.draw(vec![]);
        assert!(
            out.shapes.iter().all(
                |s| !matches!(&s.shape, Shape::Text(t) if t.galley.text().contains("synthetic"))
            )
        );
        assert_eq!(lab.app.model.drafts[&7], "synthetic");
        lab.app.shield = None;
        lab.app.save_error = false;
        lab.app.defer(AfterSave::Switch(2));
        while lab.app.pending.is_some() || lab.app.job.is_some() || !lab.app.model.drafts_ready {
            lab.app.poll(&lab.ctx);
            assert!(start.elapsed() < Duration::from_secs(15));
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(lab.app.settings.active, 2);
        assert!(lab.app.model.drafts.is_empty());
        lab.app.read_error = true;
        lab.app.model.drafts_ready = false;
        lab.app.defer(AfterSave::Lock);
        assert_eq!(lab.app.pending, Some(AfterSave::Lock));
        while lab.app.pending.is_some() || lab.app.job.is_some() {
            lab.app.poll(&lab.ctx);
            assert!(start.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(lab.app.page, Page::Unlock);
        assert!(lab.app.local.is_none());
    }
    #[test]
    fn seven_slot_ui_preview_cancel_commit_restart_and_rollback() {
        const CASE: &str = "app::tests::seven_slot_ui_preview_cancel_commit_restart_and_rollback";
        const CHILD: &str = "OBLIQUE_TEST_WIZARD_STAGE";
        if let Ok(phase) = std::env::var(CHILD) {
            // The parent starts the same test executable with a fresh process
            // and the synthetic folder as its only working directory.
            let root = std::env::current_dir().unwrap();
            assert_eq!(root.file_name().unwrap(), "lab");
            assert!(root.join("synthetic/oblique-synthetic-v1.json").is_file());
            let mut lab = Lab::new(root, false);
            assert!(lab.app.client.is_none() && lab.app.local.is_none());
            match phase.as_str() {
                "committed" => {
                    lab.click("Открыть отчёт о переносе");
                    lab.click("Продолжить");
                    assert_eq!(lab.app.settings.slots, [1, 4, 2, 7, 6, 5, 3]);
                    assert_eq!(lab.app.settings.active, 7);
                    assert_eq!(lab.app.settings.wallpaper.style(), 3);
                    assert_eq!(lab.app.model.primary, Some(tg::PeerId(601)));
                    assert_eq!(lab.app.model.drafts[&601], "Synthetic draft 6");
                    assert!(lab.app.model.pending.is_empty());
                }
                "cancelled" | "undone" => {
                    assert!(lab.app.wizard.current.is_none());
                    assert_eq!(lab.app.settings.active, 1);
                    assert_eq!(lab.app.settings.slots, [1]);
                    assert!(lab.app.model.drafts.is_empty());
                    assert!(lab.app.model.primary.is_none());
                }
                _ => panic!("unknown synthetic checkpoint"),
            }
            assert!(lab.app.client.is_none() && lab.app.local.is_none());
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&tmp).unwrap().join("lab");
        let cold = |phase: &str| {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .current_dir(&root)
                .env(CHILD, phase)
                .args(["--exact", CASE, "--test-threads=1"])
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert!(result.status.success(), "cold phase {phase} failed");
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        };
        let mut lab = Lab::new(root.clone(), false);
        lab.click("Открыть мастер переноса");
        lab.click("Тестовый профиль • 7 аккаунтов");
        lab.click("Отменить");
        assert!(!root.join("import").exists());
        let source = root.join("synthetic/oblique-synthetic-v1.json");
        let original = std::fs::read(&source).unwrap();
        cold("cancelled");
        lab.click("Тестовый профиль • 7 аккаунтов");
        lab.click("Перенести настройки");
        let profile = lab.app.wizard.current.as_ref().unwrap();
        assert_eq!(profile.slots(), [0, 3, 1, 6, 5, 4, 2]);
        assert_eq!(profile.active(), Some(6));
        assert_eq!(lab.app.settings.active, 7);
        assert!(lab.app.client.is_none());
        drop(lab);
        cold("committed");
        assert_eq!(std::fs::read(&source).unwrap(), original);
        let mut lab = Lab::new(root.clone(), false);
        assert_eq!(lab.app.wizard.current.as_ref().unwrap().active(), Some(6));
        lab.click("Открыть отчёт о переносе");
        lab.click("Продолжить");
        assert_eq!(lab.app.settings.active, 7);
        assert_eq!(lab.app.model.drafts.get(&601).unwrap(), "Synthetic draft 6");
        assert_eq!(lab.app.model.primary, Some(tg::PeerId(601)));
        assert_eq!(lab.app.settings.slots, [1, 4, 2, 7, 6, 5, 3]);
        for slot in [1, 4, 2, 6, 5, 3, 7] {
            lab.app.go(Page::Accounts);
            lab.click(&format!("Аккаунт №{slot}"));
            let peer = tg::PeerId((slot - 1) * 100 + 1);
            assert_eq!(lab.app.model.primary, Some(peer));
            assert_eq!(
                lab.app.model.drafts[&peer.0],
                format!("Synthetic draft {}", slot - 1)
            );
            assert_eq!(lab.app.model.scope.account.0, slot as u64);
            assert!(lab.app.model.pending.is_empty() && lab.app.client.is_none());
            assert_eq!(lab.app.model.notice.is_some(), slot == 4);
            for _ in 0..3 {
                lab.draw(vec![]);
            }
            let t = &lab.app.model.timelines[&peer];
            assert_eq!(t.rows.len(), 100_000);
            assert_eq!(
                t.anchor.unwrap().0,
                tg::MessageId(((slot - 1) * 1000 + 10) as i32)
            );
        }
        lab.app.go(Page::Wizard);
        lab.click("Откатить перенос");
        lab.click("Подтвердить откат");
        assert!(lab.app.wizard.current.is_none());
        assert!(lab.app.client.is_none());
        assert!(
            oblique_migration::reopen(&root.join("import"))
                .unwrap()
                .is_none()
        );
        drop(lab);
        cold("undone");
        assert_eq!(std::fs::read(&source).unwrap(), original);
    }
    #[test]
    fn native_components_virtualize_a_large_timeline_and_preserve_split_drafts() {
        let tmp = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&tmp).unwrap().join("fixture"), true);
        let peer = tg::PeerId(1);
        lab.app.model.drafts.insert(1, "independent".into());
        lab.app.model.split_pick = true;
        lab.app.model.open(tg::PeerId(2));
        for mode in Mode::ALL {
            for dark in [true, false] {
                lab.app.settings.theme.mode = mode;
                lab.app.settings.theme.night = Some(dark);
                for size in [vec2(490., 700.), vec2(1280., 720.), vec2(1920., 1080.)] {
                    lab.viewport = size;
                    let out = lab.draw(vec![]);
                    assert!(out.shapes.len() < 2500, "unexpected work for visible rows");
                    assert!(out.shapes.iter().all(|s| s.clip_rect.is_finite()));
                    assert!(lab.app.client.is_none());
                }
            }
        }
        assert_eq!(lab.app.model.timelines[&peer].rows.len(), 100_000);
        assert_eq!(lab.app.model.drafts[&1], "independent");
        assert_eq!(lab.app.model.secondary, Some(tg::PeerId(2)));
    }
    #[test]
    fn shared_request_is_revoked_before_deferred_switch_or_hidden_submit() {
        let tmp = tempfile::tempdir().unwrap();
        let mut lab = Lab::new(crate::lab_dir(&tmp).unwrap().join("shared"), false);
        let peer = tg::PeerId(1);
        crate::model::fixture::load(&mut lab.app.model, 3, 5);
        lab.app.go(Page::Chats);
        lab.app.model.commands.clear();
        lab.app
            .model
            .shared_history_start(peer, tg::shared_history::Kind::Link);
        let command = lab.app.model.commands.pop().unwrap();
        let Command::SharedHistory { ref ticket, .. } = command else {
            panic!("expected shared page");
        };
        let ticket = ticket.clone();
        assert!(lab.app.model.shared_history_admits_command(&command));
        // Even a refused save must not retain an old account's panel consent.
        lab.app.save_error = true;
        lab.app.defer(AfterSave::Switch(2));
        assert_eq!(ticket.strong_count(), 0);
        assert!(lab.app.model.shared_history_display(peer).is_none());
        lab.app.submit(command);
        assert!(lab.app.model.shared_history_display(peer).is_none());

        lab.app.save_error = false;
        lab.app
            .model
            .shared_history_start(peer, tg::shared_history::Kind::Link);
        let command = lab.app.model.commands.pop().unwrap();
        let Command::SharedHistory { ref ticket, .. } = command else {
            panic!("expected shared page");
        };
        let ticket = ticket.clone();
        lab.app.settings.theme.streamer = 3u32.into();
        lab.app.submit(command);
        assert_eq!(ticket.strong_count(), 0);
        assert!(lab.app.model.shared_history_display(peer).is_none());
    }
}
