//! Store corrections to a constant row estimate in a sparse Fenwick tree.
//! Scrolling and layout never traverse the full chat to measure offscreen text.
use std::collections::HashMap;
// A one-line message is 38 points tall. The first in a group has a
// six-point top margin, and every message has a two-point bottom margin.
pub const TOP: f32 = 6.;
pub const BOTTOM: f32 = 2.;
pub const BODY: f32 = 38.;
const BASE: f32 = BODY + TOP + BOTTOM;
const BLOCK: usize = u64::BITS as usize;
#[derive(Default)]
pub struct Heights {
    width: u32,
    count: usize,
    correction: HashMap<usize, f32>,
    measured: HashMap<usize, f32>,
    // One bit per attached single-line row. Only whole blocks contribute
    // to the tree, so a run of short messages stays sparse.
    attached: HashMap<usize, u64>,
}
impl Heights {
    pub fn invalidate(&mut self) {
        *self = Self::default();
    }
    // Keep a deep offset in the same message when row indices change.
    // Only the surviving anchor needs its measurement before the next layout.
    pub fn reindex(&mut self, count: usize, anchor: Option<(usize, usize)>) {
        let old = std::mem::take(self);
        if let Some((before, after)) = anchor {
            self.width = old.width;
            self.count = count;
            if let Some(&extra) = old.measured.get(&before) {
                self.measure(after, BASE + extra);
            } else if old
                .attached
                .get(&(before / BLOCK))
                .is_some_and(|bits| bits & (1 << (before % BLOCK)) != 0)
            {
                self.measure(after, BASE - TOP);
            }
        }
    }
    // A stored scroll offset may be hundreds of pixels into a tall message.
    // Rebase surviving measurements so the first frame after reopening
    // resolves that offset to the same row, even before text layout runs.
    pub fn discard_prefix(&mut self, rows: usize) {
        if rows == 0 {
            return;
        }
        let old = std::mem::take(self);
        if rows >= old.count {
            return;
        }
        self.width = old.width;
        self.count = old.count - rows;
        drop(old.correction);
        // Rebase whole masks even when the cut is inside a block.
        let skip = rows / BLOCK;
        let shift = rows % BLOCK;
        for (block, bits) in old.attached {
            if let Some(dst) = block.checked_sub(skip) {
                self.add_attached(dst, bits >> shift);
                if shift != 0 && dst > 0 {
                    self.add_attached(dst - 1, bits << (BLOCK - shift));
                }
            }
        }
        for (row, extra) in old.measured {
            if let Some(index) = row.checked_sub(rows) {
                self.measure(index, BASE + extra);
            }
        }
    }
    /// Returns true when a previous layout was discarded for a width change.
    pub fn prepare(&mut self, width: f32, n: usize) -> bool {
        let width = width.round() as u32;
        let reflow = self.width != 0 && self.width != width;
        if self.width != width || n < self.count {
            self.invalidate();
            self.width = width;
        }
        self.count = n;
        reflow
    }
    fn correct(&mut self, mut i: usize, delta: f32) {
        while i <= self.count.max(1 << 20) {
            let entry = self.correction.entry(i).or_default();
            *entry += delta;
            if *entry == 0. {
                self.correction.remove(&i);
            }
            i += i & i.wrapping_neg();
        }
    }

    fn add_attached(&mut self, block: usize, bits: u64) {
        if bits != 0 {
            *self.attached.entry(block).or_default() |= bits;
            self.correct((block + 1) * BLOCK, -TOP * bits.count_ones() as f32);
        }
    }

    pub fn measure(&mut self, row: usize, height: f32) -> bool {
        if row >= self.count || !height.is_finite() {
            return false;
        }
        let extra = height.ceil().max(BODY + BOTTOM) - BASE;
        let block = row / BLOCK;
        let bit = 1 << (row % BLOCK);
        let mask = self.attached.get(&block).copied().unwrap_or_default();
        let was_attached = mask & bit != 0;
        let attached = extra == -TOP;
        if attached && was_attached {
            return false;
        }
        let old = self.measured.get(&row).copied().unwrap_or_default();
        if attached {
            self.add_attached(block, bit);
        } else if was_attached {
            if mask == bit {
                self.attached.remove(&block);
            } else {
                self.attached.insert(block, mask ^ bit);
            }
            self.correct((block + 1) * BLOCK, TOP);
        }
        let individual = if attached { 0. } else { extra };
        if individual != old {
            if individual == 0. {
                self.measured.remove(&row);
            } else {
                self.measured.insert(row, individual);
            }
            self.correct(row + 1, individual - old);
        }
        attached != was_attached || individual != old
    }
    pub fn top(&self, idx: usize) -> f32 {
        let mut i = idx.min(self.count);
        let mut total = BASE * (i as f32);
        if let Some(bits) = self.attached.get(&(i / BLOCK)) {
            let prefix = (1u64 << (i % BLOCK)) - 1;
            total -= TOP * (bits & prefix).count_ones() as f32;
        }
        while i > 0 {
            total += self.correction.get(&i).copied().unwrap_or_default();
            i &= i - 1;
        }
        total
    }
    pub fn row(&self, y: f32) -> usize {
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.top(mid + 1) <= y {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo.min(self.count.saturating_sub(1))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attached_runs_stay_sparse_and_survive_prefix_rebase_and_reindex() {
        let mut h = Heights::default();
        h.prepare(320., 100_000);
        for i in 0..4096 {
            assert!(h.measure(i, 40.));
            assert!(!h.measure(i, 40.));
        }
        assert_eq!(h.attached.len(), 64);
        assert!(h.measured.is_empty() && h.correction.len() < 100);
        assert!(h.measure(63, 180.));
        assert!(h.measure(64, 46.));
        assert!(h.measure(128, 43.));
        let mut sizes = vec![40.; 4096];
        sizes[63] = 180.;
        sizes[64] = 46.;
        sizes[128] = 43.;
        for n in [0, 7, 57, 64, 127, 3700] {
            h.discard_prefix(n);
            sizes.drain(..n);
            let mut total = 0.;
            for (i, &size) in sizes.iter().enumerate() {
                assert_eq!(h.top(i), total);
                if i < 130 {
                    assert_eq!(h.row(total), i);
                    assert_eq!(h.row(total + size - 0.5), i);
                }
                total += size;
            }
            assert_eq!(h.top(sizes.len()), total);
            assert_eq!(h.top(sizes.len() + 1), total + BASE);
        }
        h.reindex(100_000, Some((1, 63)));
        assert_eq!(h.top(64) - h.top(63), 40.);
        assert_eq!(h.row(h.top(63) + 39.5), 63);
        assert!(h.measure(63, BASE));
        assert!(h.attached.is_empty() && h.correction.is_empty());
    }

    #[test]
    fn large_history_reflows_only_measured_rows() {
        let mut h = Heights::default();
        h.prepare(423., 100_000);
        assert_eq!(h.row(4_599_999.), 99_999);
        assert!(h.measure(0, 100.));
        assert!(h.measure(33_333, 248.));
        assert_eq!(h.top(100_000), 4_600_256.);
        assert_eq!(h.row(h.top(33_333) + 247.), 33_333);
        assert_eq!(h.row(h.top(33_334)), 33_334);
        assert!(h.measure(0, BASE));
        h.prepare(423., 100_001);
        assert_eq!(h.top(100_001), 4_600_248.);
        assert!(h.correction.len() < 45);
        h.prepare(500., 100_001);
        assert_eq!(h.top(100_001), 4_600_046.);
        assert!(h.correction.is_empty());
    }
}
