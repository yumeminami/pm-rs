//! Mirror validated absolute snapshots; always consult the source watermark at send time.
use super::*;
use crate::manager::ManagerFeed;
use serde::Deserialize;
use serde_json::json;
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    cursor: [u64; 3],
    depth: Option<PairDepth>,
}

pub(super) struct Verifier {
    feed: Mutex<ManagerFeed>,
    tokens: [String; 2],
}
impl Verifier {
    pub(super) fn current(&self, cursor: [u64; 3]) -> bool {
        let Ok(mut feed) = self.feed.try_lock() else {
            return false;
        };
        let request = json!({"method":"wvm_head", "up_token":self.tokens[0],
            "down_token":self.tokens[1], "cursor":cursor});
        feed.request::<bool>(request).unwrap_or(false)
    }
}

fn validate(pair: &PairDepth, bindings: &[BookBinding; 2], cursor: [u64; 3]) -> Result<()> {
    crate::require(
        !cursor.contains(&0) && pair.generation == cursor[1] && pair.sequence == cursor[2],
        "Manager execution cursor",
    )?;
    for (image, binding) in pair.legs.iter().zip(bindings) {
        // Validate the Manager's identity and depth levels before making them available to the worker.
        let mut tracker = BookTracker::new(binding.clone())?;
        tracker.install_depth_image(image, pair.generation, pair.sequence)?;
        crate::require(
            image.asks.windows(2).all(|v| v[0].0 < v[1].0)
                && image.bids.windows(2).all(|v| v[0].0 < v[1].0),
            "Manager execution depth order",
        )?;
    }
    Ok(())
}

impl MarketStream {
    pub fn start_manager_pair(
        config: &StreamConfig,
        ids: [InstrumentId; 2],
        path: &Path,
        wake: Option<std::thread::Thread>,
    ) -> Result<Self> {
        crate::require(
            ids[0] != ids[1] && path.is_absolute(),
            "Manager execution source",
        )?;
        let [up, down] = ids;
        let mut bindings = [config.binding(up)?, config.binding(down)?];
        for b in &mut bindings {
            b.version = 2;
        }
        let token = |id: InstrumentId| {
            id.write_decimal(&mut [0; 78])
                .map(str::to_owned)
                .map_err(|_| Error::Field("Manager execution token"))
        };
        let tokens = [token(up)?, token(down)?];
        let verifier = Arc::new(Verifier {
            feed: Mutex::new(ManagerFeed::for_execution(path)),
            tokens,
        });
        let mut feed = ManagerFeed::for_execution(path);
        let (tx, rx) = mpsc::sync_channel(1);
        let head = Arc::new(Mutex::new(ConnectionStatus::default()));
        let view = Arc::new(Mutex::new(Publication::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (status, output, halt) = (head.clone(), view.clone(), stop.clone());
        let run = move || {
            let mut after: Option<[u64; 3]> = None;
            let mut generation = 0_u64;
            while !halt.load(Ordering::Acquire) {
                let reset = matches!(rx.try_recv(), Ok(Control::Reset(id)) if id == generation);
                let result = if reset {
                    Ok(None)
                } else {
                    let request = json!({"method":"wvm_pair", "up_token":verifier.tokens[0],
                        "down_token":verifier.tokens[1], "after":after});
                    feed.request::<Option<Reply>>(request)
                };
                let failed = result.is_err();
                let reply = result.ok().flatten();
                if reply
                    .as_ref()
                    .is_some_and(|r| r.depth.is_none() && after == Some(r.cursor))
                {
                    continue;
                }
                let valid = reply.and_then(|r| {
                    let mut depth = r.depth?;
                    validate(&depth, &bindings, r.cursor).ok()?;
                    let same_connection = after.is_some_and(|old| old[..2] == r.cursor[..2]);
                    if same_connection && after.is_some_and(|old| r.cursor[2] <= old[2]) {
                        return None;
                    }
                    if !same_connection {
                        generation = generation.checked_add(1)?;
                    }
                    depth.generation = generation;
                    Some((r.cursor, depth))
                });
                let Ok(mut p) = output.lock() else {
                    break;
                };
                let Ok(mut h) = status.lock() else {
                    break;
                };
                let was_online = h.online;
                if let Some((cursor, depth)) = valid {
                    p.applied = depth.sequence;
                    p.latest = Some(Arc::new(depth));
                    p.manager = Some((verifier.clone(), cursor));
                    p.stats.generation = generation;
                    *h = ConnectionStatus {
                        generation,
                        online: true,
                        seen: cursor[2],
                        fault: None,
                    };
                    after = Some(cursor);
                } else {
                    after = None;
                    p.latest = None;
                    p.manager = None;
                    *h = ConnectionStatus {
                        generation,
                        online: false,
                        seen: 0,
                        fault: Some("manager-pair-unavailable".into()),
                    };
                }
                drop(h);
                drop(p);
                if was_online || after.is_some() {
                    if let Some(wake) = &wake {
                        wake.unpark();
                    }
                }
                if failed {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            let _ = update(&status, generation, false, Some("manager-stopped"));
        };
        let worker = std::thread::Builder::new()
            .name("wvm-manager-pair".into())
            .spawn(run)
            .map_err(|_| Error::Transport("Manager execution reader"))?;
        Ok(Self {
            requests: Some(tx),
            events: mpsc::channel().1,
            status: head,
            join: None,
            latest: Some((
                PairReader {
                    view,
                    worker: Some(worker),
                },
                stop,
            )),
        })
    }
}
