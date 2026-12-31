// SPDX-License-Identifier: GPL-3.0-or-later
//! The photographs of people, groups and channels in the place of the letters.
//! First the blurred preview which the worker names, then the picture itself.
use super::photo::{Loads, Previews};
use crate::{model::Model, streamer::Hide, theme::Palette};
use eframe::egui::{Pos2, TextureHandle, Ui, Vec2};
use oblique_telegram::{MessageId, PeerId, Picture};
use std::{collections::HashMap, sync::Arc};

/// Large groups bring many strangers.
const LIMIT: usize = 8192;

#[derive(Default)]
pub(crate) struct Faces(HashMap<PeerId, Arc<Picture>>);

impl Faces {
    /// Beyond the limit only those stay which a list can show.
    pub fn told(
        &mut self,
        news: Vec<(PeerId, Option<Arc<Picture>>)>,
        listed: impl Fn(PeerId) -> bool,
    ) {
        for (peer, face) in news {
            match face {
                Some(face) => self.0.insert(peer, face),
                None => self.0.remove(&peer),
            };
        }
        if self.0.len() > LIMIT {
            self.0.retain(|peer, _| listed(*peer));
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// The parts of the model which are needed for one of them.
pub(crate) struct Album<'a> {
    faces: &'a Faces,
    loads: &'a mut Loads,
    previews: &'a mut Previews,
    pub p: Palette,
}

impl<'a> Album<'a> {
    pub fn new(
        faces: &'a Faces,
        loads: &'a mut Loads,
        previews: &'a mut Previews,
        p: Palette,
    ) -> Self {
        Self {
            faces,
            loads,
            previews,
            p,
        }
    }

    pub fn of(m: &'a mut Model, p: Palette) -> Self {
        Self::new(&m.faces, &mut m.loads, &mut m.previews, p)
    }

    /// With letters for a peer without a photograph.
    pub fn avatar(
        &mut self,
        ui: &Ui,
        (center, radius): (Pos2, f32),
        (peer, name): (PeerId, &str),
        hide: Hide,
    ) {
        let p = self.p;
        if hide.avatar {
            if let Some(face) = self.faces.0.get(&peer) {
                self.loads.hide(face);
            }
            return crate::streamer::avatar(ui, center, radius, p);
        }
        // The letter would tell the first one of a hidden name.
        let title = if hide.name { "" } else { name };
        match self.texture(ui, peer, radius) {
            Some(face) => {
                let corners = p.avatar_corners;
                crate::avatar::picture(ui, (center, radius), p.shape, corners, p.rotation, face);
            }
            None => super::avatar(ui, center, radius, peer, title, p),
        }
    }

    fn texture(&mut self, ui: &Ui, peer: PeerId, radius: f32) -> Option<&TextureHandle> {
        let face = self.faces.0.get(&peer)?;
        // No message shows it.
        let row = (peer, MessageId(0));
        let (sharp, _) = self
            .loads
            .draw(ui.ctx(), row, face, Vec2::splat(2. * radius));
        match sharp {
            Some(sharp) => Some(sharp),
            None => self.previews.get(ui.ctx(), face),
        }
    }
}

#[cfg(all(test, feature = "lab"))]
mod tests;
