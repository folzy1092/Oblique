//! Poll native dialogs only from an active UI. In particular, AppKit needs
//! the window thread when creating a sheet. File I/O stays on the workers.
use eframe::egui::{Context, Ui};
use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Poll, Wake, Waker},
};

struct Repaint(Context);
impl Wake for Repaint {
    fn wake(self: Arc<Self>) {
        self.0.request_repaint();
    }
}

pub struct Picker<T>(Pin<Box<dyn Future<Output = Option<T>> + Send>>);

impl<T> Picker<T> {
    pub fn new(ctx: &Context, future: impl Future<Output = Option<T>> + Send + 'static) -> Self {
        // Do not start any dialog until the owner is polled next frame.
        ctx.request_repaint();
        Self(Box::pin(future))
    }

    pub fn show(&mut self, ui: &mut Ui) -> Poll<Option<T>> {
        ui.label("Выберите файл или папку в системном окне.");
        if ui.button("Отменить выбор").clicked() {
            // A detached OS picker may outlive us. Its reply has no consumer.
            ui.ctx().request_repaint();
            return Poll::Ready(None);
        }
        let wake = Waker::from(Arc::new(Repaint(ui.ctx().clone())));
        let result = self
            .0
            .as_mut()
            .poll(&mut std::task::Context::from_waker(&wake));
        if result.is_ready() {
            ui.ctx().request_repaint();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn discarded_pending_selection_has_no_continuation() {
        let ctx = Context::default();
        let ready = Arc::new(AtomicBool::new(false));
        let selected = Arc::new(AtomicBool::new(false));
        let mut picker = {
            let ready = ready.clone();
            let selected = selected.clone();
            Picker::new(&ctx, async move {
                std::future::poll_fn(move |_| {
                    if ready.load(Ordering::Acquire) {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                })
                .await;
                selected.store(true, Ordering::Release);
                Some(())
            })
        };
        ctx.run_ui(Default::default(), |ui| {
            assert!(picker.show(ui).is_pending());
        })
        .drop_without_applying_deltas();
        drop(picker);
        ready.store(true, Ordering::Release);
        assert!(!selected.load(Ordering::Acquire));
    }
}
