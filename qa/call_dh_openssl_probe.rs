// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline lab-only OpenSSL 3.5.10 probe. Compiled explicitly with rustc --test.
//! No calls, no microphone, no production keys; all inputs are known fixtures.
#![cfg(test)]
#[allow(dead_code)]
// imports the independently tested complete state model; this probe exercises only its DH admission lifecycle
#[path = "../crates/telegram/src/call_control.rs"]
mod call_control;

use call_control::*;
use std::ffi::{c_int, c_uint};
use std::ptr::{NonNull, null};
use std::sync::{Mutex, MutexGuard, OnceLock};

const WIDTH: usize = 256;
const COMMITMENT: &str = "0a88e149b3be6625faaded54f89b2b409e2222fccd07535c720c7131c5f47d7a";
const PRIME_DIGEST: &str = "02f85e7687fc6f33ba678226a963b3c8a191b47c890cf30debe17c1d623b5af1";
const SHARED_DIGEST: &str = "e632ccc3eab1c8e3d9de023bba7a3b5208d64837a0a2da2180710da80f989d29";
const VISUAL_DIGEST: &str = "7ec70cb5e53a2779e89a713dc60dd45caf61636dd90815cf5b163a9919fc8514";
const FINGERPRINT: i64 = -5615668440364153980;
const A: Scope = Scope {
    slot: 1,
    generation: 1,
    owner: 5,
};
const B: Scope = Scope {
    slot: 2,
    generation: 1,
    owner: 6,
};
const CALL: i64 = 77;
static HEAP_LOCK: Mutex<()> = Mutex::new(());
static HEAP_FIRST_REJECTION: OnceLock<HeapDiagnostic> = OnceLock::new();

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct HeapDiagnostic {
    major: c_uint,
    minor: c_uint,
    patch: c_uint,
    initialized_before: c_int,
    init_result: c_int,
    initialized_after: c_int,
    cleanup_result: c_int,
    initialized_after_cleanup: c_int,
    working_set_query: c_int,
    working_set_min: usize,
    working_set_max: usize,
    working_set_error: u32,
}

impl HeapDiagnostic {
    fn accepted(self) -> bool {
        (self.major, self.minor, self.patch) == (3, 5, 10)
            && self.initialized_before == 0
            && self.init_result == 1
            && self.initialized_after == 1
    }

    fn reason(self) -> &'static str {
        if (self.major, self.minor, self.patch) != (3, 5, 10) {
            "version_mismatch"
        } else if self.initialized_before != 0 {
            "preexisting_heap"
        } else if self.init_result == 2 {
            "reduced_protection"
        } else if self.init_result == 0 {
            "init_failed"
        } else if self.init_result != 1 || self.initialized_after != 1 {
            "inconsistent_initialization"
        } else {
            "unexpected_contract_failure"
        }
    }

    fn summary(self) -> String {
        format!(
            "reason={} openssl={}.{}.{} preinitialized={} init_result={} initialized_after={} cleanup_result={} initialized_after_cleanup={} working_set_query={} working_set_min_bytes={} working_set_max_bytes={} working_set_error={}",
            self.reason(),
            self.major,
            self.minor,
            self.patch,
            self.initialized_before,
            self.init_result,
            self.initialized_after,
            self.cleanup_result,
            self.initialized_after_cleanup,
            self.working_set_query,
            self.working_set_min,
            self.working_set_max,
            self.working_set_error
        )
    }
}

#[repr(C)]
struct CSecret {
    _opaque: [u8; 0],
}
#[repr(C)]
struct CKey {
    _opaque: [u8; 0],
}

#[link(name = "call_dh_openssl_probe", kind = "static")]
#[cfg_attr(target_env = "msvc", link(name = "libcrypto"))]
#[cfg_attr(not(target_env = "msvc"), link(name = "crypto"))]
unsafe extern "C" {
    fn probe_heap_begin(report: *mut HeapDiagnostic) -> c_int;
    fn probe_heap_end() -> c_int;
    fn probe_heap_used() -> usize;
    fn probe_public_prime(output: *mut u8);
    fn probe_group_valid(bytes: *const u8, len: usize, g: c_int) -> c_int;
    fn probe_element_valid(bytes: *const u8, len: usize) -> c_int;
    fn probe_generate(role: c_uint, out: *mut u8, cap: usize, written: *mut usize) -> *mut CSecret;
    fn probe_secret_free(s: *mut CSecret);
    fn probe_derive(
        s: *mut CSecret,
        peer: *const u8,
        len: usize,
        commitment: *const u8,
        commitment_len: usize,
    ) -> *mut CKey;
    fn probe_key_free(k: *mut CKey);
    fn probe_commitment(data: *const u8, len: usize, out: *mut u8) -> c_int;
    fn probe_keys_equal(a: *const CKey, b: *const CKey) -> c_int;
    fn probe_key_digest_matches(k: *const CKey, expected: *const u8) -> c_int;
    fn probe_fingerprint_matches(k: *const CKey, expected: *const u8) -> c_int;
    fn probe_visual_matches(
        k: *const CKey,
        caller: *const u8,
        len: usize,
        expected: *const u8,
    ) -> c_int;
}

// One process-owned heap, strict no reduced-protection fallback. Test cases
// serialize only this native probe, not the existing application CI suites.
struct Heap {
    _guard: MutexGuard<'static, ()>,
    active: bool,
}
impl Heap {
    fn new() -> Self {
        let guard = HEAP_LOCK
            .lock()
            .expect("blocked by earlier secure heap operation panic");
        if let Some(report) = HEAP_FIRST_REJECTION.get() {
            // No second attempt and no secrets after a strict capability rejection.
            drop(guard);
            panic!(
                "blocked by earlier secure heap rejection: {}",
                report.summary()
            );
        }
        let mut report = HeapDiagnostic::default();
        // SAFETY: same aligned C ABI, and this process owns the heap initializer.
        let result = unsafe { probe_heap_begin(&mut report) };
        if result != 1 || !report.accepted() {
            // Only a success result can indicate an owned live heap here.
            if result == 1 {
                let _ = unsafe { probe_heap_end() };
            }
            let _ = HEAP_FIRST_REJECTION.set(report);
            drop(guard); // capability failure does not poison the mutex
            panic!("exact secure heap unavailable: {}", report.summary());
        }
        Self {
            _guard: guard,
            active: true,
        }
    }
    fn finish(mut self) {
        assert!(
            unsafe { probe_heap_used() } == 0,
            "native secure allocation remains"
        );
        let done = unsafe { probe_heap_end() };
        self.active = false;
        assert!(done == 1, "native heap shutdown failed");
    }
}
impl Drop for Heap {
    fn drop(&mut self) {
        if self.active {
            let _ = unsafe { probe_heap_end() };
        }
    }
}
struct Secret(NonNull<CSecret>);
impl Drop for Secret {
    fn drop(&mut self) {
        unsafe { probe_secret_free(self.0.as_ptr()) }
    }
}
struct Key(NonNull<CKey>);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe { probe_key_free(self.0.as_ptr()) }
    }
}

fn hex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2));
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("fixture hex"))
        .collect()
}
fn h32(s: &str) -> [u8; 32] {
    hex(s).try_into().expect("fixture digest length")
}
fn hash(data: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    assert!(unsafe { probe_commitment(data.as_ptr(), data.len(), out.as_mut_ptr()) } == 1);
    out
}
fn prime() -> [u8; WIDTH] {
    let mut p = [0; WIDTH];
    unsafe { probe_public_prime(p.as_mut_ptr()) };
    p
}
fn group(p: &[u8], g: i32) -> bool {
    (unsafe { probe_group_valid(p.as_ptr(), p.len(), g) }) == 1
}
fn element(p: &[u8]) -> bool {
    (unsafe { probe_element_valid(p.as_ptr(), p.len()) }) == 1
}
fn generate(role: u32) -> Option<(Secret, Vec<u8>)> {
    let mut out = [0; WIDTH];
    let mut len = 0;
    let ptr = unsafe { probe_generate(role, out.as_mut_ptr(), out.len(), &mut len) };
    let secret = Secret(NonNull::new(ptr)?);
    if !(1..=WIDTH).contains(&len) {
        return None;
    }
    Some((secret, out[..len].to_vec()))
}
impl Secret {
    fn derive(&mut self, peer: &[u8], commitment: Option<&[u8]>) -> Option<Key> {
        let (p, n) = commitment.map_or((null(), 0), |c| (c.as_ptr(), c.len()));
        // SAFETY: opaque exclusive native owner, valid Rust slices for duration
        // of call; C consumes the private exponent on every result.
        NonNull::new(unsafe { probe_derive(self.0.as_ptr(), peer.as_ptr(), peer.len(), p, n) })
            .map(Key)
    }
}
impl Key {
    fn same(&self, other: &Self) -> bool {
        (unsafe { probe_keys_equal(self.0.as_ptr(), other.0.as_ptr()) }) == 1
    }
    fn digest(&self, expected: &[u8; 32]) -> bool {
        (unsafe { probe_key_digest_matches(self.0.as_ptr(), expected.as_ptr()) }) == 1
    }
    fn fingerprint(&self, expected: i64) -> bool {
        (unsafe { probe_fingerprint_matches(self.0.as_ptr(), expected.to_le_bytes().as_ptr()) })
            == 1
    }
    fn visual(&self, caller: &[u8], expected: &[u8; 32]) -> bool {
        (unsafe {
            probe_visual_matches(
                self.0.as_ptr(),
                caller.as_ptr(),
                caller.len(),
                expected.as_ptr(),
            )
        }) == 1
    }
}

fn validated_heap() -> Heap {
    let heap = Heap::new();
    let p = prime();
    assert!(hash(&p) == h32(PRIME_DIGEST));
    assert!(group(&p, 3));
    heap
}

#[test]
fn exact_native_reference_agreement_and_fingerprints() {
    let heap = validated_heap();
    {
        let (mut a, ga) = generate(1).expect("caller primitive");
        let (mut b, gb) = generate(2).expect("callee primitive");
        assert!(element(&ga) && element(&gb));
        assert!(ga.len() == 256 && gb.len() == 256);
        let commitment = hash(&ga);
        assert!(commitment == h32(COMMITMENT));
        let ka = a.derive(&gb, None).expect("caller shared fixture");
        let kb = b
            .derive(&ga, Some(&commitment))
            .expect("callee shared fixture");
        assert!(ka.same(&kb));
        assert!(ka.digest(&h32(SHARED_DIGEST)) && kb.digest(&h32(SHARED_DIGEST)));
        assert!(ka.fingerprint(FINGERPRINT) && kb.fingerprint(FINGERPRINT));
        assert!(!ka.fingerprint(FINGERPRINT ^ 1));
        assert!(ka.visual(&ga, &h32(VISUAL_DIGEST)) && kb.visual(&ga, &h32(VISUAL_DIGEST)));
        assert!(!ka.visual(&gb, &h32(VISUAL_DIGEST)));
        assert!(a.derive(&gb, None).is_none());
        assert!(b.derive(&ga, Some(&commitment)).is_none());
    }
    heap.finish();
}

#[test]
fn group_validation_is_required_and_invalid_groups_fail_closed() {
    let heap = Heap::new();
    assert!(generate(1).is_none());
    let p = prime();
    assert!(!group(&p[..255], 3));
    assert!(!group(&p, 2));
    let mut changed = p;
    changed[255] ^= 1;
    assert!(!group(&changed, 3));
    assert!(generate(1).is_none());
    assert!(group(&p, 3));
    assert!(generate(3).is_none());
    heap.finish();
}

#[test]
fn malformed_public_elements_and_commitments_consume_private_attempt() {
    let heap = validated_heap();
    let lower = hex(
        "010000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
    );
    let upper = hex(
        "c71caeb9c6b1c9038e6c522f70f13f73980d40238e3e21c14934d037563d930f48198a0aa7c14058229493d22530f4dbfa336f6e0ac925139543aed44cce7c3720fd51f69458705ac68cd4fe6b6b13abdc9746512969328454f18faf8c595f642477fe96bb2a941d5bcd1d4ac8cc49880708fa9b378e3c4f3a9060bee67cf9a4a4a695811051907e162753b56b0f6b410dba74d8a84b2a14b3144e0ef1284754fd17ed950d5965b4b9dd46582db1178d169c6bc465b0d6ff9ca3928fef5b9ae4e418fc15e83ebea0f87fa9ff5eed70050ded2849f47bf959d956850ce929851f0d8115f635b105ee2e4e15d04b2454bf6f4fadf034b10403119cd8e3b92fcc5b",
    );
    let pm = hex(
        "c71caeb9c6b1c9048e6c522f70f13f73980d40238e3e21c14934d037563d930f48198a0aa7c14058229493d22530f4dbfa336f6e0ac925139543aed44cce7c3720fd51f69458705ac68cd4fe6b6b13abdc9746512969328454f18faf8c595f642477fe96bb2a941d5bcd1d4ac8cc49880708fa9b378e3c4f3a9060bee67cf9a4a4a695811051907e162753b56b0f6b410dba74d8a84b2a14b3144e0ef1284754fd17ed950d5965b4b9dd46582db1178d169c6bc465b0d6ff9ca3928fef5b9ae4e418fc15e83ebea0f87fa9ff5eed70050ded2849f47bf959d956850ce929851f0d8115f635b105ee2e4e15d04b2454bf6f4fadf034b10403119cd8e3b92fcc5a",
    );
    let pp = hex(
        "c71caeb9c6b1c9048e6c522f70f13f73980d40238e3e21c14934d037563d930f48198a0aa7c14058229493d22530f4dbfa336f6e0ac925139543aed44cce7c3720fd51f69458705ac68cd4fe6b6b13abdc9746512969328454f18faf8c595f642477fe96bb2a941d5bcd1d4ac8cc49880708fa9b378e3c4f3a9060bee67cf9a4a4a695811051907e162753b56b0f6b410dba74d8a84b2a14b3144e0ef1284754fd17ed950d5965b4b9dd46582db1178d169c6bc465b0d6ff9ca3928fef5b9ae4e418fc15e83ebea0f87fa9ff5eed70050ded2849f47bf959d956850ce929851f0d8115f635b105ee2e4e15d04b2454bf6f4fadf034b10403119cd8e3b92fcc5c",
    );
    {
        let (_, ga) = generate(1).expect("public caller fixture");
        let commitment = hash(&ga);
        for bad in [
            vec![],
            vec![0],
            vec![1],
            vec![0, 2],
            vec![3; 257],
            lower,
            upper,
            pm,
            prime().to_vec(),
            pp,
        ] {
            assert!(!element(&bad));
            let (mut s, _) = generate(2).expect("synthetic private retry fixture");
            assert!(s.derive(&bad, Some(&commitment)).is_none());
            assert!(s.derive(&ga, Some(&commitment)).is_none());
        }
        let mut wrong = commitment;
        wrong[0] ^= 1;
        for proof in [None, Some(&wrong[..]), Some(&commitment[..31])] {
            let (mut s, _) = generate(2).expect("synthetic private fixture");
            assert!(s.derive(&ga, proof).is_none());
            assert!(s.derive(&ga, Some(&commitment)).is_none());
        }
    }
    heap.finish();
}

fn peer(scope: Scope, peer: i64) -> PeerProof {
    PeerProof {
        scope,
        peer,
        admission: Admission::OrdinaryDirect,
    }
}
fn binding(scope: Scope) -> Binding {
    Binding::from_participants(scope, CALL, A.owner, B.owner).unwrap()
}

// Test-only owner: retains the same Control instance and exact consumed
// dispatch ticket for the lifetime of the synthetic secret. It cannot be
// constructed with an arbitrary/stale lease from another controller. Real
// preflight ownership must still be implemented separately in production.
struct Attempt {
    control: Control,
    scope: Scope,
    ticket: Ticket,
    binding: Binding,
    secret: Secret,
    public: Vec<u8>,
}
impl Attempt {
    fn start(scope: Scope, other: i64, role: u32) -> Option<Self> {
        let mut control = Control::new(scope, 100).ok()?;
        let proof = peer(scope, other);
        let b = binding(scope);
        let ticket = match role {
            1 => control.outgoing(proof, 100).ok()?,
            2 => {
                control.incoming(proof, b, 0, 100).ok()?;
                let shown = control.view(scope, 100).ok()??;
                control.act(proof, &shown, Operation::Accept, 100).ok()?
            }
            _ => return None,
        };
        control.claim_dispatch(proof, &ticket, 101).ok()?;
        let (secret, public) = generate(role)?;
        Some(Self {
            control,
            scope,
            ticket,
            binding: b,
            secret,
            public,
        })
    }
    fn ready(&mut self, scope: Scope, returned: Binding) -> Option<NegotiationLease> {
        if scope != self.scope || returned != self.binding {
            return None;
        }
        match self.ticket.operation() {
            Operation::Request => {
                self.control
                    .waiting(scope, &self.ticket, returned, 102)
                    .ok()?;
                self.control.accepted(scope, returned, None, 103).ok()?;
            }
            Operation::Accept => self
                .control
                .accepted(scope, returned, Some(&self.ticket), 103)
                .ok()?,
            _ => return None,
        }
        self.control.negotiation(scope, returned, 104).ok()
    }
    fn derive(
        mut self,
        lease: &NegotiationLease,
        peer: &[u8],
        commitment: Option<&[u8]>,
    ) -> Option<Key> {
        self.control.live_negotiation(self.scope, lease, 105).ok()?;
        if lease.binding() != self.binding {
            return None;
        }
        self.secret.derive(peer, commitment)
    }
}

#[test]
fn actual_primitive_requires_current_synthetic_account_and_call_lease() {
    let heap = validated_heap();
    {
        let mut a = Attempt::start(A, B.owner, 1).expect("caller owner");
        let mut b = Attempt::start(B, A.owner, 2).expect("callee owner");
        let ga = a.public.clone();
        let gb = b.public.clone();
        let commitment = hash(&ga);
        let al = a.ready(A, binding(A)).expect("caller lease");
        let bl = b.ready(B, binding(B)).expect("callee lease");
        let ka = a.derive(&al, &gb, None).expect("caller scoped derive");
        let kb = b
            .derive(&bl, &ga, Some(&commitment))
            .expect("callee scoped derive");
        assert!(ka.same(&kb));
        let mut wrong = Attempt::start(A, B.owner, 1).expect("wrong scope fixture");
        assert!(wrong.ready(B, binding(B)).is_none());
        let other = Binding::from_participants(A, CALL, A.owner, B.owner + 1).unwrap();
        assert!(wrong.ready(A, other).is_none());
        let l = wrong.ready(A, binding(A)).expect("own lease");
        let mut replacement = Attempt::start(A, B.owner, 1).expect("second fixture");
        let rl = replacement.ready(A, binding(A)).expect("replacement lease");
        assert!(wrong.derive(&rl, &gb, None).is_none()); // exact same call details, different instance
        assert!(replacement.derive(&l, &gb, None).is_none());
        let mut canceled = Attempt::start(B, A.owner, 2).expect("cancellation fixture");
        let cl = canceled.ready(B, binding(B)).expect("lease");
        let shown = canceled.control.view(B, 104).unwrap().unwrap();
        canceled.control.cancel_local(B, &shown, 104).unwrap();
        assert!(canceled.derive(&cl, &ga, Some(&commitment)).is_none());
    }
    heap.finish();
}
