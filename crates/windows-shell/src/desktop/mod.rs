// SPDX-License-Identifier: GPL-3.0-or-later
//! Notifications, the tray icon and the number on the taskbar button.
//!
//! One thread of our own has a hidden window for them. The menu of the tray
//! icon blocks its thread while it is open, so that must not be the thread
//! which draws. Orders and events pass through channels.
mod markup;
mod order;
mod picture;
mod toasts;

pub use markup::Toast;
pub use picture::Picture;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::UI::Shell::{
    ITaskbarList3, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFY_ICON_MESSAGE, NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW, Shell_NotifyIconW, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging as wm;
use windows::core::{HSTRING, PCWSTR, w};

pub(crate) const CLASS: PCWSTR = w!("ObliqueDesktop");
/// Sent by a second start. The answer 1 promises to show the window.
pub(crate) const COME: u32 = wm::WM_APP + 1;
/// Something waits in the channel or in `NOTES`.
const WORK: u32 = wm::WM_APP + 2;
const TRAY: u32 = wm::WM_APP + 3;
/// A click or Enter on the icon, `NIN_SELECT` and `NIN_KEYSELECT`.
const SELECT: u32 = wm::WM_USER;
const KEY_SELECT: u32 = wm::WM_USER + 1;
const ICON: u32 = 1;
/// The button may not be back yet when the window has just been shown again.
const AGAIN: (usize, u32) = (1, 1000);
/// At sign-in the program can start before the taskbar.
const TASKBAR: (usize, u32) = (2, 5000);

/// One line of the menu. An empty text is a separator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Not zero.
    pub id: u16,
    pub text: String,
    pub checked: bool,
}

/// How the icon and the taskbar button look now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub tip: String,
    pub menu: Vec<Item>,
    pub unread: u32,
    /// Everything unread is in muted chats.
    pub muted: bool,
    /// The account is not connected.
    pub cut: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The program was started again.
    Come,
    /// Another program asks this one to end. The close button of the real
    /// window cannot tell that apart from a person.
    Close,
    /// The icon was pressed. `front` tells whether the window with the taskbar
    /// button was in front of all others then.
    Icon {
        front: bool,
    },
    Item(u16),
    /// A notification was pressed: its key and its turn.
    Pressed(u64, u64),
    /// Or thrown away.
    Dismissed(u64, u64),
    /// Windows itself was locked or unlocked, for example with Win+L.
    Locked(bool),
}

/// Whether Windows shows the notifications of this program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Toasts {
    Ready,
    /// Switched off in the settings of Windows.
    Off,
    /// Windows does not know the program, although it has registered itself.
    /// A shortcut in the menu may help then.
    Unknown,
}

enum Order {
    Show(Toast),
    Remove(u64),
    Clear,
    Look(Look),
    Balloon { title: String, text: String },
    End,
}

#[derive(Default)]
struct Status {
    tray: AtomicBool,
    toasts: AtomicU8,
    /// The program is about to end.
    ending: AtomicBool,
}

/// Events for the interface, with what wakes it up.
#[derive(Clone)]
struct Outbox {
    events: mpsc::Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Outbox {
    fn send(&self, event: Event) {
        if self.events.send(event).is_ok() {
            (self.wake)();
        }
    }
}

/// Dropping it removes the icon and every notification.
pub struct Desktop {
    /// The hidden window. A number, because a handle belongs to its thread.
    window: isize,
    orders: mpsc::Sender<Order>,
    events: mpsc::Receiver<Event>,
    status: Arc<Status>,
    /// Closed when the thread has ended.
    ended: mpsc::Receiver<()>,
}

impl Desktop {
    /// `name` tells the copies of the program apart, `main` is the window with
    /// the taskbar button. `wake` is called from any thread.
    pub fn start(
        name: &str,
        main: Option<isize>,
        icon: Picture,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let (orders, incoming) = mpsc::channel();
        let (outgoing, events) = mpsc::channel();
        let (ready, started) = mpsc::channel();
        let (end, ended) = mpsc::channel::<()>();
        let status = Arc::new(Status::default());
        let outbox = Outbox {
            events: outgoing,
            wake: Arc::new(wake),
        };
        let (name, shared) = (name.to_owned(), status.clone());
        std::thread::Builder::new()
            .name("desktop".into())
            .spawn(move || {
                let _end = end;
                run(&name, main, icon, &incoming, outbox, shared, &ready);
            })?;
        let window = started
            .recv()
            .map_err(|_| std::io::Error::other("no window"))??;
        Ok(Self {
            window,
            orders,
            events,
            status,
            ended,
        })
    }

    fn order(&self, order: Order) {
        if self.orders.send(order).is_ok() {
            post(HWND(self.window as _), WORK);
        }
    }

    /// The icon is there, so a hidden window can be brought back.
    pub fn tray(&self) -> bool {
        let alive = self.ended.try_recv() == Err(mpsc::TryRecvError::Empty);
        alive && self.status.tray.load(Ordering::Relaxed)
    }

    pub fn toasts(&self) -> Toasts {
        match self.status.toasts.load(Ordering::Relaxed) {
            0 => Toasts::Ready,
            1 => Toasts::Off,
            _ => Toasts::Unknown,
        }
    }

    pub fn show(&self, toast: Toast) {
        self.order(Order::Show(toast));
    }

    pub fn remove(&self, key: u64) {
        self.order(Order::Remove(key));
    }

    pub fn clear(&self) {
        self.order(Order::Clear);
    }

    pub fn look(&self, look: Look) {
        self.order(Order::Look(look));
    }

    /// A short word at the icon itself.
    pub fn balloon(&self, title: &str, text: &str) {
        self.order(Order::Balloon {
            title: title.into(),
            text: text.into(),
        });
    }

    /// While the program ends, a second start is not sent away with the promise
    /// of a window. It waits and becomes the first.
    pub fn ending(&self, on: bool) {
        self.status.ending.store(on, Ordering::Relaxed);
    }

    pub fn events(&self) -> impl Iterator<Item = Event> + '_ {
        self.events.try_iter()
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // An open menu would hold the thread up.
        post(HWND(self.window as _), wm::WM_CANCELMODE);
        self.order(Order::End);
        // Do not let a hanging shell keep the program from closing.
        let _ = self.ended.recv_timeout(Duration::from_secs(3));
    }
}

enum Note {
    Come,
    Close,
    Icon,
    Menu,
    Taskbar,
    Timer(usize),
    Locked(bool),
}

thread_local! {
    // Windows calls `procedure` in the middle of other calls, an open menu
    // among them. It only leaves a note, and the loop does the work.
    static NOTES: RefCell<VecDeque<Note>> = const { RefCell::new(VecDeque::new()) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    /// For its answer to a second start, which cannot wait for the loop.
    static STATUS: RefCell<Arc<Status>> = RefCell::default();
}

fn post(window: HWND, message: u32) {
    // SAFETY: takes no pointers. A window which is gone is an error, not a
    // fault, and the message has no meaning for the windows of others.
    let _ = unsafe { wm::PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)) };
}

fn note(window: HWND, note: Note) {
    NOTES.with_borrow_mut(|notes| notes.push_back(note));
    // A message that was sent, not posted, does not end the wait of the loop.
    post(window, WORK);
}

/// # Safety
///
/// Only Windows calls this, with the messages of the window of `run`.
unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        COME => {
            if STATUS.with_borrow(|status| status.ending.load(Ordering::Relaxed)) {
                return LRESULT(0);
            }
            note(window, Note::Come);
            return LRESULT(1);
        }
        // Version 4 of the icon puts the event into the low half.
        TRAY => match lparam.0 as u32 & 0xffff {
            SELECT | KEY_SELECT => note(window, Note::Icon),
            wm::WM_CONTEXTMENU => note(window, Note::Menu),
            _ => (),
        },
        WORK => (),
        wm::WM_CLOSE => note(window, Note::Close),
        wm::WM_TIMER => note(window, Note::Timer(wparam.0)),
        wm::WM_WTSSESSION_CHANGE => match wparam.0 as u32 {
            wm::WTS_SESSION_LOCK => note(window, Note::Locked(true)),
            wm::WTS_SESSION_UNLOCK => note(window, Note::Locked(false)),
            _ => (),
        },
        _ if message != 0 && message == TASKBAR_CREATED.get() => note(window, Note::Taskbar),
        // SAFETY: the unchanged arguments of this very call.
        _ => return unsafe { wm::DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

/// COM for this thread. Dropped after everything which uses it.
struct Com(bool);

impl Com {
    fn enter() -> Self {
        // SAFETY: the first use of COM on this new thread, without a pointer.
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful call on the same thread. The
            // objects of this thread have been dropped before.
            unsafe { CoUninitialize() };
        }
    }
}

struct Window(HWND);

impl Window {
    /// An ordinary window, because message-only windows do not hear that the
    /// taskbar has been created. It is never shown.
    fn create(name: &str) -> windows::core::Result<Self> {
        // SAFETY: no name asks for the program itself, which stays loaded.
        let program = unsafe { GetModuleHandleW(None) }?.into();
        let class = wm::WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: program,
            lpszClassName: CLASS,
            ..Default::default()
        };
        // SAFETY: the strings live through the calls, and Windows copies them.
        // `procedure` has the required signature and lives as long as the
        // process. A second registration of the class fails and changes nothing.
        let window = unsafe {
            TASKBAR_CREATED.set(wm::RegisterWindowMessageW(w!("TaskbarCreated")));
            wm::RegisterClassW(&class);
            wm::CreateWindowExW(
                wm::WS_EX_TOOLWINDOW,
                CLASS,
                &HSTRING::from(name),
                wm::WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(program),
                None,
            )
            .map(Self)
        }?;
        // SAFETY: our window. It only gets one more message from now on. If
        // Windows refuses, its lock screen stays unknown.
        let _ = unsafe { WTSRegisterSessionNotification(window.0, NOTIFY_FOR_THIS_SESSION) };
        Ok(window)
    }

    fn timer(&self, (id, wait): (usize, u32)) {
        // SAFETY: our window, and no callback. The same number starts anew.
        unsafe { wm::SetTimer(Some(self.0), id, wait, None) };
    }

    fn stop(&self, id: usize) {
        // SAFETY: takes no pointers. A timer which has not been set is an error.
        let _ = unsafe { wm::KillTimer(Some(self.0), id) };
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: created by this thread and destroyed once. It hears of the
        // session until then, and without a registration that is an error.
        unsafe {
            let _ = WTSUnRegisterSessionNotification(self.0);
            let _ = wm::DestroyWindow(self.0);
        }
    }
}

struct Icon(wm::HICON);

impl Icon {
    fn new(picture: &Picture) -> windows::core::Result<Self> {
        let (mask, colours) = picture.planes();
        let size = picture.size as i32;
        // SAFETY: `planes` gives as many bytes as one plane of 1 and one of 32
        // bits need for this size. Windows copies them.
        unsafe { wm::CreateIcon(None, size, size, 1, 32, mask.as_ptr(), colours.as_ptr()) }
            .map(Self)
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: created by `new` and destroyed once. The tray and the taskbar
        // button keep copies of their own.
        let _ = unsafe { wm::DestroyIcon(self.0) };
    }
}

/// Windows asks for this size at the scale of the screen.
fn small() -> usize {
    // SAFETY: takes and returns plain numbers.
    let size = unsafe { wm::GetSystemMetrics(wm::SM_CXSMICON) };
    size.clamp(16, 256) as usize
}

/// Cut to the length of a fixed field, with a zero at the end.
fn fill<const N: usize>(field: &mut [u16; N], text: &str) {
    let mut at = 0;
    for c in text.chars() {
        if at + c.len_utf16() >= N {
            break;
        }
        at += c.encode_utf16(&mut field[at..]).len();
    }
    field[at..].fill(0);
}

struct State<'a> {
    window: &'a Window,
    main: Option<HWND>,
    logo: Picture,
    look: Look,
    taskbar: Option<ITaskbarList3>,
    pressed: Option<Instant>,
    status: Arc<Status>,
    outbox: Outbox,
}

impl State<'_> {
    fn icon(&self, message: NOTIFY_ICON_MESSAGE, data: &mut NOTIFYICONDATAW) -> bool {
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.window.0;
        data.uID = ICON;
        // SAFETY: a complete structure of the stated size, which is only read
        // during the call. The icon in it is alive.
        unsafe { Shell_NotifyIconW(message, data) }.as_bool()
    }

    /// Put the icon into the tray or correct it.
    fn tray(&self) {
        let look = &self.look;
        let picture = self
            .logo
            .tray(small(), look.unread > 0, look.muted, look.cut);
        let icon = Icon::new(&picture);
        let mut data = NOTIFYICONDATAW {
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: TRAY,
            hIcon: icon
                .as_ref()
                .map_or_else(|_| Default::default(), |icon| icon.0),
            ..Default::default()
        };
        fill(&mut data.szTip, &look.tip);
        let changed = self.icon(NIM_MODIFY, &mut data);
        if changed && self.status.tray.load(Ordering::Relaxed) {
            return;
        }
        // A busy taskbar can add an icon and still answer that it has not.
        let mut there = changed || self.icon(NIM_ADD, &mut data);
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        // Without this version its messages would mean something else.
        if there && !self.icon(NIM_SETVERSION, &mut data) {
            self.icon(NIM_DELETE, &mut data);
            there = false;
        }
        self.status.tray.store(there, Ordering::Relaxed);
        if !there {
            self.window.timer(TASKBAR);
        }
    }

    fn balloon(&self, title: &str, text: &str) {
        let mut data = NOTIFYICONDATAW {
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        fill(&mut data.szInfoTitle, title);
        fill(&mut data.szInfo, text);
        self.icon(NIM_MODIFY, &mut data);
    }

    /// The number on the taskbar button.
    fn number(&mut self) {
        let Some(main) = self.main else {
            return;
        };
        let taskbar = self.taskbar.take().or_else(|| {
            // SAFETY: COM is ready on this thread, and the class and interface
            // belong together. `HrInit` comes before every other call.
            unsafe {
                let list: ITaskbarList3 =
                    CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok()?;
                list.HrInit().ok()?;
                Some(list)
            }
        });
        let Some(taskbar) = taskbar else {
            return;
        };
        let look = &self.look;
        let picture = Picture::number(small(), look.unread, look.muted);
        let icon = (look.unread > 0)
            .then(|| Icon::new(&picture).ok())
            .flatten();
        let handle = icon.as_ref().map_or_else(Default::default, |icon| icon.0);
        // SAFETY: an interface of this thread, a window of this process, an
        // icon and a string which live through the call. A null icon removes
        // the number. A window which is gone is an error.
        let _ = unsafe { taskbar.SetOverlayIcon(main, handle, &HSTRING::from(&*look.tip)) };
        self.taskbar = Some(taskbar);
    }

    fn set(&mut self, look: Look) {
        self.look = look;
        self.tray();
        self.number();
        self.window.timer(AGAIN);
    }

    fn note(&mut self, note: Note) {
        match note {
            Note::Come => self.outbox.send(Event::Come),
            Note::Close => self.outbox.send(Event::Close),
            Note::Locked(on) => self.outbox.send(Event::Locked(on)),
            Note::Icon => {
                // A double click would open the window and hide it at once.
                let double = Duration::from_millis(500);
                if self.pressed.is_none_or(|at| at.elapsed() >= double) {
                    self.pressed = Some(Instant::now());
                    let front = self.main.is_some_and(order::in_front);
                    self.outbox.send(Event::Icon { front });
                }
            }
            Note::Menu => {
                if let Some(id) = self.menu().filter(|id| *id != 0) {
                    self.outbox.send(Event::Item(id));
                }
            }
            Note::Taskbar => {
                self.status.tray.store(false, Ordering::Relaxed);
                self.tray();
                self.window.timer(AGAIN);
            }
            Note::Timer(id) => {
                self.window.stop(id);
                if id == AGAIN.0 {
                    self.number();
                } else if !self.status.tray.load(Ordering::Relaxed) {
                    self.tray();
                }
            }
        }
    }

    /// Returns when the person has chosen or closed the menu.
    fn menu(&self) -> Option<u16> {
        let window = self.window.0;
        // SAFETY: the menu belongs to this thread and is destroyed once. The
        // strings live through the calls and are copied. The structure for the
        // pointer is complete. The menu closes with a click elsewhere only if
        // its window is in front, and the empty message lets it open again.
        unsafe {
            let menu = wm::CreatePopupMenu().ok()?;
            for item in &self.look.menu {
                let mut flags = wm::MF_STRING;
                if item.text.is_empty() {
                    flags = wm::MF_SEPARATOR;
                } else if item.checked {
                    flags |= wm::MF_CHECKED;
                }
                let text = HSTRING::from(&*item.text);
                let _ = wm::AppendMenuW(menu, flags, usize::from(item.id), &text);
            }
            let mut at = Default::default();
            let _ = wm::GetCursorPos(&mut at);
            let _ = wm::SetForegroundWindow(window);
            let flags =
                wm::TPM_RETURNCMD | wm::TPM_NONOTIFY | wm::TPM_RIGHTBUTTON | wm::TPM_BOTTOMALIGN;
            let chosen = wm::TrackPopupMenu(menu, flags, at.x, at.y, None, window, None);
            post(window, wm::WM_NULL);
            let _ = wm::DestroyMenu(menu);
            u16::try_from(chosen.0).ok()
        }
    }
}

fn run(
    name: &str,
    main: Option<isize>,
    logo: Picture,
    orders: &mpsc::Receiver<Order>,
    outbox: Outbox,
    status: Arc<Status>,
    ready: &mpsc::Sender<std::io::Result<isize>>,
) {
    let _com = Com::enter();
    STATUS.set(status.clone());
    let window = match Window::create(name) {
        Ok(window) => window,
        Err(error) => {
            let _ = ready.send(Err(std::io::Error::from_raw_os_error(error.code().0)));
            return;
        }
    };
    // The start of the program does not wait for the notification service.
    let _ = ready.send(Ok(window.0.0 as isize));
    let mut toasts = toasts::Shown::new(outbox.clone());
    // What a run has left behind which did not end by itself.
    toasts.clear();
    status
        .toasts
        .store(toasts.status() as u8, Ordering::Relaxed);
    let mut state = State {
        window: &window,
        main: main.map(|main| HWND(main as _)),
        logo,
        look: Look::default(),
        taskbar: None,
        pressed: None,
        status,
        outbox,
    };
    let mut message = wm::MSG::default();
    'run: loop {
        // SAFETY: a complete structure of our own, filled and read here.
        unsafe {
            if wm::GetMessageW(&mut message, None, 0, 0).0 <= 0 {
                break;
            }
            wm::DispatchMessageW(&message);
        }
        while let Some(note) = NOTES.with_borrow_mut(VecDeque::pop_front) {
            state.note(note);
        }
        for order in orders.try_iter() {
            match order {
                Order::Show(toast) => {
                    toasts.show(&toast);
                    let now = toasts.status() as u8;
                    state.status.toasts.store(now, Ordering::Relaxed);
                }
                Order::Remove(key) => toasts.remove(key),
                Order::Clear => toasts.clear(),
                Order::Look(look) => state.set(look),
                Order::Balloon { title, text } => state.balloon(&title, &text),
                Order::End => break 'run,
            }
        }
    }
    toasts.clear();
    state.look = Look::default();
    state.number();
    state.icon(NIM_DELETE, &mut NOTIFYICONDATAW::default());
}

#[cfg(test)]
mod tests;
