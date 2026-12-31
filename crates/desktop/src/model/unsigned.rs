// SPDX-License-Identifier: GPL-3.0-or-later
//! A channel can stop showing who writes its posts. MawGram asks the channel in
//! every frame (Message::hasFromPhoto, displayFrom), and here the rows know it.
use super::*;
use oblique_telegram::{Brief, Portrait, Who};

impl Model {
    pub(super) fn hide_authors(&mut self, channel: PeerId, author: &Author) {
        if let Some(&index) = self.indices.get(&channel) {
            self.dialogs[index].head.who = Who::Nobody;
        }
        if let Some(t) = self.timelines.get_mut(&channel) {
            t.hide_authors(author);
        }
        self.global_search.hide_authors(channel);
        self.folders.plan.unsigned(channel, author);
    }
}

impl Timeline {
    fn hide_authors(&mut self, channel: &Author) {
        let mut changed = false;
        let copies = self.results.iter_mut().chain(&mut self.search.neighbors);
        for row in self.rows.iter_mut().chain(copies) {
            changed |= hide_author(row, channel);
        }
        self.hide_answered(channel);
        if changed {
            // The names have had a height.
            self.settled = None;
            self.shared_revision = self.shared_revision.wrapping_add(1);
        }
    }
}

/// What the worker says about a post of a channel without profiles.
pub(super) fn hide_author(row: &mut Message, channel: &Author) -> bool {
    let old = &row.byline;
    // A line of the service names people itself.
    if old.speaker.is_none() {
        return false;
    }
    // Also above a copy stands whoever has posted it here. The header below
    // says whose words they are.
    let new = Byline {
        group: 0,
        portrait: Portrait::None,
        brief: Brief::Nobody,
        author: Some(channel.clone()),
        speaker: Some(channel.clone()),
        ..old.clone()
    };
    let changed = new != *old;
    row.byline = new;
    changed
}

#[cfg(test)]
mod tests;
