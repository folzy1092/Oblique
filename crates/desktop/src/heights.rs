//! Sparse page index for the chat timeline. Measuring one distant window
//! never allocates the intervening history or visits its messages.
pub const TOP: f32 = 6.;
pub const BOTTOM: f32 = 2.;
pub const BODY: f32 = 38.;
const BASE: f32 = BODY + TOP + BOTTOM;
const BLOCK: usize = u64::BITS as usize;
const WORDS: usize = 16;
const PAGE: usize = BLOCK * WORDS;

#[derive(Default)]
pub struct Heights {
    width: u32,
    count: usize,
    pages: Vec<Page>,
}

// A bit is sufficient for a joined single-line message. Other nonstandard
// heights (e.g. date headers) are rare and sorted within each page.
#[derive(Default)]
struct Page {
    start: usize,
    joined: [u64; WORDS],
    // Inclusive population count through each word, at most PAGE.
    counts: [u16; WORDS],
    custom: Changes,
    // Fenwick sum over *allocated pages*, independent of logical row count.
    // Convert to the UI's f32 only after combining the complete offset.
    // Large histories otherwise accumulate rounding on every row update.
    tree: f64,
}
struct Change {
    at: u16,
    delta: f32,
    through: f64,
}

// A sorted list is compact for the usual isolated day headers and wrapped
// messages. If over a quarter of a page has custom heights, its next vector
// growth would exceed a fixed table. Direct indexing also avoids shifting the
// entire list on every insertion when scrolling backwards through long posts.
const STEP: usize = 16;
struct Dense {
    values: [f32; PAGE],
    through: [f64; PAGE / STEP],
    used: usize,
}
enum Changes {
    Sparse(Vec<Change>),
    Dense(Box<Dense>),
}
impl Default for Changes {
    fn default() -> Self {
        Self::Sparse(Vec::new())
    }
}
impl Changes {
    fn is_empty(&self) -> bool {
        matches!(self, Self::Sparse(list) if list.is_empty())
    }

    fn extra(&self, at: usize) -> f32 {
        match self {
            Self::Sparse(list) => list
                .binary_search_by_key(&(at as u16), |c| c.at)
                .map_or(0., |i| list[i].delta),
            Self::Dense(d) => d.values[at],
        }
    }

    fn prefix(&self, at: usize) -> f64 {
        match self {
            Self::Sparse(list) => {
                let n = list.partition_point(|c| usize::from(c.at) < at);
                if n == 0 { 0. } else { list[n - 1].through }
            }
            Self::Dense(d) => {
                let group = at / STEP;
                let before = if group == 0 { 0. } else { d.through[group - 1] };
                before
                    + d.values[group * STEP..at]
                        .iter()
                        .copied()
                        .map(f64::from)
                        .sum::<f64>()
            }
        }
    }

    fn visit(&self, mut emit: impl FnMut(usize, f32)) {
        match self {
            Self::Sparse(list) => {
                for c in list {
                    emit(usize::from(c.at), c.delta);
                }
            }
            Self::Dense(d) => {
                for (i, &v) in d.values.iter().enumerate() {
                    if v != 0. {
                        emit(i, v);
                    }
                }
            }
        }
    }

    fn replace(&mut self, at: u16, from: f32, to: f32) {
        if let Self::Sparse(list) = self
            && list.len() == PAGE / 4
            && from == 0.
        {
            let mut d = Box::new(Dense {
                values: [0.; PAGE],
                through: [0.; PAGE / STEP],
                used: list.len(),
            });
            for c in list {
                d.values[usize::from(c.at)] = c.delta;
            }
            let mut sum = 0.;
            for (chunk, total) in d.values.as_chunks::<STEP>().0.iter().zip(&mut d.through) {
                for &v in chunk {
                    sum += f64::from(v);
                }
                *total = sum;
            }
            *self = Self::Dense(d);
        }
        let change = f64::from(to) - f64::from(from);
        match self {
            Self::Sparse(list) => {
                let i = list.partition_point(|c| c.at < at);
                if to == 0. {
                    list.remove(i);
                } else if from == 0. {
                    let through = if i == 0 { 0. } else { list[i - 1].through };
                    list.insert(
                        i,
                        Change {
                            at,
                            delta: to,
                            through,
                        },
                    );
                } else {
                    list[i].delta = to;
                }
                for c in &mut list[i..] {
                    c.through += change;
                }
            }
            Self::Dense(d) => {
                let i = usize::from(at);
                d.values[i] = to;
                d.used += usize::from(from == 0.);
                d.used -= usize::from(to == 0.);
                for total in &mut d.through[i / STEP..] {
                    *total += change;
                }
                // Hysteresis prevents oscillation around the promotion boundary.
                if d.used <= PAGE / 8 {
                    let mut list = Vec::with_capacity(d.used);
                    let mut through = 0.;
                    self.visit(|i, delta| {
                        through += f64::from(delta);
                        list.push(Change {
                            at: i as u16,
                            delta,
                            through,
                        });
                    });
                    *self = Self::Sparse(list);
                }
            }
        }
    }
}

impl Page {
    fn extra(&self, row: usize) -> f32 {
        let at = row % PAGE;
        if self.joined[at / BLOCK] & (1 << (at % BLOCK)) != 0 {
            return -TOP;
        }
        self.custom.extra(at)
    }
    fn prefix(&self, at: usize) -> f64 {
        let word = at / BLOCK;
        let whole = if word == 0 { 0 } else { self.counts[word - 1] };
        let mask = (1u64 << (at % BLOCK)) - 1;
        let joined = whole + (self.joined[word] & mask).count_ones() as u16;
        self.custom.prefix(at) - f64::from(TOP) * f64::from(joined)
    }
    fn total(&self) -> f64 {
        self.custom.prefix(PAGE) - f64::from(TOP) * f64::from(self.counts[WORDS - 1])
    }
    fn replace(&mut self, row: usize, old: f32, new: f32) {
        let at = (row % PAGE) as u16;
        if old == -TOP || new == -TOP {
            let word = usize::from(at) / BLOCK;
            self.joined[word] ^= 1 << (usize::from(at) % BLOCK);
            for n in &mut self.counts[word..] {
                if new == -TOP {
                    *n += 1;
                } else {
                    *n -= 1;
                }
            }
        }
        let custom = |v| if v == -TOP { 0. } else { v };
        let (from, to) = (custom(old), custom(new));
        if from == to {
            return;
        }
        self.custom.replace(at, from, to);
    }
}

impl Heights {
    pub fn invalidate(&mut self) {
        *self = Self::default();
    }
    pub fn reindex(&mut self, count: usize, anchor: Option<(usize, usize)>) {
        let old = std::mem::take(self);
        if let Some((before, after)) = anchor {
            self.width = old.width;
            self.count = count;
            if let Ok(i) = old.locate(before) {
                self.measure(after, BASE + old.pages[i].extra(before));
            }
        }
    }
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
        let skip = rows / BLOCK;
        let shift = rows % BLOCK;
        for page in old.pages {
            if page.start.saturating_add(PAGE) <= rows {
                continue;
            }
            // Split at most two destination words per surviving word.
            for (j, bits) in page.joined.into_iter().enumerate() {
                if bits != 0
                    && let Some(dst) = (page.start / BLOCK + j).checked_sub(skip)
                {
                    self.merge_word(dst, bits >> shift);
                    if shift != 0 && dst != 0 {
                        self.merge_word(dst - 1, bits << (BLOCK - shift));
                    }
                }
            }
            page.custom.visit(|position, delta| {
                if let Some(index) = (page.start + position).checked_sub(rows) {
                    self.measure(index, BASE + delta);
                }
            });
        }
        self.rebuild();
    }

    // Rebase only. Fragments originate from disjoint source rows. Defer
    // rebuilding the page sums until all fragments have been placed.
    fn merge_word(&mut self, word: usize, bits: u64) {
        if bits == 0 {
            return;
        }
        let row = word * BLOCK;
        let i = self.locate(row).unwrap_or_else(|i| {
            self.insert(i, row);
            i
        });
        let page = &mut self.pages[i];
        let offset = word % WORDS;
        page.joined[offset] |= bits;
        for n in &mut page.counts[offset..] {
            *n += bits.count_ones() as u16;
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
    fn locate(&self, row: usize) -> Result<usize, usize> {
        let start = row / PAGE * PAGE;
        // Most scrolls cover one contiguous span. Even a single measurement
        // at the end of a long chat only creates the page it needs.
        if let Some(first) = self.pages.first() {
            if start < first.start {
                return Err(0);
            }
            let i = (start - first.start) / PAGE;
            if self.pages.get(i).is_some_and(|p| p.start == start) {
                return Ok(i);
            }
        }
        self.pages.binary_search_by_key(&start, |p| p.start)
    }
    fn prefix(&self, mut n: usize) -> f64 {
        let mut total = 0.;
        while n != 0 {
            total += self.pages[n - 1].tree;
            n &= n - 1;
        }
        total
    }
    fn insert(&mut self, i: usize, row: usize) {
        let mut page = Page {
            start: row / PAGE * PAGE,
            ..Page::default()
        };
        // Many inactive chats only retain the last 50 rows.
        if self.pages.len() == self.pages.capacity() && self.pages.len() < 4 {
            self.pages.reserve_exact(1);
        }
        if i == self.pages.len() {
            page.tree = self.prefix(i) - self.prefix(i & (i + 1));
            self.pages.push(page);
            return;
        }
        self.pages.insert(i, page);
        // A deep jump may introduce a previously missing page. Only the
        // page index has changed, so rebuild it from cached page totals.
        self.rebuild();
    }
    fn rebuild(&mut self) {
        for p in &mut self.pages {
            p.tree = p.total();
        }
        for i in 0..self.pages.len() {
            let delta = self.pages[i].tree;
            if let Some(next) = self.pages.get_mut(i | (i + 1)) {
                next.tree += delta;
            }
        }
    }
    pub fn measure(&mut self, row: usize, height: f32) -> bool {
        if row >= self.count || !height.is_finite() {
            return false;
        }
        let extra = height.ceil().max(BODY + BOTTOM) - BASE;
        let (i, old) = match self.locate(row) {
            Ok(i) => (i, self.pages[i].extra(row)),
            Err(_) if extra == 0. => return false,
            Err(i) => {
                self.insert(i, row);
                (i, 0.)
            }
        };
        if extra == old {
            return false;
        }
        let page = &mut self.pages[i];
        page.replace(row, old, extra);
        if page.custom.is_empty() && page.counts[WORDS - 1] == 0 {
            self.pages.remove(i);
            self.rebuild();
        } else {
            let mut j = i;
            while j < self.pages.len() {
                self.pages[j].tree += f64::from(extra) - f64::from(old);
                j |= j + 1;
            }
        }
        true
    }
    pub fn top(&self, idx: usize) -> f32 {
        let row = idx.min(self.count);
        let extra = match self.locate(row) {
            Ok(i) => self.prefix(i) + self.pages[i].prefix(row % PAGE),
            Err(i) => self.prefix(i),
        };
        (f64::from(BASE) * row as f64 + extra) as f32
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
        assert_eq!(h.pages.len(), 4);
        assert!(
            h.pages
                .iter()
                .all(|p| p.custom.is_empty() && p.counts[WORDS - 1] == PAGE as u16)
        );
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
        assert!(h.pages.is_empty());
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
        assert!(h.pages.len() == 1);
        h.prepare(500., 100_001);
        assert_eq!(h.top(100_001), 4_600_046.);
        assert!(h.pages.is_empty());
    }

    #[test]
    fn growing_past_one_megarow_keeps_the_previous_tail_sparse() {
        let mut h = Heights::default();
        let n = (1 << 20) + 1;
        h.prepare(480., n);
        assert!(h.measure(n - 1, BASE + 128.));
        assert_eq!(h.top(n), n as f32 * BASE + 128.);
        assert!(!h.prepare(480., n + 1));
        assert_eq!(h.top(n + 1), (n + 1) as f32 * BASE + 128.);
        assert_eq!(h.pages.len(), 1);
        assert_eq!(h.pages.capacity(), 1);
        assert!(h.measure(n - 1, BASE));
        assert!(h.pages.is_empty());
    }

    #[test]
    fn sparse_jump_edits_and_unaligned_trim_agree_with_plain_row_heights() {
        let mut h = Heights::default();
        let mut expected = vec![BASE; 16 * PAGE + 3];
        h.prepare(320., expected.len());
        let check = |h: &Heights, expected: &[f32]| {
            let mut y = 0.;
            for (row, size) in expected.iter().enumerate() {
                assert_eq!(h.top(row), y);
                if row % 61 == 0 || *size != BASE {
                    assert_eq!(h.row(y), row);
                    assert_eq!(h.row(y + size - 0.5), row);
                }
                y += size;
            }
            assert_eq!(h.top(usize::MAX), y);
        };
        for page in [15, 2, 0, 7, 14, 3, 4, 8] {
            for offset in [1023, 0, 1, 999, 64, 63, 62, 32, 511] {
                let row = page * PAGE + offset;
                let sizes = [40., 96.5, 43., BASE, 40., 54., 42., 40.];
                for size in sizes.into_iter().take(1 + (row % sizes.len())) {
                    assert_eq!(h.measure(row, size), expected[row] != size.ceil());
                    expected[row] = size.ceil();
                    assert!(!h.measure(row, size));
                }
            }
            check(&h, &expected);
        }
        assert!(!h.measure(expected.len(), 42.));
        assert!(!h.measure(63, f32::NAN));
        for cut in [1, 63, 65, 500, 1024, 2303, 10_241] {
            h.discard_prefix(cut);
            expected.drain(..cut);
            check(&h, &expected);
        }
    }

    #[test]
    fn a_hundred_thousand_tall_rows_round_only_at_the_pixel_boundary() {
        let mut h = Heights::default();
        h.prepare(320., 100_000);
        for row in 0..100_000 {
            assert!(h.measure(row, 421.));
        }
        for row in (0..=100_000).step_by(125) {
            let y = (row * 421) as f32;
            assert_eq!(h.top(row), y);
            assert_eq!(h.row(y), row.min(99_999));
        }
    }

    #[test]
    fn a_short_row_after_tall_messages_still_has_a_positive_extent() {
        let mut h = Heights::default();
        h.prepare(430., 65_556);
        for row in 0..65_535 {
            h.measure(row, 303.);
        }
        h.measure(65_535, 40.);
        let y = h.top(65_535);
        assert_eq!(h.top(65_536) - y, 40.);
        assert_eq!(h.row(y), 65_535);
        assert_eq!(h.row(y + 40.), 65_536);
    }

    #[test]
    fn dense_pages_reflow_both_ways_across_joined_rows_and_sparse_trim() {
        let mut h = Heights::default();
        let mut expected = vec![BASE; 3 * PAGE];
        h.prepare(440., expected.len());
        let check = |h: &Heights, sizes: &[f32]| {
            let mut y = 0.;
            for (i, &height) in sizes.iter().enumerate() {
                assert_eq!(h.top(i), y);
                assert_eq!(h.row(y), i);
                assert_eq!(h.row(y + height - 0.5), i);
                y += height;
            }
            assert_eq!(h.top(sizes.len()), y);
        };
        for i in (0..expected.len()).rev() {
            let height = if i % 5 == 0 {
                40.
            } else {
                111. + (i % 19) as f32
            };
            assert!(h.measure(i, height));
            expected[i] = height;
        }
        assert!(
            h.pages
                .iter()
                .all(|p| matches!(p.custom, Changes::Dense(_)))
        );
        check(&h, &expected);
        h.discard_prefix(37);
        expected.drain(..37);
        check(&h, &expected);
        for (i, height) in expected.iter_mut().enumerate() {
            *height = if i % 9 == 0 {
                87.
            } else if i % 2 == 0 {
                40.
            } else {
                BASE
            };
            h.measure(i, *height);
        }
        assert!(
            h.pages
                .iter()
                .all(|p| matches!(p.custom, Changes::Sparse(_)))
        );
        check(&h, &expected);
        for i in 0..expected.len() {
            h.measure(i, BASE);
        }
        assert!(h.pages.is_empty());
    }
}
