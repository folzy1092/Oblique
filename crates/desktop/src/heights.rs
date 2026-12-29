//! Store corrections to a constant row estimate in a sparse Fenwick tree.
//! Scrolling and layout never traverse the full chat to measure offscreen text.
use std::collections::HashMap;
const BASE: f32 = 48.;
#[derive(Default)]
pub struct Heights {
    width: u32,
    count: usize,
    correction: HashMap<usize, f32>,
    measured: HashMap<usize, f32>,
}
impl Heights {
    pub fn invalidate(&mut self) {
        *self = Self::default();
    }
    // Prepending shifts all indices. Carry just the anchor measurement so
    // a deep offset stays in that message without reindexing the whole chat.
    pub fn prepend(&mut self, rows: usize, anchor: Option<usize>) {
        let old = std::mem::take(self);
        if let Some(index) = anchor
            && let Some(&extra) = old.measured.get(&index)
        {
            self.width = old.width;
            self.count = old.count + rows;
            self.measure(index + rows, BASE + extra);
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
        for (row, extra) in old.measured {
            if let Some(index) = row.checked_sub(rows) {
                self.measure(index, BASE + extra);
            }
        }
    }
    pub fn prepare(&mut self, width: f32, n: usize) {
        let width = width.round() as u32;
        if self.width != width || n < self.count {
            self.invalidate();
            self.width = width;
        }
        self.count = n;
    }
    pub fn measure(&mut self, row: usize, height: f32) -> bool {
        if row >= self.count || !height.is_finite() {
            return false;
        }
        let extra = (height.ceil() - BASE).max(0.);
        let old = self.measured.get(&row).copied().unwrap_or_default();
        if extra == old {
            return false;
        }
        if extra == 0. {
            self.measured.remove(&row);
        } else {
            self.measured.insert(row, extra);
        }
        let mut i = row + 1;
        while i <= self.count.max(1 << 20) {
            *self.correction.entry(i).or_default() += extra - old;
            i += i & i.wrapping_neg();
        }
        true
    }
    pub fn top(&self, idx: usize) -> f32 {
        let mut i = idx.min(self.count);
        let mut total = BASE * (i as f32);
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
    fn large_history_reflows_only_measured_rows() {
        let mut h = Heights::default();
        h.prepare(423., 100_000);
        assert_eq!(h.row(4_799_999.), 99_999);
        assert!(h.measure(0, 100.));
        assert!(h.measure(33_333, 248.));
        assert_eq!(h.top(100_000), 4_800_252.);
        assert_eq!(h.row(h.top(33_333) + 247.), 33_333);
        assert_eq!(h.row(h.top(33_334)), 33_334);
        assert!(h.measure(0, 48.));
        h.prepare(423., 100_001);
        assert_eq!(h.top(100_001), 4_800_248.);
        assert!(h.correction.len() < 45);
        h.prepare(500., 100_001);
        assert_eq!(h.top(100_001), 4_800_048.);
        assert!(h.correction.is_empty());
    }
}
