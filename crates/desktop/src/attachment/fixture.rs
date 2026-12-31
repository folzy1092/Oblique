// SPDX-License-Identifier: GPL-3.0-or-later
//! A small synthetic landscape. No clipboard, local files, contacts or network.
use crate::model::Model;
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use oblique_telegram::{Document, Event, PeerId, TextKind};
use std::sync::{LazyLock, Weak};
use zeroize::Zeroizing;

pub(super) static PNG: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let mut rgb = Vec::new();
    for y in 0i32..180 {
        for x in 0i32..320 {
            let pixel = if y > 141 {
                [39, 93, 136]
            } else if y > 65 + (x - 85).abs() / 2 {
                [39, 58, 110]
            } else if y > 45 + (x - 283).abs() / 2 {
                [113, 88, 147]
            } else if (x - 211).pow(2) + (y - 61).pow(2) < 30 * 30 {
                [255, 242, 174]
            } else {
                [249, 121 + (y / 2) as u8, 123]
            };
            rgb.extend_from_slice(&pixel);
        }
    }
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&rgb, 320, 180, ExtendedColorType::Rgb8)
        .expect("fixed synthetic image");
    png
});

pub(crate) fn install(m: &mut Model, peer: PeerId) {
    if let Some(t) = m.timelines.get_mut(&peer)
        && let Some(row) = t.rows.iter_mut().rev().find(|r| !r.outgoing)
    {
        row.document = Some(Document::lab_png(peer, row.id, PNG.len()));
        row.text_kind = TextKind::Other;
    }
}

/// A file which stays on its way until the answer is dropped.
#[cfg(test)]
pub(crate) fn write(m: &mut Model, peer: PeerId) -> impl Sized + use<> {
    let row = m.timelines[&peer]
        .rows
        .iter()
        .find(|r| r.document.is_some());
    let document = row.and_then(|r| r.document.clone()).unwrap();
    let (answer, rx) = std::sync::mpsc::sync_channel(1);
    m.save_document = Some(super::Save::new(m, document, super::Stage::Saving(rx)));
    answer
}

pub(crate) fn deliver(m: &mut Model, document: &Document, ticket: &Weak<()>) {
    if m.offline_fixture && ticket.strong_count() > 0 {
        m.ingest(
            m.scope,
            Event::Downloaded {
                document: document.clone(),
                ticket: ticket.clone(),
                bytes: Zeroizing::new(PNG.clone()),
            },
        );
    }
}
