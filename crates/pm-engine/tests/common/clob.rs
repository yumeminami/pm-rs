//! Independent GET server. Test credentials are public and request capture never
//! leaves the test process. Socket timeouts and a stop flag bound shutdown.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};
pub struct Clob {
    pub endpoint: String,
    calls: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Clob {
    pub fn new(replies: Vec<(u16, String)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (logged, done) = (calls.clone(), stop.clone());
        let worker = thread::spawn(move || {
            let mut replies = VecDeque::from(replies);
            while !done.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                // BSD accept inherits the listener's nonblocking flag. This
                // fixture uses blocking reads with explicit socket deadlines.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    request.push_str(&line);
                    if line == "\r\n" || request.len() > 8192 {
                        break;
                    }
                }
                logged.lock().unwrap().push(request);
                let (status, body) = replies
                    .pop_front()
                    .unwrap_or((500, "no queued test response".into()));
                let _=write!(stream,"HTTP/1.1 {status} test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
            }
        });
        Self {
            endpoint,
            calls,
            stop,
            worker: Some(worker),
        }
    }
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}
impl Drop for Clob {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}
pub fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../../fixtures/discovery_auth.json")).unwrap()
}
pub fn row(order: &str, wallet: &str, id: &str, size: &str) -> Value {
    json!({"id":id,"taker_order_id":order,"asset_id":"1234","side":"BUY","size":size,
        "price":"0.4","status":"TRADE_STATUS_MINED","match_time":"1700000000",
        "owner":"discovery-public-test-owner","maker_address":wallet,"trader_side":"TAKER",
        "transaction_hash":format!("0x{}","33".repeat(32)),"maker_orders":[],
        "unknown_secret":"discovery-public-test-passphrase"})
}
pub fn page(rows: Vec<Value>, cursor: &str) -> (u16, String) {
    (
        200,
        json!({"limit":100,"count":rows.len(),"next_cursor":cursor,"data":rows}).to_string(),
    )
}
