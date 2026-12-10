//! Check the order at the HTTP plaintext boundary, including after a Pending write.
//! After any attempted write, transport errors stay ambiguous. After the first
//! accepted bytes let the same request finish without cutting a POST in half.
use std::{
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub(super) struct HttpSendStream<S> {
    socket: S,
    slot: Arc<Mutex<Option<crate::PostGate>>>,
}
impl<S> HttpSendStream<S> {
    pub(super) fn new(socket: S, slot: Arc<Mutex<Option<crate::PostGate>>>) -> Self {
        Self { socket, slot }
    }
}
impl<S: AsyncRead + Unpin> AsyncRead for HttpSendStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_read(cx, buf)
    }
}
impl<S: AsyncWrite + Unpin> AsyncWrite for HttpSendStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let mut slot = this
            .slot
            .lock()
            .map_err(|_| io::Error::other("HTTP send guard poisoned"))?;
        if !bytes.is_empty() && slot.as_ref().is_some_and(|gate| !gate.allow_write()) {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "HTTP send authorization expired",
            )));
        }
        let result = Pin::new(&mut this.socket).poll_write(cx, bytes);
        if matches!(result,Poll::Ready(Ok(n)) if n>0) {
            *slot = None;
        }
        result
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    #[test]
    fn delayed_handoff_expires_before_any_http_bytes() {
        use std::sync::atomic::{AtomicU64, Ordering};
        // Drive the observed time explicitly so CI does not depend on sleep precision.
        let observed_ms = Arc::new(AtomicU64::new(1000));
        let clock = observed_ms.clone();
        let gate = crate::PostGate::new(move || clock.load(Ordering::Acquire) <= 1250);
        assert!(gate.allows());
        observed_ms.store(2000, Ordering::Release);
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let (socket, mut peer) = tokio::io::duplex(64);
                let mut stream =
                    HttpSendStream::new(socket, Arc::new(Mutex::new(Some(gate.clone()))));
                assert!(stream.write_all(b"POST /order").await.is_err());
                drop(stream);
                let mut bytes = Vec::new();
                peer.read_to_end(&mut bytes).await.unwrap();
                assert!(bytes.is_empty());
                assert!(matches!(
                    crate::ClobClient::http_outcome(
                        Some(&gate),
                        Err(crate::Error::Transport("IO"))
                    ),
                    Err(crate::Error::Field(crate::LOCAL_POST_WITHHELD))
                ));
            });
    }

    #[test]
    fn first_http_write_rechecks_withdrawal_and_partial_request_stays_ambiguous() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let gate = crate::PostGate::new(|| true);
                let (socket, mut peer) = tokio::io::duplex(8);
                let mut stream =
                    HttpSendStream::new(socket, Arc::new(Mutex::new(Some(gate.clone()))));
                gate.revoke();
                assert!(stream.write_all(b"POST").await.is_err());
                assert!(matches!(
                    crate::ClobClient::http_outcome(
                        Some(&gate),
                        Err(crate::Error::Transport("IO"))
                    ),
                    Err(crate::Error::Field(crate::LOCAL_POST_WITHHELD))
                ));
                drop(stream);
                let mut bytes = Vec::new();
                peer.read_to_end(&mut bytes).await.unwrap();
                assert!(bytes.is_empty());

                let gate = crate::PostGate::new(|| true);
                let (socket, mut peer) = tokio::io::duplex(8);
                let mut stream =
                    HttpSendStream::new(socket, Arc::new(Mutex::new(Some(gate.clone()))));
                stream.write_all(b"PO").await.unwrap();
                gate.revoke();
                stream.write_all(b"ST").await.unwrap();
                assert!(crate::ClobClient::http_outcome(
                    Some(&gate),
                    Err(crate::Error::Transport("peer lost"))
                )
                .unwrap()
                .is_none());
                drop(stream);
                peer.read_to_end(&mut bytes).await.unwrap();
                assert_eq!(bytes, b"POST");
            });
    }
}

#[cfg(test)]
#[test]
fn transport_completion_can_seal_a_driver_waiting_to_write() {
    use std::sync::Barrier;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let entered = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    let gate = crate::PostGate::new({
        let entered = entered.clone();
        let resume = resume.clone();
        move || {
            entered.wait();
            resume.wait();
            true
        }
    });
    let driver_gate = gate.clone();
    let driver = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let (socket, mut peer) = tokio::io::duplex(16);
                let mut stream =
                    HttpSendStream::new(socket, Arc::new(Mutex::new(Some(driver_gate))));
                assert!(stream.write_all(b"POST").await.is_err());
                drop(stream);
                let mut received = Vec::new();
                peer.read_to_end(&mut received).await.unwrap();
                assert!(received.is_empty());
            });
    });
    entered.wait();
    let outcome =
        crate::ClobClient::http_outcome(Some(&gate), Err(crate::Error::Transport("deadline")));
    resume.wait();
    driver.join().unwrap();
    assert!(matches!(
        outcome,
        Err(crate::Error::Field(crate::LOCAL_POST_WITHHELD))
    ));
    assert!(gate.first_write_ms().is_none());
}
