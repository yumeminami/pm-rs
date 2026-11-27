//! Hold requests in memory until their issuing writer proves durability.
//! Handles for one writer and operation share a queue. A foreign proof leaves it intact.
//! Accepting raw sequences or rebuilding tokens on replay would allow duplicate sends.
use crate::{Committed, Writer, WriterId};
use pm_types::{CancelOrder, PlaceOrder};
use std::{
    collections::BTreeMap,
    marker::PhantomData,
    sync::{Arc, Mutex},
};

#[derive(Debug, PartialEq, Eq)]
pub struct Digest([u8; 32]);
impl Digest {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}
pub struct Claim<T>(PhantomData<T>);
/// permit_constructor
/// ```compile_fail,E0599
/// use pm_journal::{Pending};
/// use pm_types::PlaceOrder;
/// fn example(p: Pending<PlaceOrder>) {
///     let _ = Pending::<PlaceOrder>::new();
/// }
/// ```
/// ```
/// use pm_journal::{Pending};
/// use pm_types::PlaceOrder;
/// fn example(p: Pending<PlaceOrder>) {
///     let _ = p.seq();
/// }
/// ```
/// permit_clone
/// ```compile_fail,E0599
/// use pm_journal::{Pending};
/// use pm_types::PlaceOrder;
/// fn example(p: Pending<PlaceOrder>) {
///     let _ = p.clone();
/// }
/// ```
/// ```
/// use pm_journal::{Pending};
/// use pm_types::PlaceOrder;
/// fn example(p: Pending<PlaceOrder>) {
///     let _ = p.seq();
/// }
/// ```
/// permit_struct_update
/// ```compile_fail,E0451
/// use pm_journal::{Pending};
/// use pm_types::PlaceOrder;
/// fn example(p: Pending<PlaceOrder>) {
///     let _ = Pending { ..p };
/// }
/// ```
/// ```
/// use pm_journal::{Pending};
/// use pm_types::PlaceOrder;
/// fn example(p: Pending<PlaceOrder>) {
///     let _ = p.seq();
/// }
/// ```
/// permit_literal
/// ```compile_fail,E0451
/// use pm_journal::{Pending, WriterId, Digest, Claim};
/// use pm_types::PlaceOrder;
/// fn example(writer: WriterId, seq: u64, digest: Digest, claim: Claim<PlaceOrder>, request: Vec<u8>, p: Pending<PlaceOrder>) {
///     let _ = Pending { writer, seq, digest, claim, request };
/// }
/// ```
/// ```
/// use pm_journal::{Pending, WriterId, Digest, Claim};
/// use pm_types::PlaceOrder;
/// fn example(writer: WriterId, seq: u64, digest: Digest, claim: Claim<PlaceOrder>, request: Vec<u8>, p: Pending<PlaceOrder>) {
///     let _ = p.seq();
/// }
/// ```
pub struct Pending<T> {
    writer: WriterId,
    seq: u64,
    digest: Digest,
    claim: Claim<T>,
    request: Vec<u8>,
}
impl<T> Pending<T> {
    pub(crate) fn buffered(writer: WriterId, seq: u64, request: Vec<u8>) -> Self {
        Self {
            writer,
            seq,
            digest: Digest(pm_codec::sha256(&request)),
            claim: Claim(PhantomData),
            request,
        }
    }
    pub fn seq(&self) -> u64 {
        self.seq
    }
}
/// permit_constructor
/// ```compile_fail,E0599
/// use pm_journal::{SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(p: SendPermit<PlaceOrder>) {
///     let _ = SendPermit::<PlaceOrder>::new();
/// }
/// ```
/// ```
/// use pm_journal::{SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(p: SendPermit<PlaceOrder>) {
///     let _ = p.into_request();
/// }
/// ```
/// permit_clone
/// ```compile_fail,E0599
/// use pm_journal::{SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(p: SendPermit<PlaceOrder>) {
///     let _ = p.clone();
/// }
/// ```
/// ```
/// use pm_journal::{SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(p: SendPermit<PlaceOrder>) {
///     let _ = p.into_request();
/// }
/// ```
/// permit_struct_update
/// ```compile_fail,E0451
/// use pm_journal::{SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(p: SendPermit<PlaceOrder>) {
///     let _ = SendPermit { ..p };
/// }
/// ```
/// ```
/// use pm_journal::{SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(p: SendPermit<PlaceOrder>) {
///     let _ = p.into_request();
/// }
/// ```
/// permit_literal
/// ```compile_fail,E0451
/// use pm_journal::{Pending, SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(pending: Pending<PlaceOrder>, p: SendPermit<PlaceOrder>) {
///     let _ = SendPermit { pending };
/// }
/// ```
/// ```
/// use pm_journal::{Pending, SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(pending: Pending<PlaceOrder>, p: SendPermit<PlaceOrder>) {
///     let _ = p.into_request();
/// }
/// ```
/// permit_reuse
/// ```compile_fail,E0382
/// use pm_journal::{SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(p: SendPermit<PlaceOrder>) {
///     let _ = p.into_request();
///     let _ = p.into_request();
/// }
/// ```
/// ```
/// use pm_journal::{SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(p: SendPermit<PlaceOrder>) {
///     let _ = p.into_request();
/// }
/// ```
/// permit_from_replay
/// ```compile_fail,E0277
/// use pm_journal::{decode_prepared, SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(seq: u64, payload: &[u8]) {
///     let r = decode_prepared(payload).unwrap();
///     let _: SendPermit<PlaceOrder> = (seq, r.signed_order()).into();
/// }
/// ```
/// ```
/// use pm_journal::{decode_prepared, SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(seq: u64, payload: &[u8]) {
///     let r = decode_prepared(payload).unwrap();
///     let _ = (seq, r.signed_order());
///     let send = |p: SendPermit<PlaceOrder>| p.into_request();
/// }
/// ```
/// submit_missing_permit
/// ```compile_fail,E0308
/// use pm_journal::{Pending, SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(pending: Pending<PlaceOrder>, permit: SendPermit<PlaceOrder>) {
///     let submit = |p: SendPermit<PlaceOrder>| p.into_request();
///     submit(pending);
/// }
/// ```
/// ```
/// use pm_journal::{Pending, SendPermit};
/// use pm_types::PlaceOrder;
/// fn example(pending: Pending<PlaceOrder>, permit: SendPermit<PlaceOrder>) {
///     let submit = |p: SendPermit<PlaceOrder>| p.into_request();
///     submit(permit);
/// }
/// ```
/// submit_missing_permit
/// ```compile_fail,E0308
/// use pm_journal::SendPermit;
/// use pm_types::PlaceOrder;
/// fn submit(_: SendPermit<PlaceOrder>) {}
/// fn example(input: Vec<u8>, permit: SendPermit<PlaceOrder>) { submit(input); }
/// ```
/// ```
/// use pm_journal::SendPermit;
/// use pm_types::PlaceOrder;
/// fn submit(_: SendPermit<PlaceOrder>) {}
/// fn example(input: Vec<u8>, permit: SendPermit<PlaceOrder>) { submit(permit); }
/// ```
/// submit_missing_permit
/// ```compile_fail,E0308
/// use pm_journal::SendPermit;
/// use pm_types::PlaceOrder;
/// fn submit(_: SendPermit<PlaceOrder>) {}
/// fn example(input: u64, permit: SendPermit<PlaceOrder>) { submit(input); }
/// ```
/// ```
/// use pm_journal::SendPermit;
/// use pm_types::PlaceOrder;
/// fn submit(_: SendPermit<PlaceOrder>) {}
/// fn example(input: u64, permit: SendPermit<PlaceOrder>) { submit(permit); }
/// ```
/// submit_missing_permit
/// ```compile_fail,E0308
/// use pm_journal::SendPermit;
/// use pm_types::PlaceOrder;
/// fn submit(_: SendPermit<PlaceOrder>) {}
/// fn example(input: pm_journal::Prepared, permit: SendPermit<PlaceOrder>) { submit(input); }
/// ```
/// ```
/// use pm_journal::SendPermit;
/// use pm_types::PlaceOrder;
/// fn submit(_: SendPermit<PlaceOrder>) {}
/// fn example(input: pm_journal::Prepared, permit: SendPermit<PlaceOrder>) { submit(permit); }
/// ```
pub struct SendPermit<T> {
    pending: Pending<T>,
}
impl<T> SendPermit<T> {
    pub fn into_request(self) -> (u64, Digest, Claim<T>, Vec<u8>) {
        let p = self.pending;
        (p.seq, p.digest, p.claim, p.request)
    }
}
type Queue<T> = Arc<Mutex<BTreeMap<u64, Pending<T>>>>;
#[derive(Default)]
pub(crate) struct Queues {
    place: Queue<PlaceOrder>,
    cancel: Queue<CancelOrder>,
}
/// queue_raw_seq
/// ```compile_fail,E0061
/// use pm_journal::{Outbox, Pending};
/// use pm_types::PlaceOrder;
/// fn example(mut q: Outbox<PlaceOrder>, p: Pending<PlaceOrder>) {
///     q.queue(1, vec![]).unwrap();
/// }
/// ```
/// ```
/// use pm_journal::{Outbox, Pending};
/// use pm_types::PlaceOrder;
/// fn example(mut q: Outbox<PlaceOrder>, p: Pending<PlaceOrder>) {
///     q.queue(p).unwrap();
/// }
/// ```
/// queue_cancel_into_place_outbox
/// ```compile_fail,E0308
/// use pm_journal::{Outbox, Pending};
/// use pm_types::PlaceOrder;
/// fn example(mut q: Outbox<PlaceOrder>, p: Pending<PlaceOrder>, cancel: Pending<pm_types::CancelOrder>) {
///     q.queue(cancel).unwrap();
/// }
/// ```
/// ```
/// use pm_journal::{Outbox, Pending};
/// use pm_types::PlaceOrder;
/// fn example(mut q: Outbox<PlaceOrder>, p: Pending<PlaceOrder>, cancel: Pending<pm_types::CancelOrder>) {
///     q.queue(p).unwrap();
/// }
/// ```
/// queue_token_twice
/// ```compile_fail,E0382
/// use pm_journal::{Outbox, Pending};
/// use pm_types::PlaceOrder;
/// fn example(mut q: Outbox<PlaceOrder>, p: Pending<PlaceOrder>) {
///     q.queue(p).unwrap();
///     q.queue(p).unwrap();
/// }
/// ```
/// ```
/// use pm_journal::{Outbox, Pending};
/// use pm_types::PlaceOrder;
/// fn example(mut q: Outbox<PlaceOrder>, p: Pending<PlaceOrder>) {
///     q.queue(p).unwrap();
/// }
/// ```
pub struct Outbox<T> {
    writer: WriterId,
    queue: Queue<T>,
}
// This module is private so only journal operation markers can select a queue.
pub trait Operation: Sized {
    fn outbox(w: &Writer) -> Outbox<Self>;
}
impl Operation for PlaceOrder {
    fn outbox(w: &Writer) -> Outbox<Self> {
        Outbox {
            writer: w.id(),
            queue: w.queues.place.clone(),
        }
    }
}
impl Operation for CancelOrder {
    fn outbox(w: &Writer) -> Outbox<Self> {
        Outbox {
            writer: w.id(),
            queue: w.queues.cancel.clone(),
        }
    }
}
impl Writer {
    pub fn outbox<T: Operation>(&self) -> Outbox<T> {
        T::outbox(self)
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum QueueError {
    WrongWriter,
}
#[derive(Debug, PartialEq, Eq)]
pub enum ReleaseError {
    WrongWriter,
}
impl<T> Outbox<T> {
    pub fn queue(&mut self, p: Pending<T>) -> Result<(), QueueError> {
        if p.writer != self.writer {
            return Err(QueueError::WrongWriter);
        }
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(p.seq, p);
        Ok(())
    }
    pub fn release(&mut self, c: &Committed) -> Result<Vec<SendPermit<T>>, ReleaseError> {
        if c.writer != self.writer {
            return Err(ReleaseError::WrongWriter);
        }
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        Ok(queue
            .extract_if(c.first_seq()..=c.last_seq(), |_, _| true)
            .map(|(_, pending)| SendPermit { pending })
            .collect())
    }
}
