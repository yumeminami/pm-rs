//! Latch an ordinary operator shutdown to the end of the current five-minute window.
use crate::Result;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

#[derive(Default, Clone)]
pub(crate) struct WindowStop(Arc<AtomicU64>);

impl WindowStop {
    pub(crate) fn request(&self, now_s: u64) {
        let end = now_s.saturating_sub(now_s % 300).saturating_add(300);
        if self
            .0
            .compare_exchange(0, end, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            eprintln!("WINDOW STOP requested | current window closes at unix={end}");
        }
    }

    pub(crate) fn reached(&self, at_s: u64) -> bool {
        let end = self.0.load(Ordering::Acquire);
        end != 0 && at_s >= end
    }

    pub(crate) fn listen() -> Result<Self> {
        let stop = Self::default();
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .build()?;
            let entered = runtime.enter();
            let mut term = signal(SignalKind::terminate())?;
            let mut interrupt = signal(SignalKind::interrupt())?;
            let mut usr = signal(SignalKind::user_defined1())?;
            drop(entered);
            let requested = stop.clone();
            std::thread::Builder::new()
                .name("window-stop".into())
                .spawn(move || {
                    runtime.block_on(std::future::poll_fn(|cx| {
                        if term.poll_recv(cx).is_ready()
                            || interrupt.poll_recv(cx).is_ready()
                            || usr.poll_recv(cx).is_ready()
                        {
                            std::task::Poll::Ready(())
                        } else {
                            std::task::Poll::Pending
                        }
                    }));
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default();
                    requested.request(now.as_secs());
                })?;
        }
        Ok(stop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_the_current_window_and_repeated_requests_cannot_extend_it() {
        let stop = WindowStop::default();
        assert!(!stop.reached(900));
        stop.request(651);
        assert!(!stop.reached(899));
        stop.request(901);
        assert!(stop.reached(900));
        assert!(stop.reached(901));
    }
}
