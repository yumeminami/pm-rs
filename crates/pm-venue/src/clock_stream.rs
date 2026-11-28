//! Recheck the same lease when the HTTP driver actually writes, not only when
//! the caller queues work. See ENGINE_SLICE, Exchange clock qualification.
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub(crate) struct ClockStream<S> {
    socket: S,
    clock: Option<crate::TimeLease>,
}
impl<S> ClockStream<S> {
    pub(crate) fn new(socket: S, clock: Option<&crate::TimeLease>) -> Self {
        Self {
            socket,
            clock: clock.cloned(),
        }
    }
    fn check(&self) -> io::Result<()> {
        if let Some(clock) = &self.clock {
            clock.bounds().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "clock dispatch lease expired",
                )
            })?;
        }
        Ok(())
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
        if let Err(error) = self.check() {
            return Poll::Ready(Err(error));
        }
        Pin::new(&mut self.socket).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Err(error) = self.check() {
            return Poll::Ready(Err(error));
        }
        Pin::new(&mut self.socket).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Err(error) = self.check() {
            return Poll::Ready(Err(error));
        }
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}
