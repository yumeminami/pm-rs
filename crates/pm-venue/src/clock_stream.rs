//! Recheck the same lease when the HTTP driver actually writes, not only when
//! the caller queues work. See ENGINE_SLICE, Exchange clock qualification.
use std::{
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub struct ClockStream<S> {
    socket: S,
    guard: Guard,
}

#[derive(Clone)]
pub(crate) struct DispatchGuard {
    clock: Option<crate::TimeLease>,
    stop: Option<pm_journal::StopFence>,
}

impl DispatchGuard {
    pub(crate) fn new(
        clock: Option<&crate::TimeLease>,
        stop: Option<&pm_journal::StopFence>,
    ) -> Self {
        Self {
            clock: clock.cloned(),
            stop: stop.cloned(),
        }
    }
}

enum Guard {
    Fixed(DispatchGuard),
    Shared(Arc<Mutex<DispatchGuard>>),
}
impl<S> ClockStream<S> {
    pub fn guarded(
        socket: S,
        clock: Option<&crate::TimeLease>,
        stop: Option<&pm_journal::StopFence>,
    ) -> Self {
        Self {
            socket,
            guard: Guard::Fixed(DispatchGuard::new(clock, stop)),
        }
    }
    pub(crate) fn shared(socket: S, guard: Arc<Mutex<DispatchGuard>>) -> Self {
        Self {
            socket,
            guard: Guard::Shared(guard),
        }
    }
    fn check(&self) -> io::Result<Option<pm_journal::StopGuard>> {
        let shared;
        let guard = match &self.guard {
            Guard::Fixed(guard) => guard,
            Guard::Shared(guard) => {
                shared = guard
                    .lock()
                    .map_err(|_| io::Error::other("dispatch guard poisoned"))?;
                &shared
            }
        };
        if let Some(clock) = &guard.clock {
            clock.bounds().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "clock dispatch lease expired",
                )
            })?;
        }
        guard
            .stop
            .as_ref()
            .map(|s| {
                s.guard().map_err(|_| {
                    io::Error::new(io::ErrorKind::PermissionDenied, "persistent stop fence")
                })
            })
            .transpose()
    }
}
impl<S: AsyncRead + Unpin> AsyncRead for ClockStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_read(cx, buf)
    }
}
impl<S: AsyncWrite + Unpin> AsyncWrite for ClockStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let _stop = match self.check() {
            Ok(g) => g,
            Err(e) => return Poll::Ready(Err(e)),
        };
        Pin::new(&mut self.socket).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let _stop = match self.check() {
            Ok(g) => g,
            Err(e) => return Poll::Ready(Err(e)),
        };
        Pin::new(&mut self.socket).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let _stop = match self.check() {
            Ok(g) => g,
            Err(e) => return Poll::Ready(Err(e)),
        };
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}
