// SPDX-License-Identifier: GPL-3.0-or-later
//! State and geometry for large viewing of an already admitted chat photo.
//!
//! The native adapter must supply a fresh, currently authorized sharp texture
//! from the same message on every call. This module owns no textures or bytes,
//! makes no requests, and does not remember any other message or photo.
//! SCOPE: NET-07, F-04. Native input, paint, focus and loader integration remain
//! separate; a preview (including a blurred spoiler) is not sufficient.

const MAX_VIEWPORT: f64 = 32_768.0;
const MAX_IMAGE_SIDE: u32 = 1280; // Current oblique_telegram::MAX_PICTURE_SIDE.
const MAX_ZOOM: f64 = 8.0;

/// P and T are opaque, exact-equality photo and current texture identities.
/// Generation and scene must never be reused after account/route replacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key<P, T> {
    pub account: u64,
    pub generation: u64,
    pub scene: u64,
    pub peer: i64,
    pub message: i32,
    pub photo: P,
    pub texture: T,
}

impl<P, T> Key<P, T> {
    fn valid(&self) -> bool {
        (1..=100).contains(&self.account)
            && self.generation != 0
            && self.scene != 0
            && self.peer != 0
            && self.message > 0
    }
}

/// A short-lived witness produced only after the actual access, streamer,
/// spoiler, expiry/deletion and current-row checks. An adapter must not
/// produce it from a cache alone. The handle is borrowed, never kept here.
pub(crate) struct Current<'a, P, T, H> {
    pub key: Key<P, T>,
    pub pixels: [u32; 2],
    pub handle: &'a H,
}

impl<P, T, H> Current<'_, P, T, H> {
    fn valid(&self) -> bool {
        self.key.valid()
            && self
                .pixels
                .into_iter()
                .all(|side| (1..=MAX_IMAGE_SIDE).contains(&side))
    }
}

/// Local viewport points, relative to its upper left corner. The adapter
/// clips painting to that viewport. All coordinates are finite and bounded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Bounds {
    pub min: [f64; 2],
    pub size: [f64; 2],
}

pub(crate) struct Frame<'a, H> {
    pub handle: &'a H,
    pub image: Bounds,
    pub zoom: f64,
}

#[derive(Clone, Copy)]
struct Open<P, T> {
    key: Key<P, T>,
    pixels: [u32; 2],
    zoom: f64,
    offset: [f64; 2],
}

pub(crate) struct Viewer<P, T> {
    open: Option<Open<P, T>>,
}

impl<P, T> Default for Viewer<P, T> {
    fn default() -> Self {
        Self { open: None }
    }
}

fn valid_viewport(view: [f64; 2]) -> bool {
    view.into_iter()
        .all(|side| side.is_finite() && (1.0..=MAX_VIEWPORT).contains(&side))
}

impl<P: Copy + Eq, T: Copy + Eq> Open<P, T> {
    fn matches<H>(&self, current: &Current<'_, P, T, H>) -> bool {
        current.valid() && self.key == current.key && self.pixels == current.pixels
    }

    fn image_size(&self, view: [f64; 2]) -> [f64; 2] {
        let [w, h] = self.pixels.map(f64::from);
        let scale = (view[0] / w).min(view[1] / h) * self.zoom;
        [w * scale, h * scale]
    }

    fn clamp(&mut self, view: [f64; 2]) {
        let size = self.image_size(view);
        for i in 0..2 {
            let limit = ((size[i] - view[i]) / 2.0).max(0.0);
            self.offset[i] = self.offset[i].clamp(-limit, limit);
        }
    }

    fn bounds(&self, view: [f64; 2]) -> Bounds {
        let size = self.image_size(view);
        Bounds {
            min: std::array::from_fn(|i| (view[i] - size[i]) / 2.0 + self.offset[i]),
            size,
        }
    }
}

impl<P: Copy + Eq, T: Copy + Eq> Viewer<P, T> {
    /// Explicit second click on an admitted, already sharp row texture.
    /// No implicit opening on a load result, navigation, or restored state.
    /// An invalid open attempt never preserves the prior viewer state.
    pub(crate) fn open<H>(&mut self, current: Option<&Current<'_, P, T, H>>) -> bool {
        self.close();
        let Some(current) = current.filter(|current| current.valid()) else {
            return false;
        };
        self.open = Some(Open {
            key: current.key,
            pixels: current.pixels,
            zoom: 1.0,
            offset: [0.0; 2],
        });
        true
    }

    /// Whether a viewer needs its input fenced even if admission is revoked.
    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The caller can consume Esc/background dismissal without forwarding
    /// that same event into the history. Also invoke on lock/route change.
    pub(crate) fn close(&mut self) -> bool {
        self.open.take().is_some()
    }

    /// Fail closed on ANY admission/identity loss, even a same-photo texture
    /// from a different row or a replacement texture. No automatic reopen.
    pub(crate) fn reconcile<H>(&mut self, current: Option<&Current<'_, P, T, H>>) -> bool {
        let active = self
            .open
            .as_ref()
            .zip(current)
            .is_some_and(|(open, current)| open.matches(current));
        if !active {
            self.close();
        }
        active
    }

    fn checked<H>(
        &mut self,
        current: Option<&Current<'_, P, T, H>>,
        view: [f64; 2],
    ) -> Option<&mut Open<P, T>> {
        if !self.reconcile(current) {
            return None;
        }
        if !valid_viewport(view) {
            self.close();
            return None;
        }
        let open = self.open.as_mut()?;
        open.clamp(view);
        Some(open)
    }

    /// Never return a frame or retain a reference after admission changes.
    pub(crate) fn frame<'a, H>(
        &mut self,
        current: Option<&Current<'a, P, T, H>>,
        view: [f64; 2],
    ) -> Option<Frame<'a, H>> {
        let open = self.checked(current, view)?;
        Some(Frame {
            handle: current?.handle,
            image: open.bounds(view),
            zoom: open.zoom,
        })
    }

    /// Absolute zoom relative to the aspect-preserving fit. Preserve the
    /// image point under the pointer when the pan clamp allows this.
    pub(crate) fn zoom<H>(
        &mut self,
        current: Option<&Current<'_, P, T, H>>,
        view: [f64; 2],
        target: f64,
        anchor: [f64; 2],
    ) -> bool {
        let Some(open) = self.checked(current, view) else {
            return false;
        };
        if !target.is_finite()
            || !anchor
                .into_iter()
                .zip(view)
                .all(|(point, max)| point.is_finite() && (0.0..=max).contains(&point))
        {
            return false;
        }
        let new_zoom = target.clamp(1.0, MAX_ZOOM);
        let ratio = new_zoom / open.zoom;
        for i in 0..2 {
            let center = anchor[i] - view[i] / 2.0;
            open.offset[i] = center - (center - open.offset[i]) * ratio;
        }
        open.zoom = new_zoom;
        open.clamp(view);
        true
    }

    /// Panning never exposes an empty margin along an overflowing axis.
    /// Nonoverflowing axes remain centered, even after resizing.
    pub(crate) fn pan<H>(
        &mut self,
        current: Option<&Current<'_, P, T, H>>,
        view: [f64; 2],
        delta: [f64; 2],
    ) -> bool {
        let Some(open) = self.checked(current, view) else {
            return false;
        };
        if !delta.into_iter().all(f64::is_finite) {
            return false;
        }
        for (offset, delta) in open.offset.iter_mut().zip(delta) {
            *offset += delta.clamp(-MAX_VIEWPORT * MAX_ZOOM, MAX_VIEWPORT * MAX_ZOOM);
        }
        open.clamp(view);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: Key<u32, u32> = Key {
        account: 1,
        generation: 1,
        scene: 1,
        peer: -500,
        message: 9,
        photo: 22,
        texture: 77,
    };
    const VIEW: [f64; 2] = [800.0, 600.0];

    fn current(key: Key<u32, u32>) -> Current<'static, u32, u32, &'static str> {
        Current {
            key,
            pixels: [1280, 640],
            handle: &"synthetic-image",
        }
    }

    #[test]
    fn fit_uses_current_handle_and_keeps_proportions() {
        let mut viewer = Viewer::default();
        let c = current(KEY);
        assert!(!viewer.is_open());
        assert!(viewer.open(Some(&c)));
        assert!(viewer.is_open());
        let f = viewer.frame(Some(&c), VIEW).unwrap();
        assert_eq!(*f.handle, "synthetic-image");
        assert_eq!(f.image.min, [0.0, 100.0]);
        assert_eq!(f.image.size, [800.0, 400.0]);
        assert_eq!(f.zoom, 1.0);
    }

    #[test]
    fn zoom_preserves_anchor_and_pan_is_bounded() {
        let c = current(KEY);
        let mut viewer = Viewer::default();
        assert!(viewer.open(Some(&c)));
        assert!(viewer.zoom(Some(&c), VIEW, 2.0, [100.0, 300.0]));
        let f = viewer.frame(Some(&c), VIEW).unwrap();
        assert_eq!(f.image.min, [-100.0, -100.0]);
        assert_eq!(f.image.size, [1600.0, 800.0]);
        assert!(viewer.pan(Some(&c), VIEW, [f64::MAX, -f64::MAX]));
        assert_eq!(
            viewer.frame(Some(&c), VIEW).unwrap().image.min,
            [0.0, -200.0]
        );
        viewer.zoom(Some(&c), VIEW, 0.1, [400.0, 300.0]);
        assert_eq!(
            viewer.frame(Some(&c), VIEW).unwrap().image.min,
            [0.0, 100.0]
        );
    }

    #[test]
    fn resize_recenters_fitting_axis_and_caps_zoom() {
        let c = current(KEY);
        let mut viewer = Viewer::default();
        viewer.open(Some(&c));
        viewer.zoom(Some(&c), VIEW, 99.0, [400.0, 300.0]);
        assert_eq!(viewer.frame(Some(&c), VIEW).unwrap().zoom, MAX_ZOOM);
        let new_view = [2400.0, 100.0];
        let f = viewer.frame(Some(&c), new_view).unwrap();
        assert_eq!(f.image.min[0], 400.0);
        assert_eq!(f.image.size, [1600.0, 800.0]);
    }

    #[test]
    fn any_identity_change_discards_the_viewer() {
        let mut viewer = Viewer::default();
        let c = current(KEY);
        let alternate = [
            Key { account: 2, ..KEY },
            Key {
                generation: 2,
                ..KEY
            },
            Key { scene: 2, ..KEY },
            Key { peer: -501, ..KEY },
            Key { message: 10, ..KEY },
            Key { photo: 23, ..KEY },
            Key { texture: 78, ..KEY },
        ];
        for key in alternate {
            assert!(viewer.open(Some(&c)));
            assert!(viewer.frame(Some(&current(key)), VIEW).is_none());
            assert!(viewer.frame(Some(&c), VIEW).is_none());
        }
        viewer.open(Some(&c));
        let altered = Current {
            pixels: [640, 640],
            ..c
        };
        assert!(!viewer.reconcile(Some(&altered)));
    }

    #[test]
    fn hidden_or_revoked_during_input_does_not_restore() {
        let c = current(KEY);
        let mut viewer = Viewer::default();
        viewer.open(Some(&c));
        assert!(!viewer.pan::<u32>(None, VIEW, [5.0, 5.0]));
        assert!(viewer.frame(Some(&c), VIEW).is_none());
        viewer.open(Some(&c));
        assert!(!viewer.zoom::<u32>(None, VIEW, 2.0, [0.0, 0.0]));
        assert!(viewer.frame(Some(&c), VIEW).is_none());
        viewer.open(Some(&c));
        assert!(viewer.close());
        assert!(!viewer.close());
        assert!(viewer.frame(Some(&c), VIEW).is_none());
    }

    #[test]
    fn invalid_scope_dimensions_and_nonfinite_input_fail_safely() {
        let c = current(KEY);
        let mut viewer = Viewer::default();
        for key in [
            Key { account: 0, ..KEY },
            Key {
                generation: 0,
                ..KEY
            },
            Key { scene: 0, ..KEY },
            Key { peer: 0, ..KEY },
            Key { message: -1, ..KEY },
        ] {
            assert!(!viewer.open(Some(&current(key))));
        }
        let bad = Current {
            pixels: [1281, 0],
            ..c
        };
        assert!(!viewer.open(Some(&bad)));
        viewer.open(Some(&c));
        assert!(!viewer.zoom(Some(&c), VIEW, f64::NAN, [10.0, 10.0]));
        assert!(!viewer.zoom(Some(&c), VIEW, 2.0, [f64::INFINITY, 0.0]));
        assert!(!viewer.pan(Some(&c), VIEW, [f64::NAN, 1.0]));
        assert_eq!(viewer.frame(Some(&c), VIEW).unwrap().zoom, 1.0);
        assert!(viewer.frame(Some(&c), [0.0, 600.0]).is_none());
        assert!(viewer.frame(Some(&c), VIEW).is_none());
    }
}
