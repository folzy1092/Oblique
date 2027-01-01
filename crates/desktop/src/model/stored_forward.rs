// SPDX-License-Identifier: GPL-3.0-or-later
//! The lines of forwards which Telegram has not confirmed yet
//! (OB-FORWARD-01). They stand among the waiting texts of the target chat.
use super::{Model, Pending};
use crate::chats::forward::{EARLIER_WAITING, PAUSED, WAITING, stored, unheard};
use oblique_telegram::{ForwardOutcome, PeerId, SendOptions};

pub struct StoredForward {
    /// So many messages have no receipt yet.
    pub left: usize,
    /// Of the last attempt.
    pub outcome: ForwardOutcome,
    /// The worker is busy with it, and only its first answer counts.
    pub under_way: bool,
    /// An attempt may have arrived. No later refusal says anything about it.
    pub doubt: bool,
}

impl StoredForward {
    /// The connection has gone, and with it the answer.
    pub(super) fn interrupt(&mut self) {
        if std::mem::take(&mut self.under_way) {
            (self.outcome, self.doubt) = (ForwardOutcome::Unknown, true);
        }
    }
}

impl Model {
    pub(super) fn forward_pending(
        &mut self,
        request: Option<u64>,
        peer: PeerId,
        random_id: i64,
        left: usize,
        options: SendOptions,
    ) {
        if let Some(request) = request {
            stored(self, request);
        }
        // After a repaired connection the line is still here.
        if let Some(known) = self.pending.iter_mut().find(|p| p.id == random_id) {
            if let Some(forward) = &mut known.forward {
                forward.left = left;
            }
            return;
        }
        let forward = StoredForward {
            left,
            outcome: ForwardOutcome::Unknown,
            under_way: request.is_some(),
            // Nobody has kept how an earlier start of the program has ended.
            doubt: request.is_none(),
        };
        self.pending.push(Pending {
            options,
            request,
            peer,
            id: random_id,
            text: String::new(),
            reply_to: None,
            forward: Some(forward),
        });
        self.want_chat(peer, None);
    }

    pub(super) fn forward_line(
        &mut self,
        random_id: i64,
        left: Option<usize>,
        outcome: ForwardOutcome,
    ) {
        let Some(index) = self.pending.iter().position(|p| p.id == random_id) else {
            return;
        };
        let Some(forward) = &mut self.pending[index].forward else {
            return;
        };
        let known = left.is_some() || forward.under_way;
        forward.doubt |=
            known && matches!(outcome, ForwardOutcome::Unknown | ForwardOutcome::Known);
        match left {
            Some(0) => {
                self.pending.remove(index);
                self.forward_settled();
            }
            Some(left) => (forward.left, forward.outcome) = (left, outcome),
            None if std::mem::take(&mut forward.under_way) => forward.outcome = outcome,
            None => (),
        }
    }

    fn forwards_wait(&self) -> bool {
        self.pending.iter().any(|p| p.forward.is_some())
    }

    /// The warning points to a line, so it goes with the last one.
    pub(super) fn forward_settled(&mut self) {
        if !self.forwards_wait() {
            self.drop_advice(WAITING);
            self.drop_advice(EARLIER_WAITING);
            self.drop_notice(PAUSED);
        }
    }

    /// The worker tells all lines before it answers anything. Each of them can
    /// only be reached in its chat, which this page need not have brought.
    pub(super) fn forwards_told(&mut self) {
        if !self.forwards_wait() {
            unheard(self);
        }
        let lines = self.pending.iter().filter(|p| p.forward.is_some());
        for peer in lines.map(|p| p.peer).collect::<Vec<_>>() {
            self.want_chat(peer, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chats::forward::UNCERTAIN;
    use crate::model::fixture;
    use oblique_telegram::{AccountId, Auth, Event, Failure, ForwardStop, Scope};

    const FRIEND: PeerId = PeerId(2);
    const FAILED: ForwardOutcome = ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Offline));

    fn model(lines: &[(Option<u64>, i64)]) -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(2),
            generation: 3,
        });
        fixture::load(&mut m, 3, 10);
        for &(request, id) in lines {
            pending(&mut m, request, id, 3);
        }
        m
    }

    fn pending(m: &mut Model, request: Option<u64>, random_id: i64, left: usize) {
        let event = Event::ForwardPending {
            request,
            peer: FRIEND,
            random_id,
            left,
            options: Default::default(),
        };
        m.ingest(m.scope, event);
    }

    fn told(m: &mut Model, random_id: i64, left: Option<usize>, outcome: ForwardOutcome) {
        let event = Event::ForwardLine {
            random_id,
            left,
            outcome,
        };
        m.ingest(m.scope, event);
    }

    fn lines(m: &Model) -> Vec<(i64, usize, ForwardOutcome, bool)> {
        let line = |p: &Pending| {
            let f = p.forward.as_ref()?;
            assert!(p.peer == FRIEND && p.text.is_empty());
            Some((p.id, f.left, f.outcome, f.under_way))
        };
        m.pending.iter().filter_map(line).collect()
    }

    #[test]
    fn a_line_shows_what_is_left_and_goes_with_the_last_receipt() {
        use ForwardOutcome::{Sent, Unknown};
        let mut m = model(&[(Some(4), 7), (None, 8)]);
        assert_eq!(lines(&m), [(7, 3, Unknown, true), (8, 3, Unknown, false)]);
        told(&mut m, 7, Some(2), Unknown);
        told(&mut m, 7, None, Unknown);
        // What comes after the answer belongs to the connection.
        told(&mut m, 7, None, FAILED);
        assert_eq!(lines(&m), [(7, 2, Unknown, false), (8, 3, Unknown, false)]);
        // The record of the worker knows better after a repair.
        pending(&mut m, None, 7, 1);
        assert_eq!(lines(&m), [(7, 1, Unknown, false), (8, 3, Unknown, false)]);
        m.warn(WAITING);
        told(&mut m, 7, Some(0), Sent);
        assert_eq!(lines(&m), [(8, 3, Unknown, false)]);
        assert_eq!(m.notice.as_deref(), Some(WAITING));
        told(&mut m, 8, Some(0), Sent);
        assert!(m.pending.is_empty() && m.notice.is_none());
        told(&mut m, 8, Some(0), Sent);

        // The person can take the last one away as well.
        pending(&mut m, None, 9, 1);
        m.warn(WAITING);
        m.ingest(m.scope, Event::Aborted(9));
        assert!(m.pending.is_empty() && m.notice.is_none());
    }

    #[test]
    fn no_notice_points_to_a_line_which_is_not_there() {
        // Telegram wants a pause, and the line goes later in one way or another.
        for gone in [
            Event::ForwardLine {
                random_id: 7,
                left: Some(0),
                outcome: ForwardOutcome::Sent,
            },
            Event::Aborted(7),
        ] {
            let mut m = model(&[(Some(4), 7)]);
            m.warn(format!("Нужно подождать 30 с. {PAUSED}"));
            m.warn(format!("{EARLIER_WAITING} {}", m.notice.clone().unwrap()));
            m.ingest(m.scope, gone);
            assert_eq!(m.notice, None);
        }
        // The program has started again and only remembers the notice.
        for line in [None, Some((None, 7))] {
            let mut m = model(line.as_slice());
            m.warn(WAITING);
            let page = Event::Dialogs {
                archived: false,
                dialogs: vec![],
                more: false,
            };
            m.ingest(m.scope, page);
            let expected = if line.is_some() { WAITING } else { UNCERTAIN };
            assert_eq!(m.notice.as_deref(), Some(expected));
        }
    }

    #[test]
    fn a_refusal_leaves_the_doubt_about_an_earlier_attempt() {
        use ForwardOutcome::{Known, Unknown, Waits};
        let doubt = |m: &Model| m.pending[0].forward.as_ref().unwrap().doubt;
        let retry = |m: &mut Model| m.pending[0].forward.as_mut().unwrap().under_way = true;
        // Telegram has not taken the first attempt at all.
        let mut m = model(&[(Some(4), 7)]);
        told(&mut m, 7, None, Waits(30));
        assert!(!doubt(&m));
        retry(&mut m);
        told(&mut m, 7, None, FAILED);
        assert!(!doubt(&m));
        // What comes after the answer belongs to the connection.
        told(&mut m, 7, None, Unknown);
        assert!(!doubt(&m) && lines(&m)[0].2 == FAILED);
        for outcome in [Unknown, Known] {
            let mut m = model(&[(Some(4), 7)]);
            told(&mut m, 7, None, outcome);
            retry(&mut m);
            told(&mut m, 7, None, FAILED);
            assert!(doubt(&m));
        }
        // Only a part has arrived.
        let mut m = model(&[(Some(4), 7)]);
        told(&mut m, 7, Some(1), Unknown);
        assert!(doubt(&m));
        // From an earlier start of the program.
        assert!(doubt(&model(&[(None, 7)])));
        // The answer to a repetition is lost with the connection.
        let mut m = model(&[(Some(4), 7)]);
        told(&mut m, 7, None, Waits(30));
        retry(&mut m);
        m.ingest(m.scope, Event::Repairing);
        assert!(doubt(&m) && lines(&m) == [(7, 3, Unknown, false)]);
    }

    #[test]
    fn a_receipt_after_a_break_settles_the_line_in_any_state() {
        for event in [Event::Repairing, Event::Auth(Auth::Offline)] {
            let mut m = model(&[(Some(4), 7)]);
            let held = matches!(event, Event::Repairing);
            m.ingest(m.scope, event);
            let kept = [(7, 3, ForwardOutcome::Unknown, false)];
            assert_eq!(lines(&m), kept[..usize::from(held)]);
            told(&mut m, 7, None, FAILED);
            assert_eq!(lines(&m), kept[..usize::from(held)]);
            told(&mut m, 7, Some(0), ForwardOutcome::Sent);
            assert!(m.pending.is_empty());
        }
    }

    #[test]
    fn a_text_is_no_forward() {
        let mut m = model(&[]);
        let text = Event::Pending {
            options: Default::default(),
            request: None,
            peer: FRIEND,
            random_id: 7,
            text: "Текст".into(),
            reply_to: None,
        };
        m.ingest(m.scope, text);
        pending(&mut m, None, 7, 2);
        told(&mut m, 7, Some(0), ForwardOutcome::Sent);
        assert!(m.pending.len() == 1 && m.pending[0].forward.is_none());
    }
}
