//! An execution read binds both ordered outcomes to one connection and fold cursor.
use super::*;
use crate::{DepthImage, PairDepth};

pub(super) fn current<'a>(
    state: &'a State,
    up: &str,
    down: &str,
    caught_up: bool,
) -> Option<(&'a Window, [u64; 3])> {
    let window = state
        .windows
        .values()
        .find(|w| w.books[0].token == up && w.books[1].token == down)?;
    let status = window.head.as_ref()?.lock().ok()?;
    let seq = window.books[0].tracker.cursor();
    if !status.online
        || seq == 0
        || (caught_up && seq != status.seen)
        || window.books.iter().any(|b| {
            b.received_ns.is_none()
                || !b.tracker.ready()
                || b.tracker.cursor() != seq
                || b.tracker.generation() != status.generation
        })
    {
        return None;
    }
    // Trade-only frames advance the ingress watermark without changing either depth.
    let depth_seq = window.books.iter().map(|b| b.execution_cursor).max()?;
    Some((window, [window.epoch, status.generation, depth_seq]))
}

impl Hub {
    pub(super) fn execution_pair(
        &self,
        up: &str,
        down: &str,
        after: Option<[u64; 3]>,
    ) -> Result<Value> {
        let (state, _) = self
            .execution_updated
            .wait_timeout_while(self.lock()?, Duration::from_millis(20), |s| {
                current(s, up, down, false).map(|(_, k)| k) == after
            })
            .map_err(|_| Error::Transport("Manager execution wait"))?;
        let Some((window, key)) = current(&state, up, down, false) else {
            return Ok(Value::Null);
        };
        if Some(key) == after {
            return Ok(json!({"cursor":key}));
        }
        let image = |b: &OutcomeBook| -> Result<DepthImage> {
            let t = &b.tracker;
            Ok(DepthImage {
                binding: t.binding.clone(),
                source_ms: t
                    .depth()
                    .timestamp_ms()
                    .ok_or(Error::Field("Manager depth clock"))?,
                received_ns: b.received_ns.ok_or(Error::Field("Manager receive clock"))?,
                tick_pips: t.tick_pips(),
                bids: t
                    .depth()
                    .bids()
                    .map(|(p, q)| (p.pips(), q.micros()))
                    .collect(),
                asks: t
                    .depth()
                    .asks()
                    .map(|(p, q)| (p.pips(), q.micros()))
                    .collect(),
            })
        };
        let pair = PairDepth {
            generation: key[1],
            sequence: key[2],
            legs: [image(&window.books[0])?, image(&window.books[1])?],
        };
        drop(state);
        Ok(json!({"cursor":key,"depth":pair}))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn execution_reader_uses_manager_depth_and_rechecks_its_ingress_before_send() {
        let now = now_ms().unwrap();
        let hub = Arc::new(Hub::new().unwrap());
        let meta = gamma::decode(
            include_bytes!("../../tests/fixtures/gamma-btc-5m.json"),
            GAMMA,
            "btc-updown-5m-1795879800",
        )
        .unwrap();
        let (key, mut window, config, ids) =
            market_window(ManagerSeries::Btc5, 1795879800, MARKET_WS, meta).unwrap();
        let head = Arc::new(Mutex::new(crate::ConnectionStatus {
            generation: 1,
            seen: 2,
            online: true,
            fault: None,
        }));
        window.head = Some(head.clone());
        for b in &mut window.books {
            b.apply(&[StreamEvent::Connected { generation: 1 }], now)
                .unwrap();
        }
        let tokens = window.books.each_ref().map(|b| b.token.clone());
        for (idx, token) in tokens.iter().enumerate() {
            let frame=StreamEvent::Frame{generation:1,sequence:idx as u64+1,received_ns:now*1_000_000+123,
                text:json!({"event_type":"book","asset_id":token,"market":config.condition_id,"timestamp":now.to_string(),
                    "bids":[{"price":"0.39","size":"8"},{"price":"0.40","size":"7"}],"asks":[{"price":"0.43","size":"6"}]}).to_string()};
            for b in &mut window.books {
                b.apply(std::slice::from_ref(&frame), now).unwrap();
            }
        }
        hub.lock().unwrap().windows.insert(key, window);
        let path =
            std::env::temp_dir().join(format!("wvm-manager-{}-{now}.sock", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let server = thread::spawn(move || {
            let mut conns = Vec::new();
            for _ in 0..2 {
                let (s, _) = listener.accept().unwrap();
                let hub = hub.clone();
                conns.push(thread::spawn(move || {
                    let _ = serve_conn(&hub, s);
                }));
            }
            for c in conns {
                c.join().unwrap();
            }
        });
        let reader =
            MarketStream::start_manager_pair(&config, ids, &path, Some(thread::current())).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let image = loop {
            if let Some(d) = reader.take_pair_depth().unwrap() {
                break d;
            }
            assert!(Instant::now() < deadline);
            thread::park_timeout(Duration::from_millis(2));
        };
        assert_eq!(image.legs[0].received_ns, now * 1_000_000 + 123);
        assert_eq!(image.legs[0].source_ms, now);
        let lease = reader
            .buy_lease(image.generation, 0, 4300, 6_000_000, false)
            .unwrap();
        assert!(lease.allows_current());
        head.lock().unwrap().seen = 3;
        assert!(!lease.allows_current());
        head.lock().unwrap().online = false;
        assert!(!lease.allows_current());
        drop(lease);
        drop(reader);
        server.join().unwrap();
        fs::remove_file(path).unwrap();
    }
}
