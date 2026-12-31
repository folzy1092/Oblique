// SPDX-License-Identifier: GPL-3.0-or-later
//! Where a photograph stands in the large view: its size, the zoom and the
//! part which is looked at. Whether it may be shown is not decided here.
//! SCOPE: NET-07, F-04.

const MAX_ZOOM: f64 = 8.0;

/// In points from the upper left corner of the view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Bounds {
    pub min: [f64; 2],
    pub size: [f64; 2],
}

#[derive(Clone, Copy)]
pub(crate) struct Frame {
    pub image: Bounds,
    pub zoom: f64,
    /// The zoom at which the photograph fills the view.
    pub fill: f64,
    /// The greatest one which is allowed.
    pub limit: f64,
}

#[derive(Clone, Copy)]
struct Open {
    /// Of the whole photograph and not of its texture, which can be replaced
    /// by a better one at any time.
    size: [f64; 2],
    zoom: f64,
    /// The greatest zoom so far.
    most: f64,
    /// A small one was made to fill the view, and does so in any other view.
    filled: bool,
    offset: [f64; 2],
}

#[derive(Default)]
pub(crate) struct Viewer {
    open: Option<Open>,
}

impl Open {
    /// A small photograph is not enlarged by itself.
    fn image_size(&self, view: [f64; 2], zoom: f64) -> [f64; 2] {
        let [w, h] = self.size;
        let scale = (view[0] / w).min(view[1] / h).min(1.0) * zoom;
        [w * scale, h * scale]
    }

    /// Beyond one only for a small photograph.
    fn fill(&self, view: [f64; 2]) -> f64 {
        let [w, h] = self.size;
        (view[0] / w).min(view[1] / h).max(1.0)
    }

    fn limit(&self, view: [f64; 2]) -> f64 {
        MAX_ZOOM.max(self.fill(view))
    }

    fn clamp(&mut self, view: [f64; 2]) {
        if self.filled {
            self.zoom = self.fill(view);
            self.most = self.most.max(self.zoom);
        }
        let size = self.image_size(view, self.zoom);
        for i in 0..2 {
            let limit = ((size[i] - view[i]) / 2.0).max(0.0);
            self.offset[i] = self.offset[i].clamp(-limit, limit);
        }
    }
}

impl Viewer {
    /// `size` in points, as in `Picture::size`.
    pub(crate) fn open(&mut self, size: (u16, u16)) {
        self.open = Some(Open {
            size: [size.0.max(1).into(), size.1.max(1).into()],
            zoom: 1.0,
            most: 1.0,
            filled: false,
            offset: [0.0; 2],
        });
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub(crate) fn close(&mut self) {
        self.open = None;
    }

    pub(crate) fn frame(&mut self, view: [f64; 2]) -> Option<Frame> {
        let open = self.open.as_mut()?;
        open.clamp(view);
        let size = open.image_size(view, open.zoom);
        Some(Frame {
            image: Bounds {
                min: std::array::from_fn(|i| (view[i] - size[i]) / 2.0 + open.offset[i]),
                size,
            },
            zoom: open.zoom,
            fill: open.fill(view),
            limit: open.limit(view),
        })
    }

    /// The size for which the texture has to be good enough. It does not become
    /// smaller with the zoom, so that a second look at a detail is sharp at once.
    pub(crate) fn detail(&self, view: [f64; 2]) -> Option<[f64; 2]> {
        let open = self.open.as_ref()?;
        Some(open.image_size(view, open.most))
    }

    /// `target` is relative to the size at the opening. The point of the
    /// photograph under `anchor` stays there if the edges allow it.
    pub(crate) fn zoom(&mut self, view: [f64; 2], target: f64, anchor: [f64; 2]) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if !target.is_finite() || !anchor.into_iter().all(f64::is_finite) {
            return;
        }
        open.clamp(view);
        let zoom = target.clamp(1.0, open.limit(view));
        let ratio = zoom / open.zoom;
        for i in 0..2 {
            let center = anchor[i] - view[i] / 2.0;
            open.offset[i] = center - (center - open.offset[i]) * ratio;
        }
        (open.zoom, open.most) = (zoom, open.most.max(zoom));
        open.filled = zoom > 1.0 && zoom == open.fill(view);
        open.clamp(view);
    }

    /// Never beyond an edge. An axis which fits stays in the middle.
    pub(crate) fn pan(&mut self, view: [f64; 2], delta: [f64; 2]) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if delta.into_iter().all(f64::is_finite) {
            open.offset = std::array::from_fn(|i| open.offset[i] + delta[i]);
            open.clamp(view);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: [f64; 2] = [800.0, 600.0];

    fn opened(size: (u16, u16)) -> Viewer {
        let mut viewer = Viewer::default();
        assert!(!viewer.is_open() && viewer.frame(VIEW).is_none());
        viewer.open(size);
        assert!(viewer.is_open());
        viewer
    }

    #[test]
    fn a_photograph_fits_the_view_and_keeps_its_proportions() {
        let mut viewer = opened((1280, 640));
        let f = viewer.frame(VIEW).unwrap();
        assert_eq!(f.image.min, [0.0, 100.0]);
        assert_eq!(f.image.size, [800.0, 400.0]);
        assert_eq!(f.zoom, 1.0);
        viewer.close();
        assert!(!viewer.is_open() && viewer.frame(VIEW).is_none());
    }

    #[test]
    fn a_small_photograph_stays_at_its_own_size() {
        let mut viewer = opened((160, 120));
        let f = viewer.frame(VIEW).unwrap();
        assert_eq!(f.image.min, [320.0, 240.0]);
        assert_eq!(f.image.size, [160.0, 120.0]);
        viewer.zoom(VIEW, 2.0, [400.0, 300.0]);
        assert_eq!(viewer.frame(VIEW).unwrap().image.size, [320.0, 240.0]);
    }

    #[test]
    fn a_small_photograph_can_fill_the_view() {
        for size in [(400, 200), (20, 10)] {
            let mut viewer = opened(size);
            let fill = viewer.frame(VIEW).unwrap().fill;
            viewer.zoom(VIEW, fill, [400.0, 300.0]);
            assert_eq!(viewer.frame(VIEW).unwrap().image.size, [800.0, 400.0]);
            // The window can change its size meanwhile.
            let f = viewer.frame([1000.0, 600.0]).unwrap();
            assert_eq!(f.image.size, [1000.0, 500.0]);
            viewer.zoom(VIEW, 1.0, [400.0, 300.0]);
            let f = viewer.frame([1000.0, 600.0]).unwrap();
            assert_eq!(f.image.size, [f64::from(size.0), f64::from(size.1)]);
        }
        // A large one does so from the beginning.
        assert_eq!(opened((1600, 800)).frame(VIEW).unwrap().fill, 1.0);
    }

    #[test]
    fn zoom_preserves_anchor_and_pan_is_bounded() {
        let mut viewer = opened((1280, 640));
        viewer.zoom(VIEW, 2.0, [100.0, 300.0]);
        let f = viewer.frame(VIEW).unwrap();
        assert_eq!(f.image.min, [-100.0, -100.0]);
        assert_eq!(f.image.size, [1600.0, 800.0]);
        viewer.pan(VIEW, [f64::MAX, -f64::MAX]);
        assert_eq!(viewer.frame(VIEW).unwrap().image.min, [0.0, -200.0]);
        viewer.zoom(VIEW, 0.1, [400.0, 300.0]);
        assert_eq!(viewer.frame(VIEW).unwrap().image.min, [0.0, 100.0]);
    }

    #[test]
    fn the_wanted_detail_grows_with_the_zoom_and_stays() {
        let mut viewer = opened((1280, 640));
        assert_eq!(viewer.detail(VIEW), Some([800.0, 400.0]));
        viewer.zoom(VIEW, 1.5, [400.0, 300.0]);
        viewer.zoom(VIEW, 1.0, [400.0, 300.0]);
        assert_eq!(viewer.frame(VIEW).unwrap().image.size, [800.0, 400.0]);
        assert_eq!(viewer.detail(VIEW), Some([1200.0, 600.0]));
        // The next photograph begins anew.
        viewer.open((1280, 640));
        assert_eq!(viewer.detail(VIEW), Some([800.0, 400.0]));
    }

    #[test]
    fn resize_recenters_fitting_axis_and_caps_zoom() {
        let mut viewer = opened((1280, 640));
        viewer.zoom(VIEW, 99.0, [400.0, 300.0]);
        assert_eq!(viewer.frame(VIEW).unwrap().zoom, MAX_ZOOM);
        let f = viewer.frame([2400.0, 100.0]).unwrap();
        assert_eq!(f.image.min[0], 400.0);
        assert_eq!(f.image.size, [1600.0, 800.0]);
    }

    #[test]
    fn input_without_a_number_changes_nothing() {
        let mut viewer = opened((1280, 640));
        viewer.zoom(VIEW, f64::NAN, [10.0, 10.0]);
        viewer.zoom(VIEW, 2.0, [f64::INFINITY, 0.0]);
        viewer.pan(VIEW, [f64::NAN, 1.0]);
        let f = viewer.frame(VIEW).unwrap();
        assert_eq!((f.zoom, f.image.min), (1.0, [0.0, 100.0]));
    }
}
