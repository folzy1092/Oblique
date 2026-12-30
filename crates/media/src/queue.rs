// SPDX-License-Identifier: GPL-3.0-or-later
use std::{collections::VecDeque, path::PathBuf, sync::Arc};

use crate::{Failure, input};

pub(crate) const LIMIT: usize = 128;
pub(crate) type Id = u64;

#[derive(Clone)]
pub(crate) struct Item {
    pub id: Id,
    pub path: PathBuf,
    pub name: String,
    // Search only the visible filename, never parent directories. Compute
    // this once when adding the item, not on every playback repaint.
    search_name: String,
}

#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Repeat {
    #[default]
    Off,
    All,
    One,
}

#[derive(Default, Clone)]
pub(crate) struct Queue {
    // The UI only clones the Arc for the snapshot, even with long filenames.
    pub items: Arc<Vec<Item>>,
    pub current: Option<Id>,
    pub repeat: Repeat,
    pub shuffle: bool,
    history: VecDeque<Id>,
    unplayed: Vec<Id>,
    next_id: Id,
}

impl Queue {
    pub fn add(&mut self, paths: Vec<PathBuf>) -> Result<(), Failure> {
        if paths.len() > LIMIT - self.items.len() {
            return Err(Failure::QueueFull);
        }
        // Validate the whole picker batch before changing the queue.
        for path in &paths {
            input::validate(path, input::AUDIO)?;
        }
        // Keep the advertised next track (including an explicit choice or
        // forward step after Previous) at the tail through an entire import.
        // With no pending choice, shuffle the whole new batch normally.
        let keep_next = usize::from(self.shuffle && !self.unplayed.is_empty());
        for path in paths {
            self.next_id += 1;
            let id = self.next_id;
            let name = input::label(&path.file_name().unwrap_or_default().to_string_lossy());
            Arc::make_mut(&mut self.items).push(Item {
                id,
                path,
                search_name: name.to_lowercase(),
                name,
            });
            if self.current.is_none() {
                self.current = Some(id);
            } else if self.shuffle {
                let slot = fastrand::usize(..=self.unplayed.len() - keep_next);
                self.unplayed.insert(slot, id);
            }
        }
        Ok(())
    }

    fn index(&self, id: Id) -> Option<usize> {
        self.items.iter().position(|i| i.id == id)
    }

    pub fn selected(&self) -> Option<&Item> {
        self.items.iter().find(|i| Some(i.id) == self.current)
    }

    /// None keeps the unfiltered list virtualized without a per-frame scan.
    pub fn matching_indices(&self, query: &str) -> Option<Vec<usize>> {
        let query = query.trim();
        if query.is_empty() {
            return None;
        }
        let query = query.to_lowercase();
        Some(
            self.items
                .iter()
                .enumerate()
                .filter_map(|(i, item)| item.search_name.contains(&query).then_some(i))
                .collect(),
        )
    }

    /// Change the order without selecting a track or interrupting playback.
    /// In shuffle mode the next choice comes from the end of unplayed.
    pub fn play_next(&mut self, id: Id) {
        let Some(current) = self.current.and_then(|id| self.index(id)) else {
            return;
        };
        let Some(from) = self.index(id) else { return };
        if from == current {
            return;
        }
        if from < current {
            Arc::make_mut(&mut self.items)[from..=current].rotate_left(1);
        } else if from > current + 1 {
            Arc::make_mut(&mut self.items)[current + 1..=from].rotate_right(1);
        }
        if self.shuffle {
            self.unplayed.retain(|&other| other != id);
            self.unplayed.push(id);
        }
    }

    // Both rows are identified by their stable IDs, including when a filter
    // puts them next to each other on screen but far apart in the queue.
    pub fn swap(&mut self, id: Id, neighbor: Id) {
        if id != neighbor
            && let Some(from) = self.index(id)
            && let Some(to) = self.index(neighbor)
        {
            Arc::make_mut(&mut self.items).swap(from, to);
        }
    }

    pub fn remove(&mut self, id: Id) {
        let Some(index) = self.index(id) else { return };
        Arc::make_mut(&mut self.items).remove(index);
        self.history.retain(|&i| i != id);
        self.unplayed.retain(|&i| i != id);
        if self.current == Some(id) {
            self.current = self.items.get(index).or(self.items.last()).map(|i| i.id);
            self.unplayed.retain(|&i| Some(i) != self.current);
        }
    }

    fn refill(&mut self) {
        self.unplayed = self
            .items
            .iter()
            .map(|i| i.id)
            .filter(|&id| Some(id) != self.current)
            .collect();
        fastrand::shuffle(&mut self.unplayed);
    }

    pub fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
        if self.shuffle {
            self.refill();
        } else {
            self.unplayed.clear();
        }
    }

    pub fn cycle(&mut self) {
        self.repeat = match self.repeat {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }

    pub fn select(&mut self, id: Id) -> bool {
        if self.index(id).is_none() {
            return false;
        }
        if let Some(previous) = self.current
            && previous != id
        {
            if self.history.len() >= LIMIT {
                self.history.pop_front();
            }
            self.history.push_back(previous);
        }
        self.current = Some(id);
        self.unplayed.retain(|&i| i != id);
        true
    }

    pub fn can_advance(&self) -> bool {
        if self.items.len() < 2 {
            return false;
        }
        self.repeat == Repeat::All
            || if self.shuffle {
                !self.unplayed.is_empty()
            } else {
                self.items.last().map(|item| item.id) != self.current
            }
    }

    /// The next manual skip. A new shuffle round is drawn only on advance.
    pub fn up_next(&self) -> Option<Id> {
        if !self.can_advance() {
            return None;
        }
        if self.shuffle {
            self.unplayed.last().copied()
        } else {
            let current = self.index(self.current?)?;
            Some(self.items[(current + 1) % self.items.len()].id)
        }
    }

    pub fn advance(&mut self, natural_end: bool) -> bool {
        if natural_end
            && (self.repeat == Repeat::One || (self.repeat == Repeat::All && self.items.len() == 1))
        {
            return self.current.is_some();
        }
        if self.shuffle && self.unplayed.is_empty() && self.can_advance() {
            self.refill();
        }
        self.up_next().is_some_and(|id| self.select(id))
    }

    pub fn can_previous(&self) -> bool {
        !self.history.is_empty()
            || (!self.shuffle
                && self.items.len() > 1
                && (self.repeat == Repeat::All
                    || self.items.first().map(|item| item.id) != self.current))
    }

    pub fn previous(&mut self) -> bool {
        if !self.can_previous() {
            return false;
        }
        if let Some(previous) = self.history.pop_back() {
            if self.shuffle
                && let Some(id) = self.current
            {
                self.unplayed.retain(|&i| i != previous && i != id);
                self.unplayed.push(id);
            }
            self.current = Some(previous);
        } else if let Some(index) = self.current.and_then(|id| self.index(id)) {
            self.current = Some(self.items[(index + self.items.len() - 1) % self.items.len()].id);
        }
        true
    }
}
