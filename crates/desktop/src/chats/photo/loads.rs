// SPDX-License-Identifier: GPL-3.0-or-later
//! The photographs on the screen in full: which are asked for, how they are
//! decoded, and how long they stay. Nothing of them is written to a disk.
use crate::model::held::{OFFLINE, Waits};
use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions, Vec2, vec2};
use image::{DynamicImage, ImageDecoder, Limits, codecs::jpeg::JpegDecoder};
use oblique_telegram::{
    LoadedPicture, MAX_PICTURE_SIDE, MessageId, PeerId, PhotoId, Picture, PictureFailure,
    PictureFile, WantedPicture,
};
use std::{
    collections::HashMap,
    io::Cursor,
    sync::{Arc, Weak, mpsc},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// A quick look while scrolling loads nothing.
const LOOK: Duration = Duration::from_millis(150);
/// How long a texture stays which is not drawn.
const KEEP: Duration = Duration::from_secs(30);
/// What the last frame has shown can still be on the screen. The timer draws a
/// visible window again within this time, and a hidden one not at all.
const LATE: Duration = Duration::from_secs(5);
/// A wait after which the picture says that it is being loaded.
const SLOW: Duration = Duration::from_secs(1);
const TEXTURES: usize = 24 * 1024 * 1024;
const FILES: usize = 8 * 1024 * 1024;
const LATER: &str = "Позже";
const LOADING: &str = "Загрузка…";
const STALE: &str = "Не обновлено";
const MISSING: &str = "Недоступно";
/// Then only a click tries again.
const RETRIES: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];
/// Nobody can click on the small photograph of a person, so it goes on.
const RARELY: Duration = Duration::from_secs(900);

/// A message can show the photograph of a person as well, in another shape.
type Key = (PhotoId, bool);

fn key(picture: &Picture) -> Key {
    (picture.id(), picture.is_face())
}

#[derive(Default)]
pub(crate) struct Loads {
    /// Only after a click. The small photographs of people come anyway.
    pub by_hand: bool,
    /// Why nothing is asked for the next row which is drawn.
    pub(crate) waits: Option<Waits>,
    frame: u64,
    /// Pictures drawn in this frame.
    places: usize,
    now: Option<Instant>,
    photos: HashMap<Key, Photo>,
    /// Not shown by a chat in this frame. Another one can show them.
    hidden: Vec<Key>,
    /// There is no memory for all photographs on the screen.
    crowded: bool,
    decoding: Option<Decoding>,
    /// The large view shows it, and nobody knows yet what its chat allows. Its
    /// texture stays as it is.
    pub(crate) frozen: Option<PhotoId>,
    #[cfg(test)]
    pub ahead: Duration,
    /// A clock which only `ahead` moves.
    #[cfg(test)]
    still: Option<Instant>,
}

struct Decoding {
    photo: Key,
    file: PictureFile,
    pixels: (u32, u32),
    image: mpsc::Receiver<Option<ColorImage>>,
}

struct Photo {
    /// Dead when no message shows it any more.
    picture: Weak<Picture>,
    peer: PeerId,
    message: MessageId,
    /// On the screen, in pixels.
    pixels: (u32, u32),
    /// The best one for these pixels. None if there is none to load.
    file: Option<PictureFile>,
    frame: u64,
    place: usize,
    since: Instant,
    drawn: Instant,
    bytes: Option<(PictureFile, Arc<Zeroizing<Vec<u8>>>)>,
    texture: Option<(PictureFile, TextureHandle)>,
    /// The pixels for which the texture has been made. A file can be smaller.
    fits: (u32, u32),
    /// `WantedPicture::answers`.
    answers: u32,
    /// With the number of failures before it.
    failed: Option<(PictureFile, PictureFailure, usize, Instant)>,
    /// The file has come and is no picture.
    unreadable: Option<PictureFile>,
    /// Somebody has clicked for it.
    asked: bool,
    /// The messages whose spoiler has been opened.
    open: Vec<(PeerId, MessageId)>,
    /// A row of this frame shows it without a spoiler.
    plain: bool,
}

/// What a click on a photograph does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::chats) enum Action {
    Open,
    Load,
    Again,
}

/// What stands over the preview.
#[derive(Clone, Copy, Default)]
pub(in crate::chats) struct State {
    pub action: Option<Action>,
    pub word: Option<&'static str>,
    pub hint: Option<&'static str>,
}

/// The worker has said when it can be asked again, for whatever file.
fn waits(failure: PictureFailure) -> bool {
    matches!(
        failure,
        PictureFailure::Wait(_) | PictureFailure::Elsewhere(_)
    )
}

fn sooner(next: &mut Option<Duration>, rest: Duration) {
    *next = Some(next.map_or(rest, |next| next.min(rest)));
}

impl Photo {
    fn alive(&self) -> bool {
        self.picture.strong_count() > 0
    }

    fn file_bytes(&self) -> usize {
        self.bytes.as_ref().map_or(0, |(_, bytes)| bytes.len())
    }

    fn texture_bytes(&self) -> usize {
        self.texture.as_ref().map_or(0, |(_, texture)| {
            let [w, h] = texture.resolution();
            w * h * 4
        })
    }

    /// Whether the texture is as good as the picture can become.
    fn sharp(&self) -> bool {
        let (Some(file), Some((of, _))) = (self.file, &self.texture) else {
            return false;
        };
        let (fits, pixels) = (self.fits, self.pixels);
        of.width >= file.width && fits.0 * 5 >= pixels.0 * 4 && fits.1 * 5 >= pixels.1 * 4
    }

    /// Made for the large view, or for a much wider chat. The threshold keeps
    /// a window which changes its size from decoding all the time.
    fn oversized(&self) -> bool {
        let area = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
        self.texture.is_some() && area(self.fits) > 2 * area(self.pixels)
    }

    /// Of the file which is needed now. When a large one does not come, a
    /// small one still can. A wait is for all files.
    fn failure(&self) -> Option<(PictureFailure, usize, Instant)> {
        let (file, failure, tries, at) = self.failed?;
        (self.file == Some(file) || waits(failure)).then_some((failure, tries, at))
    }

    fn unreadable(&self) -> bool {
        self.unreadable.is_some() && self.unreadable == self.file
    }

    fn has_bytes(&self) -> bool {
        let known = |file: PictureFile| {
            let known = self.bytes.as_ref().map(|(of, _)| of.width);
            known.is_some_and(|width| width >= file.width)
        };
        self.file.is_some_and(known)
    }

    /// None if it is not tried by itself any more.
    fn retry(&self) -> Option<Instant> {
        match self.failure()? {
            (PictureFailure::Later, tries, at) => {
                let face = self.file.is_some_and(|file| file.is_face());
                let pause = RETRIES.get(tries).copied();
                at.checked_add(pause.or(face.then_some(RARELY))?)
            }
            (PictureFailure::Wait(rest) | PictureFailure::Elsewhere(rest), _, at) => {
                at.checked_add(Duration::from_secs(u64::from(rest.max(1))))
            }
            _ => None,
        }
    }

    /// `clicked` if somebody has opened the spoiler of this row.
    fn state(
        &self,
        (covered, clicked): (bool, bool),
        by_hand: bool,
        waits: Option<Waits>,
        crowded: bool,
        now: Instant,
    ) -> State {
        let of = |action, word, hint| State {
            action: Some(action),
            word: Some(word),
            hint: Some(hint),
        };
        // Without the pointer nobody reads a hint, and a click needs an answer.
        let only = |hint| State {
            word: (self.asked || clicked).then_some(MISSING),
            hint: Some(hint),
            ..Default::default()
        };
        if covered {
            return of(Action::Open, "Спойлер", "Нажмите, чтобы показать.");
        }
        // A larger file for a larger place comes silently.
        if self.texture.is_some() {
            return State::default();
        }
        if self.has_bytes() {
            return if crowded {
                only("Виден только предпросмотр: на экране слишком много фотографий сразу.")
            } else {
                State::default()
            };
        }
        if self.unreadable() {
            return only("Виден только предпросмотр: Oblique не смог прочитать эту фотографию.");
        }
        if self.file.is_none() {
            return only("Виден только предпросмотр: фотография слишком большая.");
        }
        match self.failure() {
            // Then nothing comes by itself, also not after a wait.
            None | Some((PictureFailure::Wait(_) | PictureFailure::Elsewhere(_), ..))
                if by_hand && !self.asked =>
            {
                of(
                    Action::Load,
                    "Загрузить",
                    "Нажмите, чтобы загрузить фотографию.",
                )
            }
            Some((PictureFailure::Elsewhere(_), ..)) => only(
                "Виден только предпросмотр. Эта фотография хранится в другом центре данных \
                 Telegram, и сейчас оттуда ничего не приходит. Oblique попробует ещё раз сам.",
            ),
            Some((PictureFailure::Gone, ..)) => {
                only("Виден только предпросмотр: Telegram не отдал эту фотографию.")
            }
            Some((PictureFailure::Wait(_), ..)) => State {
                word: Some(LATER),
                hint: Some("Telegram просит подождать. Потом фотография загрузится сама."),
                ..Default::default()
            },
            Some((PictureFailure::Later, ..)) => of(
                Action::Again,
                "Повторить",
                "Не удалось загрузить фотографию. Нажмите, чтобы повторить.",
            ),
            None if now.saturating_duration_since(self.since) < SLOW => State::default(),
            None => {
                let (word, hint) = match waits {
                    None => (LOADING, None),
                    Some(Waits::Connection) => {
                        let hint = "Фотография загрузится, когда вернётся соединение.";
                        (OFFLINE, Some(hint))
                    }
                    Some(_) => {
                        let hint = "Фотография загрузится, когда обновится её сообщение.";
                        (STALE, Some(hint))
                    }
                };
                State {
                    word: Some(word),
                    hint,
                    ..Default::default()
                }
            }
        }
    }

    /// Why the large view is not sharp yet, in the words of `state`. There is
    /// nothing to click for: what can come comes by itself.
    fn lack(&self, frozen: bool, waits: Option<Waits>, now: Instant) -> Option<&'static str> {
        if self.sharp() || self.has_bytes() && !frozen {
            return None;
        }
        let failure = self.failure().map(|(failure, ..)| failure);
        let ended = failure.is_some_and(|failure| match failure {
            PictureFailure::Wait(_) => false,
            // It is tried again, but perhaps only after a long time.
            PictureFailure::Elsewhere(_) => true,
            _ => self.retry().is_none(),
        });
        if ended || self.unreadable() || self.file.is_none() {
            return Some(MISSING);
        }
        if now.saturating_duration_since(self.since) < SLOW {
            return None;
        }
        Some(match (waits, failure) {
            (Some(Waits::Connection), _) => OFFLINE,
            (Some(_), _) => STALE,
            (None, Some(PictureFailure::Wait(_))) => LATER,
            (None, _) => LOADING,
        })
    }
}

impl Loads {
    fn clock(&self) -> Instant {
        #[cfg(test)]
        return self.still.unwrap_or_else(Instant::now) + self.ahead;
        #[cfg(not(test))]
        Instant::now()
    }

    #[cfg(all(test, feature = "lab"))]
    pub fn drawn(&self) -> usize {
        self.photos.len()
    }

    /// How many answers have come.
    #[cfg(all(test, feature = "lab"))]
    pub fn answered(&self) -> u32 {
        self.photos.values().map(|photo| photo.answers).sum()
    }

    /// Once before anything is drawn.
    pub fn begin(&mut self, ctx: &Context) {
        self.frame += 1;
        self.places = 0;
        self.tidy(ctx, false);
    }

    /// Give back what is no longer looked at. In an `unseen` window no later
    /// look comes.
    pub fn tidy(&mut self, ctx: &Context, unseen: bool) {
        let now = self.clock();
        self.now = Some(now);
        self.decoded(ctx);
        let (mut next, frame) = (None, self.frame);
        self.photos.retain(|_, photo| {
            let latest = photo.frame + 1 >= frame;
            let idle = now.saturating_duration_since(photo.drawn);
            let mut rest = KEEP.saturating_sub(idle);
            if rest.is_zero() && latest {
                rest = (KEEP + LATE).saturating_sub(idle);
            }
            if rest.is_zero() {
                photo.texture = None;
            } else if photo.texture.is_some() {
                sooner(&mut next, rest);
            }
            // A new page can bring the same photograph in another row. Only
            // after the next look it is clear that its message has gone.
            let told = photo.failed.is_some() || photo.unreadable.is_some();
            let clicked = photo.asked || !photo.open.is_empty();
            let kept = told || photo.bytes.is_some() || clicked;
            (photo.alive() || latest && !unseen) && (kept || !rest.is_zero())
        });
        if let Some(rest) = next {
            ctx.request_repaint_after(rest);
        }
        let mut files = self.photos.values().map(Photo::file_bytes).sum::<usize>();
        while files > FILES
            && let Some(old) = self.oldest(|p| p.bytes.is_some())
        {
            files -= old.file_bytes();
            old.bytes = None;
        }
        let mut textures = self
            .photos
            .values()
            .map(Photo::texture_bytes)
            .sum::<usize>();
        while textures > TEXTURES
            && let Some(old) = self.oldest(|p| p.texture.is_some() && p.frame + 1 < frame)
        {
            textures -= old.texture_bytes();
            old.texture = None;
        }
    }

    fn oldest(&mut self, fits: impl Fn(&Photo) -> bool) -> Option<&mut Photo> {
        let photos = self.photos.values_mut().filter(|p| fits(p));
        photos.min_by_key(|p| p.drawn)
    }

    /// A row with this picture is drawn. Returns the picture itself, if it has
    /// been loaded and may be seen.
    pub(in crate::chats) fn draw(
        &mut self,
        ctx: &Context,
        (peer, message): (PeerId, MessageId),
        picture: &Arc<Picture>,
        area: Vec2,
    ) -> (Option<&TextureHandle>, State) {
        let now = self.now.unwrap_or_else(|| self.clock());
        let pixels = pixels(picture, area * ctx.pixels_per_point());
        let place = self.places;
        self.places += 1;
        let (frame, by_hand, waits) = (self.frame, self.by_hand, self.waits);
        let crowded = self.crowded;
        let photo = self.photos.entry(key(picture)).or_insert_with(|| Photo {
            picture: Arc::downgrade(picture),
            peer,
            message,
            pixels,
            file: picture.file(pixels),
            frame,
            place,
            since: now,
            drawn: now,
            bytes: None,
            texture: None,
            fits: (0, 0),
            answers: 0,
            failed: None,
            unreadable: None,
            asked: false,
            open: Vec::new(),
            plain: false,
        });
        if photo.frame + 1 < frame {
            photo.since = now;
        }
        // The same photograph can stand in two rows. The larger one counts.
        if photo.frame != frame || photo.pixels.0 < pixels.0 {
            (photo.peer, photo.message, photo.pixels) = (peer, message, pixels);
            photo.picture = Arc::downgrade(picture);
            photo.file = picture.file(pixels);
            photo.place = place;
        }
        // Each message has its own spoiler, here and in every other chat.
        let open = photo.open.contains(&(peer, message));
        let covered = picture.spoiler && !open;
        photo.plain = !covered || photo.plain && photo.frame == frame;
        (photo.frame, photo.drawn) = (frame, now);
        let state = photo.state((covered, open), by_hand, waits, crowded, now);
        let texture = photo.texture.as_ref().filter(|_| !covered);
        (texture.map(|(_, texture)| texture), state)
    }

    pub(in crate::chats) fn click(
        &mut self,
        photo: PhotoId,
        row: (PeerId, MessageId),
        action: Action,
    ) {
        let Some(photo) = self.photos.get_mut(&(photo, false)) else {
            return;
        };
        match action {
            Action::Open => photo.open.push(row),
            Action::Load | Action::Again => {
                (photo.asked, photo.failed) = (true, None);
            }
        }
        // The click is the look, however short the row has been there.
        photo.since = photo.since.checked_sub(LOOK).unwrap_or(photo.since);
    }

    /// A click which opens the large view is one for its file as well, also
    /// without automatic loading and after a failure.
    pub(crate) fn click_large(&mut self, photo: PhotoId, row: (PeerId, MessageId)) {
        self.click(photo, row, Action::Load);
    }

    /// The row of the large view, which stands alone on the screen. `area` is
    /// the size of its photograph there. With a word if the texture is not good
    /// enough for that and a better file is not here, or may not be used yet.
    pub(crate) fn enlarge(
        &mut self,
        ctx: &Context,
        row: (PeerId, MessageId),
        picture: &Arc<Picture>,
        area: Vec2,
    ) -> Option<(&TextureHandle, Option<&'static str>)> {
        let id = key(picture);
        let file = self.photos.get(&id).and_then(|photo| photo.file);
        self.draw(ctx, row, picture, area).0?;
        let now = self.now.unwrap_or_else(|| self.clock());
        let photo = self.photos.get_mut(&id)?;
        if photo.file != file {
            // The person waits for this one only from now on.
            photo.since = photo.since.max(now.checked_sub(LOOK).unwrap_or(now));
        }
        let frozen = self.frozen == Some(picture.id());
        let word = photo.lack(frozen, self.waits, now);
        photo.texture.as_ref().map(|(_, texture)| (texture, word))
    }

    /// The worker has named this picture again, for example in an edited
    /// message. If the old row alone has shown it, everything which has been
    /// loaded goes over to the new one. `picture` can still be thrown away.
    pub fn named(&mut self, picture: &Arc<Picture>) {
        if let Some(photo) = self.photos.get_mut(&key(picture))
            && !photo.alive()
        {
            photo.picture = Arc::downgrade(picture);
            // The person can be asked for by now.
            if picture.is_face() {
                photo.failed = photo
                    .failed
                    .filter(|(_, why, ..)| *why != PictureFailure::Gone);
            }
        }
    }

    /// The account has a new connection, perhaps on another way. The worker has
    /// forgotten which data centres were silent, and says so at once if one is
    /// still to be left alone. A wait which Telegram demands goes on.
    pub(crate) fn connected(&mut self) {
        for photo in self.photos.values_mut() {
            let elsewhere = |why| matches!(why, PictureFailure::Elsewhere(_));
            photo.failed = photo.failed.filter(|(_, why, ..)| !elsewhere(*why));
        }
    }

    /// Hidden by the streamer mode. Not even a texture stays, unless another
    /// chat shows it.
    pub(in crate::chats) fn hide(&mut self, picture: &Picture) {
        self.hidden.push(key(picture));
    }

    /// After the chats have been drawn: what the worker shall load now.
    pub fn wanted(&mut self, ctx: &Context) -> Vec<WantedPicture> {
        self.photos.retain(|_, photo| photo.alive());
        for id in std::mem::take(&mut self.hidden) {
            if self.photos.get(&id).is_some_and(|p| p.frame != self.frame) {
                self.photos.remove(&id);
            }
        }
        self.decode_next(ctx);
        let now = self.now.unwrap_or_else(|| self.clock());
        let mut soon = None;
        let mut list = Vec::new();
        for ((_, face), photo) in &self.photos {
            if photo.frame != self.frame
                || photo.sharp()
                || photo.has_bytes()
                || !photo.plain
                || photo.unreadable()
                || self.by_hand && !photo.asked && !face
            {
                continue;
            }
            let (Some(file), Some(picture)) = (photo.file, photo.picture.upgrade()) else {
                continue;
            };
            let looked = photo.since + LOOK;
            let due = match photo.failure() {
                Some(_) => match photo.retry() {
                    Some(at) => at.max(looked),
                    None => continue,
                },
                None => looked,
            };
            let rest = due.saturating_duration_since(now);
            // The word over the preview changes by itself as well.
            let word = (photo.since + SLOW).saturating_duration_since(now);
            for rest in [rest, word].into_iter().filter(|rest| !rest.is_zero()) {
                sooner(&mut soon, rest);
            }
            if rest.is_zero() {
                let want = WantedPicture {
                    peer: photo.peer,
                    message: photo.message,
                    picture,
                    file,
                    answers: photo.answers,
                };
                list.push(((*face, photo.place), want));
            }
        }
        if let Some(rest) = soon {
            ctx.request_repaint_after(rest);
        }
        // The newest message is the lowest one, and it goes first. The lists
        // with people are read from the top, and after the messages.
        list.sort_by_key(|((face, place), _)| match face {
            true => (1, *place),
            false => (0, usize::MAX - place),
        });
        list.into_iter().map(|(_, want)| want).collect()
    }

    /// The worker has done with one of them.
    pub fn told(
        &mut self,
        id: PhotoId,
        file: PictureFile,
        result: Result<LoadedPicture, PictureFailure>,
    ) {
        let now = self.clock();
        let Some(photo) = self
            .photos
            .get_mut(&(id, file.is_face()))
            .filter(|p| p.alive())
        else {
            return;
        };
        photo.answers = photo.answers.wrapping_add(1);
        match result {
            Ok(loaded) => {
                photo.failed = None;
                photo.bytes = Some((file, Arc::new(loaded.take())));
            }
            Err(failure) => {
                // A wait is no failure of this picture.
                let tries = match photo.failed.filter(|(of, ..)| *of == file) {
                    Some((_, last, tries, _)) if waits(last) => tries,
                    Some((_, _, tries, _)) => tries + 1,
                    None => 0,
                };
                photo.failed = Some((file, failure, tries, now));
            }
        }
    }

    /// One at a time and beside the window. Decoding needs up to 10 MiB for a
    /// moment.
    fn decode_next(&mut self, ctx: &Context) {
        if self.decoding.is_some() {
            return;
        }
        // If all pictures on the screen are too many, the upper ones stay
        // blurred. The large view is drawn last, so it goes first.
        let frame = self.frame;
        let need = |p: &Photo| {
            let (mut w, mut h) = p.pixels;
            if let Some((file, _)) = &p.bytes {
                // It can have fewer points than its place.
                (w, h) = (w.min(file.width.into()), h.min(file.height.into()));
            }
            (w as usize * h as usize * 4).saturating_sub(p.texture_bytes())
        };
        let (mut shown, mut ready) = (0, Vec::new());
        for (id, photo) in self.photos.iter().filter(|(_, p)| p.frame == frame) {
            shown += photo.texture_bytes();
            let wrong = !photo.sharp() || photo.oversized();
            if wrong && photo.plain && !self.is_frozen(id) && photo.has_bytes() {
                ready.push(photo);
            }
        }
        // One without room must not hold up the smaller ones.
        let waiting = ready.len();
        ready.retain(|p| need(p) == 0 || shown + need(p) <= TEXTURES);
        self.crowded = ready.len() < waiting;
        let next = ready.into_iter().max_by_key(|p| p.place);
        let Some((id, need)) = next.and_then(|p| Some((key(&*p.picture.upgrade()?), need(p))))
        else {
            return;
        };
        let mut used = self
            .photos
            .values()
            .map(Photo::texture_bytes)
            .sum::<usize>();
        while need > 0
            && used + need > TEXTURES
            && let Some(old) = self.oldest(|p| p.texture.is_some() && p.frame != frame)
        {
            used -= old.texture_bytes();
            old.texture = None;
        }
        let Some(photo) = self.photos.get(&id) else {
            return;
        };
        let Some((file, bytes)) = photo.bytes.clone() else {
            return;
        };
        let (pixels, ctx) = (photo.pixels, ctx.clone());
        let (tx, image) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new().name("oblique-photo".into());
        let thread = thread.spawn(move || {
            // A panic closes the channel, and the window must see that as well.
            struct Wake(Context);
            impl Drop for Wake {
                fn drop(&mut self) {
                    self.0.request_repaint();
                }
            }
            let _wake = Wake(ctx);
            let _ = tx.send(decode(&bytes, pixels));
        });
        if thread.is_ok() {
            self.decoding = Some(Decoding {
                photo: id,
                file,
                pixels,
                image,
            });
        }
    }

    fn is_frozen(&self, (id, face): &Key) -> bool {
        self.frozen == Some(*id) && !face
    }

    fn decoded(&mut self, ctx: &Context) {
        if let Some(late) = &self.decoding
            && self.is_frozen(&late.photo)
        {
            // Begun before. It is made anew from the same file.
            self.decoding = None;
        }
        let Some(Decoding {
            photo,
            file,
            pixels,
            image,
        }) = &self.decoding
        else {
            return;
        };
        let image = match image.try_recv() {
            Ok(image) => image,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        let (id, file, pixels) = (*photo, *file, *pixels);
        self.decoding = None;
        let Some(photo) = self.photos.get_mut(&id).filter(|p| p.alive()) else {
            return;
        };
        match image {
            Some(image) => {
                let texture = ctx.load_texture("photo", image, TextureOptions::LINEAR);
                (photo.texture, photo.fits) = (Some((file, texture)), pixels);
            }
            None => (photo.bytes, photo.unreadable) = (None, Some(file)),
        }
    }
}

/// The pixels which the whole photograph needs to fill `area`.
fn pixels(picture: &Picture, area: Vec2) -> (u32, u32) {
    let (w, h) = picture.size();
    let whole = vec2(w.into(), h.into());
    let scale = (area.x / whole.x).max(area.y / whole.y).min(1.);
    let pixels = (whole * scale).ceil();
    (pixels.x as u32, pixels.y as u32)
}

/// Never larger than `pixels`, so that a texture holds nothing invisible.
fn decode(bytes: &[u8], pixels: (u32, u32)) -> Option<ColorImage> {
    let mut decoder = JpegDecoder::new(Cursor::new(bytes)).ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_PICTURE_SIDE.into());
    limits.max_image_height = Some(MAX_PICTURE_SIDE.into());
    limits.max_alloc = Some(16 * 1024 * 1024);
    decoder.set_limits(limits).ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?.into_rgb8();
    let (w, h) = image.dimensions();
    let scale = (f64::from(pixels.0) / f64::from(w)).max(f64::from(pixels.1) / f64::from(h));
    if scale < 0.95 {
        let side = |n: u32| ((f64::from(n) * scale).ceil() as u32).max(1);
        image = image::imageops::thumbnail(&image, side(w), side(h));
    }
    let size = [image.width() as usize, image.height() as usize];
    Some(ColorImage::from_rgb(size, &image))
}

#[cfg(all(test, feature = "lab"))]
mod tests;
