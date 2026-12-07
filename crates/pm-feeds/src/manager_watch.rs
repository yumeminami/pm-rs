//! Background read-only cache for one fixed pair of outcome tokens.
use crate::{
    manager::validate_book_pair, outcome_venues::now_ms, AskHistory, Error, ManagerBook,
    ManagerBookUpdate, ManagerFeed, ObservedAsk, Result,
};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub struct ManagerBookWatch {
    cache: Arc<Mutex<BookCache>>,
    stop: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}

#[derive(Default)]
struct BookCache {
    latest: Option<ManagerBookUpdate>,
    asks: [AskHistory; 2],
}

fn observed_ask(book: Option<&ManagerBook>, observed_ms: u64) -> Option<ObservedAsk> {
    let book = book?;
    let depth_ms = book.depth_at_ms?;
    if book.bbo_at_ms.max(depth_ms) > observed_ms {
        return None;
    }
    Some(ObservedAsk {
        received_ms: book.bbo_at_ms.min(depth_ms),
        price_pips: book.ask_pips?,
        size_micros: book.ask_size_micros?,
    })
}

impl ManagerBookWatch {
    pub fn start(path: &Path, up_token: &str, down_token: &str) -> Result<Self> {
        validate_book_pair(up_token, down_token)?;
        let path = path.to_path_buf();
        let (up_token, down_token) = (up_token.to_owned(), down_token.to_owned());
        let cache = Arc::new(Mutex::new(BookCache::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (published, stopping) = (cache.clone(), stop.clone());
        let worker = thread::Builder::new()
            .name("manager-book-watch".into())
            .spawn(move || {
                let mut feed = ManagerFeed::new(&path);
                let mut revision = None;
                while !stopping.load(Ordering::Acquire) {
                    match feed.wait_book_pair(&up_token, &down_token, revision, 50) {
                        Ok(None) => {}
                        Ok(Some(update)) => {
                            revision = Some(update.revision);
                            let Ok(mut cache) = published.lock() else {
                                return;
                            };
                            if let Ok(observed_ms) = now_ms() {
                                cache.asks[0].record(
                                    observed_ms,
                                    observed_ask(update.up.as_ref(), observed_ms),
                                );
                                cache.asks[1].record(
                                    observed_ms,
                                    observed_ask(update.down.as_ref(), observed_ms),
                                );
                            } else {
                                cache.asks = [AskHistory::default(), AskHistory::default()];
                            }
                            cache.latest = Some(update);
                        }
                        Err(_) => {
                            let Ok(mut cache) = published.lock() else {
                                return;
                            };
                            *cache = BookCache::default();
                            drop(cache);
                            feed = ManagerFeed::new(&path);
                            revision = None;
                            thread::park_timeout(Duration::from_millis(200));
                        }
                    }
                }
            })
            .map_err(|_| Error::Transport("Manager book watcher thread"))?;
        Ok(Self {
            cache,
            stop,
            worker,
        })
    }

    /// Read both usable sides without waiting for I/O or the cache lock.
    /// Timeout alone does not refresh either side's source timestamp.
    pub fn latest(&self, decision_at_ms: u64, max_age_ms: u64) -> Option<ManagerBookUpdate> {
        let cache = self.cache.try_lock().ok()?;
        let update = cache.latest.as_ref()?;
        for side in [&update.up, &update.down] {
            let book = side.as_ref()?;
            if !book.ask_pips.is_some_and(|ask| (1..10_000).contains(&ask))
                || decision_at_ms.checked_sub(book.bbo_at_ms)? > max_age_ms
            {
                return None;
            }
        }
        Some(update.clone())
    }

    /// The Up and Down ask screens in that order. A busy cache does not wait.
    pub fn ask_stability(&self, decision_at_ms: u64, minimum_micros: i64) -> Option<[bool; 2]> {
        let cache = self.cache.try_lock().ok()?;
        cache.latest.as_ref()?;
        Some([
            cache.asks[0].stable(decision_at_ms, minimum_micros),
            cache.asks[1].stable(decision_at_ms, minimum_micros),
        ])
    }
}

impl Drop for ManagerBookWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.worker.thread().unpark();
    }
}

#[cfg(test)]
mod tests {
    use super::{observed_ask, ManagerBook};

    #[test]
    fn price_only_or_future_timestamps_cannot_create_depth_history() {
        let book = ManagerBook {
            bid_pips: Some(4400),
            ask_pips: Some(4500),
            bid_size_micros: None,
            ask_size_micros: Some(41_000_000),
            bbo_at_ms: 2010,
            depth_at_ms: None,
        };
        assert!(observed_ask(Some(&book), 2020).is_none());
        let book = ManagerBook {
            depth_at_ms: Some(2000),
            ..book
        };
        assert!(observed_ask(Some(&book), 2009).is_none());
        let ask = observed_ask(Some(&book), 2020).unwrap();
        assert_eq!(ask.received_ms, 2000);
        assert_eq!(ask.size_micros, 41_000_000);
    }
}
