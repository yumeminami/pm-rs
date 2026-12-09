//! Read-only health endpoints for the existing Dashboard and local operators.
use super::{now_ms, Hub, IoOptions, DEPTH_MS, WINDOW_S};
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::Arc,
    thread,
    time::Duration,
};

struct Status {
    now: u64,
    revision: u64,
    book_ages_ms: [Option<u64>; 2],
}

impl Status {
    fn read(hub: &Hub) -> crate::Result<Self> {
        let now = now_ms()?;
        let current_s = (now / 1_000 / WINDOW_S).saturating_mul(WINDOW_S);
        let state = hub.lock()?;
        let book_ages_ms = ["BTC5", "ETH5"].map(|series| {
            let window = state.windows.get(&format!("{series}/{current_s}"))?;
            let [up, down] = &window.books;
            let received = up.received_ms?.min(down.received_ms?);
            now.checked_sub(received)
        });
        Ok(Self {
            now,
            revision: state.revision,
            book_ages_ms,
        })
    }

    fn ready(&self) -> bool {
        self.book_ages_ms
            .iter()
            .all(|age| age.is_some_and(|age| age <= DEPTH_MS))
    }
}

fn handle(hub: &Hub, stream: &mut TcpStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(350)))?;
    stream.set_write_timeout(Some(Duration::from_millis(350)))?;
    let mut request = BufReader::new(stream.try_clone()?.take(8_192));
    let mut line = String::new();
    request.read_line(&mut line)?;
    let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
    let valid = line.starts_with("GET ");
    loop {
        line.clear();
        if request.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }
    let status = Status::read(hub).map_err(io::Error::other)?;
    let ready = status.ready();
    let (code, mime, body) = match (valid, path.as_str()) {
        (true, "/healthz" | "/readyz") => {
            let ok = path == "/healthz" || ready;
            let seconds = super::fixed(status.now, 1_000, 3);
            let readiness_reasons: &[&str] = if ready {
                &[]
            } else {
                &["public_books_not_fresh"]
            };
            let result = json!({
                "ok": ok, "live": true, "ready": ready, "manager_tick": seconds, "ts": seconds,
                "pid": std::process::id(), "loop_ok": true, "strategies": 0,
                "source": "rust-paper-feed", "revision": status.revision,
                "readiness_reasons": readiness_reasons,
                "book_age_ms": {"BTC5":status.book_ages_ms.first().copied().flatten(),
                                "ETH5":status.book_ages_ms.get(1).copied().flatten()},
            });
            (
                if ok {
                    "200 OK"
                } else {
                    "503 Service Unavailable"
                },
                "application/json",
                result.to_string(),
            )
        }
        (true, "/metrics") => {
            let mut body = format!(
                "polybot_paper_feed_revision {}\npolybot_manager_strategies 0\n",
                status.revision
            );
            for (series, age) in ["BTC5", "ETH5"].into_iter().zip(status.book_ages_ms) {
                if let Some(age) = age.and_then(|age| super::fixed(age, 1_000, 3)) {
                    body.push_str(&format!("polybot_book_age{{series=\"{series}\"}} {age}\n"));
                }
            }
            ("200 OK", "text/plain; version=0.0.4", body)
        }
        _ => ("404 Not Found", "text/plain", String::new()),
    };
    write!(stream, "HTTP/1.1 {code}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

pub(super) fn start(hub: Arc<Hub>, options: IoOptions<'_>) -> io::Result<()> {
    let listener = TcpListener::bind(options.health_addr)?;
    thread::Builder::new()
        .name("paper-feed-health".into())
        .spawn({
            let hub = Arc::clone(&hub);
            move || {
                for stream in listener.incoming().flatten() {
                    let _ = handle(&hub, &mut { stream });
                }
            }
        })?;
    let path = options.state_file.to_path_buf();
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    thread::Builder::new()
        .name("paper-feed-state".into())
        .spawn(move || loop {
            let write = || -> std::result::Result<(), Box<dyn std::error::Error>> {
                let status = Status::read(&hub)?;
                let file = OpenOptions::new()
                    .create(true)
                    .truncate(true)
                    .write(true)
                    .open(&temporary)?;
                serde_json::to_writer(
                    file,
                    &json!({
                        "pid": std::process::id(), "ts": status.now / 1_000,
                        "source": "rust-paper-feed", "revision": status.revision,
                        "loaded": {}, "decisions": {}, "quarantined": [], "cl_feed": {},
                    }),
                )?;
                fs::rename(&temporary, &path)?;
                Ok(())
            };
            if let Err(error) = write() {
                eprintln!("PAPER FEED | state | {error}");
            }
            thread::sleep(Duration::from_secs(2));
        })?;
    Ok(())
}
