//! Synthetic contract tests; no network, real messages or persistent files.
#[path = "../src/transfer_plan.rs"]
mod transfer_plan;
use transfer_plan::{Error, MAX_BYTES, Observation, Permission, Range, TransferPlan};

const CHUNK: u64 = 64 * 1024;
const REV: (i64, i32, i64, i32) = (100, 2, 300, 4);
const CHANGED: (i64, i32, i64, i32) = (100, 2, 300, 5);
type Revision = (i64, i32, i64, i32);

fn obs(size: u64) -> Observation<'static, Revision> {
    Observation {
        revision: &REV,
        size: Some(size),
        permission: Permission::OrdinaryAttachment,
    }
}
fn plan(size: u64) -> TransferPlan<Revision> {
    TransferPlan::new(obs(size)).unwrap()
}
fn next(p: &mut TransferPlan<Revision>, size: u64, sink: &[u8]) -> Range {
    p.next(obs(size), sink.len() as u64).unwrap().unwrap()
}
fn write(p: &mut TransferPlan<Revision>, r: &Range, size: u64, sink: &mut Vec<u8>, bytes: &[u8]) {
    p.accept(r, obs(size), sink.len() as u64, bytes, |offset, bytes| {
        assert_eq!(offset, sink.len() as u64);
        sink.extend_from_slice(bytes);
        Some(sink.len() as u64)
    })
    .unwrap();
}

#[test]
fn exact_sequential_ranges_and_tail() {
    for size in [1, CHUNK - 1, CHUNK, CHUNK + 1, MAX_BYTES - 1, MAX_BYTES] {
        let mut p = plan(size);
        let expected: Vec<_> = (0..size).map(|i| (i % 251) as u8).collect();
        let mut sink = Vec::new();
        let mut ranges = 0;
        while let Some(r) = p.next(obs(size), sink.len() as u64).unwrap() {
            assert_eq!(r.offset() % CHUNK, 0);
            assert_eq!(
                u64::from(r.limit()),
                if size <= CHUNK { MAX_BYTES } else { CHUNK }
            );
            assert_eq!(r.expected() as u64, (size - r.offset()).min(CHUNK));
            let start = r.offset() as usize;
            write(
                &mut p,
                &r,
                size,
                &mut sink,
                &expected[start..start + r.expected()],
            );
            ranges += 1;
        }
        assert_eq!(ranges, size.div_ceil(CHUNK));
        assert_eq!(sink, expected);
        assert_eq!(p.finish(obs(size), size), Ok(size));
        assert_eq!(p.finish(obs(size), size), Err(Error::Terminal));
        assert!(matches!(p.next(obs(size), size), Err(Error::Terminal)));
    }
}

#[test]
fn unknown_zero_or_oversized_is_rejected_before_io() {
    for size in [None, Some(0), Some(MAX_BYTES + 1), Some(u64::MAX)] {
        assert!(matches!(
            TransferPlan::new(Observation { size, ..obs(1) }),
            Err(Error::Size)
        ));
    }
}

#[test]
fn protected_expired_denied_and_unknown_never_admit() {
    for permission in [
        Permission::Denied,
        Permission::Protected,
        Permission::Expired,
        Permission::Unknown,
    ] {
        assert!(matches!(
            TransferPlan::new(Observation {
                permission,
                ..obs(1)
            }),
            Err(Error::Denied)
        ));
    }
    assert!(
        TransferPlan::new(Observation {
            permission: Permission::OwnFile,
            ..obs(1)
        })
        .is_ok()
    );
}

#[test]
fn incomplete_and_duplicate_request_never_release() {
    let mut p = plan(3);
    assert_eq!(p.finish(obs(3), 0), Err(Error::Incomplete));
    let r = next(&mut p, 3, &[]);
    assert!(matches!(p.next(obs(3), 0), Err(Error::Busy)));
    assert_eq!(p.finish(obs(3), 0), Err(Error::Incomplete));
    let mut sink = Vec::new();
    write(&mut p, &r, 3, &mut sink, &[1, 2, 3]);
    assert_eq!(
        p.accept(&r, obs(3), 3, &[1, 2, 3], |_, _| panic!("duplicate write")),
        Err(Error::Stale)
    );
    assert_eq!(sink, [1, 2, 3]);
}

#[test]
fn exact_prefix_resume_and_stale_reply_fence() {
    let size = CHUNK + 2;
    let mut p = plan(size);
    let mut sink = Vec::new();
    let first = next(&mut p, size, &sink);
    write(&mut p, &first, size, &mut sink, &vec![7; CHUNK as usize]);
    let lost = next(&mut p, size, &sink);
    p.pause(&lost).unwrap();
    assert_eq!(p.retained(), CHUNK);
    assert_eq!(p.finish(obs(size), CHUNK), Err(Error::Incomplete));
    assert!(matches!(p.next(obs(size), CHUNK), Err(Error::Busy)));
    assert_eq!(
        p.accept(&lost, obs(size), CHUNK, &[8, 9], |_, _| panic!(
            "stale write"
        )),
        Err(Error::Stale)
    );
    p.resume(obs(size), CHUNK).unwrap();
    let retry = next(&mut p, size, &sink);
    assert_eq!(retry.offset(), CHUNK);
    assert_eq!(
        p.accept(&lost, obs(size), CHUNK, &[8, 9], |_, _| panic!(
            "old response"
        )),
        Err(Error::Stale)
    );
    assert_eq!(p.pause(&lost), Err(Error::Stale));
    write(&mut p, &retry, size, &mut sink, &[8, 9]);
    assert_eq!(sink.len() as u64, size);
    assert_eq!(&sink[CHUNK as usize..], &[8, 9]);
    assert_eq!(p.finish(obs(size), size), Ok(size));
}

#[test]
fn request_from_a_different_plan_is_never_accepted() {
    let mut a = plan(2);
    let mut b = plan(2);
    let stale = next(&mut a, 2, &[]);
    let current = next(&mut b, 2, &[]);
    assert_eq!(
        b.accept(&stale, obs(2), 0, &[1, 2], |_, _| panic!("wrong plan")),
        Err(Error::Stale)
    );
    assert_eq!(b.pause(&stale), Err(Error::Stale));
    let mut sink = vec![];
    write(&mut b, &current, 2, &mut sink, &[3, 4]);
    assert_eq!(sink, [3, 4]);
    assert_eq!(b.finish(obs(2), 2), Ok(2));
}

#[test]
fn short_oversized_and_empty_replies_abort_without_writing() {
    for n in [0, CHUNK - 1, CHUNK + 1] {
        let mut p = plan(CHUNK + 1);
        let r = next(&mut p, CHUNK + 1, &[]);
        assert_eq!(
            p.accept(&r, obs(CHUNK + 1), 0, &vec![0; n as usize], |_, _| panic!(
                "bad response"
            )),
            Err(Error::Size)
        );
        assert_eq!(p.retained(), 0);
        assert!(matches!(p.next(obs(CHUNK + 1), 0), Err(Error::Terminal)));
    }
    let mut p = plan(1);
    let r = next(&mut p, 1, &[]);
    assert_eq!(
        p.accept(&r, obs(1), 0, &[1, 2], |_, _| panic!("oversized final")),
        Err(Error::Size)
    );
}

#[test]
fn changed_identity_size_or_admission_at_response_aborts() {
    let cases = [
        (
            Observation {
                revision: &CHANGED,
                ..obs(1)
            },
            Error::Changed,
        ),
        (obs(2), Error::Changed),
        (
            Observation {
                size: None,
                ..obs(1)
            },
            Error::Changed,
        ),
        (
            Observation {
                permission: Permission::OwnFile,
                ..obs(1)
            },
            Error::Changed,
        ),
        (
            Observation {
                permission: Permission::Protected,
                ..obs(1)
            },
            Error::Denied,
        ),
        (
            Observation {
                permission: Permission::Expired,
                ..obs(1)
            },
            Error::Denied,
        ),
    ];
    for (observation, error) in cases {
        let mut p = plan(1);
        let r = next(&mut p, 1, &[]);
        assert_eq!(
            p.accept(&r, observation, 0, &[1], |_, _| panic!("revoked write")),
            Err(error)
        );
        assert_eq!(p.retained(), 0);
        assert_eq!(p.resume(obs(1), 0), Err(Error::Terminal));
    }
}

#[test]
fn resume_requires_same_identity_size_permission_and_prefix_length() {
    let cases = [
        (
            Observation {
                revision: &CHANGED,
                ..obs(CHUNK + 1)
            },
            CHUNK,
            Error::Changed,
        ),
        (obs(CHUNK + 2), CHUNK, Error::Changed),
        (
            Observation {
                permission: Permission::Denied,
                ..obs(CHUNK + 1)
            },
            CHUNK,
            Error::Denied,
        ),
        (obs(CHUNK + 1), CHUNK - 1, Error::Sink),
        (obs(CHUNK + 1), CHUNK + 1, Error::Sink),
    ];
    for (observation, prefix, error) in cases {
        let size = CHUNK + 1;
        let mut p = plan(size);
        let mut sink = vec![];
        let r = next(&mut p, size, &sink);
        write(&mut p, &r, size, &mut sink, &vec![0; CHUNK as usize]);
        let r = next(&mut p, size, &sink);
        p.pause(&r).unwrap();
        assert_eq!(p.resume(observation, prefix), Err(error));
        assert_eq!(p.retained(), 0);
        assert_eq!(p.resume(obs(size), CHUNK), Err(Error::Terminal));
    }
}

#[test]
fn sink_mismatch_and_failed_commit_are_terminal() {
    let mut p = plan(2);
    assert!(matches!(p.next(obs(2), 1), Err(Error::Sink)));
    let mut p = plan(2);
    let r = next(&mut p, 2, &[]);
    assert_eq!(
        p.accept(&r, obs(2), 1, &[1, 2], |_, _| panic!("overwrite")),
        Err(Error::Sink)
    );
    for result in [None, Some(0), Some(1), Some(3)] {
        let mut p = plan(2);
        let r = next(&mut p, 2, &[]);
        assert_eq!(
            p.accept(&r, obs(2), 0, &[1, 2], |_, _| result),
            Err(Error::Sink)
        );
        assert_eq!(p.retained(), 0);
        assert_eq!(p.finish(obs(2), 2), Err(Error::Terminal));
    }
}

#[test]
fn explicit_cancellation_discards_and_fences_inflight_write() {
    let size = CHUNK + 1;
    let mut p = plan(size);
    let mut sink = vec![];
    let r = next(&mut p, size, &[]);
    write(&mut p, &r, size, &mut sink, &vec![0; CHUNK as usize]);
    let r = next(&mut p, size, &sink);
    p.cancel();
    assert_eq!(p.retained(), 0);
    assert_eq!(
        p.accept(&r, obs(size), CHUNK, &[1], |_, _| panic!("cancelled write")),
        Err(Error::Terminal)
    );
    assert_eq!(p.resume(obs(size), CHUNK), Err(Error::Terminal));
    assert_eq!(p.finish(obs(size), CHUNK), Err(Error::Terminal));
}

#[test]
fn explicit_recovery_is_bounded() {
    let mut p = plan(1);
    for _ in 0..3 {
        let r = next(&mut p, 1, &[]);
        p.pause(&r).unwrap();
        p.resume(obs(1), 0).unwrap();
    }
    let r = next(&mut p, 1, &[]);
    p.pause(&r).unwrap();
    assert_eq!(p.resume(obs(1), 0), Err(Error::Exhausted));
    assert_eq!(p.retained(), 0);
}

#[test]
fn final_fresh_revalidation_rejects_revocation_even_after_all_bytes() {
    for (observation, sink_len, error) in [
        (
            Observation {
                permission: Permission::Expired,
                ..obs(1)
            },
            1,
            Error::Denied,
        ),
        (
            Observation {
                revision: &CHANGED,
                ..obs(1)
            },
            1,
            Error::Changed,
        ),
        (obs(1), 0, Error::Sink),
    ] {
        let mut p = plan(1);
        let mut sink = vec![];
        let r = next(&mut p, 1, &[]);
        write(&mut p, &r, 1, &mut sink, &[1]);
        assert_eq!(p.finish(observation, sink_len), Err(error));
        assert_eq!(p.retained(), 0);
        assert_eq!(p.finish(obs(1), 1), Err(Error::Terminal));
    }
}
