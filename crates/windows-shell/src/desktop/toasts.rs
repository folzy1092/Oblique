// SPDX-License-Identifier: GPL-3.0-or-later
//! Notifications of Windows. Each one has a tag, so that it can be corrected
//! and removed, also from the notification list.
use super::markup::{Toast, markup};
use super::{Event, Outbox, Toasts};
use std::collections::HashMap;
use std::time::{Duration, SystemTime};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::{DateTime, IReference, PropertyValue, TypedEventHandler};
use windows::UI::Notifications::{
    NotificationSetting, ToastDismissalReason, ToastNotification, ToastNotificationManager,
    ToastNotifier,
};
use windows::core::{HSTRING, Interface, Result, h};

const GROUP: &HSTRING = h!("chat");

pub(super) struct Shown {
    notifier: Option<ToastNotifier>,
    /// A notification answers only while its object lives.
    alive: HashMap<u64, ToastNotification>,
    outbox: Outbox,
}

/// The identity of the process, which `set_identity` has given to Windows.
fn program() -> HSTRING {
    HSTRING::from(crate::IDENTITY)
}

fn tag(key: u64) -> HSTRING {
    HSTRING::from(key.to_string())
}

/// The time of Windows counts tenths of a microsecond since the year 1601.
fn moment(at: SystemTime) -> DateTime {
    const FROM_1601_TO_1970: Duration = Duration::from_secs(11_644_473_600);
    let since = at
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let ticks = (since + FROM_1601_TO_1970).as_nanos() / 100;
    DateTime {
        UniversalTime: ticks.try_into().unwrap_or(i64::MAX),
    }
}

impl Shown {
    pub(super) fn new(outbox: Outbox) -> Self {
        Self {
            notifier: ToastNotificationManager::CreateToastNotifierWithId(&program()).ok(),
            alive: HashMap::new(),
            outbox,
        }
    }

    pub(super) fn status(&self) -> Toasts {
        match self.notifier.as_ref().map(ToastNotifier::Setting) {
            Some(Ok(NotificationSetting::Enabled)) => Toasts::Ready,
            Some(Ok(_)) => Toasts::Off,
            Some(Err(_)) | None => Toasts::Unknown,
        }
    }

    /// Nothing depends on success: the message stays unread in the window.
    pub(super) fn show(&mut self, toast: &Toast) {
        if let Ok(shown) = self.try_show(toast) {
            self.alive.insert(toast.key, shown);
        }
    }

    fn try_show(&self, toast: &Toast) -> Result<ToastNotification> {
        let document = XmlDocument::new()?;
        document.LoadXml(&HSTRING::from(markup(toast)))?;
        let shown = ToastNotification::CreateToastNotification(&document)?;
        shown.SetTag(&tag(toast.key))?;
        shown.SetGroup(GROUP)?;
        shown.SetSuppressPopup(!toast.popup)?;
        // Older systems do not have this. They are cleaned up at the next start.
        let _ = shown.SetExpiresOnReboot(true);
        if let Some(left) = toast.expires {
            let at = moment(SystemTime::now() + Duration::from_secs(left.into()));
            let at: IReference<DateTime> = PropertyValue::CreateDateTime(at)?.cast()?;
            shown.SetExpirationTime(&at)?;
        }
        let (key, turn) = (toast.key, toast.turn);
        let outbox = self.outbox.clone();
        shown.Activated(&TypedEventHandler::new(move |_, _| {
            outbox.send(Event::Pressed(key, turn));
            Ok(())
        }))?;
        let outbox = self.outbox.clone();
        shown.Dismissed(
            &TypedEventHandler::<ToastNotification, _>::new(
                move |_,
                      args: windows::core::Ref<
                    windows::UI::Notifications::ToastDismissedEventArgs,
                >| {
                    // After its time it only moves to the notification list.
                    if args.ok()?.Reason()? == ToastDismissalReason::UserCanceled {
                        outbox.send(Event::Dismissed(key, turn));
                    }
                    Ok(())
                },
            ),
        )?;
        if let Some(notifier) = &self.notifier {
            notifier.Show(&shown)?;
        }
        Ok(shown)
    }

    /// From the screen and from the list.
    pub(super) fn remove(&mut self, key: u64) {
        self.hide(key);
        if let Ok(history) = ToastNotificationManager::History() {
            let _ = history.RemoveGroupedTagWithId(&tag(key), GROUP, &program());
        }
    }

    fn hide(&mut self, key: u64) {
        if let Some(shown) = self.alive.remove(&key)
            && let Some(notifier) = &self.notifier
        {
            let _ = notifier.Hide(&shown);
        }
    }

    pub(super) fn clear(&mut self) {
        let keys: Vec<_> = self.alive.keys().copied().collect();
        for key in keys {
            self.hide(key);
        }
        if let Ok(history) = ToastNotificationManager::History() {
            let _ = history.ClearWithId(&program());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_of_windows_begins_in_1601() {
        let at = SystemTime::UNIX_EPOCH + Duration::from_millis(1_500);
        assert_eq!(moment(at).UniversalTime, 116_444_736_015_000_000);
    }
}
