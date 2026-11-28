//! Small independent HTTP responder for receipt-reader process tests.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

pub struct Rpc {
    pub endpoint: String,
    calls: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Rpc {
    pub fn new(reading: Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let (calls, stop) = (
            Arc::new(Mutex::new(Vec::new())),
            Arc::new(AtomicBool::new(false)),
        );
        let (logged, done) = (calls.clone(), stop.clone());
        let worker = thread::spawn(move || {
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
                let mut first = String::new();
                if reader.read_line(&mut first).is_err() || !first.starts_with("POST ") {
                    continue;
                }
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':') {
                        if key.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().unwrap();
                        }
                    }
                }
                assert!(length <= 4096);
                let mut bytes = vec![0; length];
                if reader.read_exact(&mut bytes).is_err() {
                    continue;
                }
                let request: Value = serde_json::from_slice(&bytes).unwrap();
                logged.lock().unwrap().push(request.clone());
                let field = match request["method"].as_str().unwrap() {
                    "eth_chainId" => "chain",
                    "eth_getTransactionReceipt" => "receipt",
                    "eth_getBlockByNumber" if request["params"][0] == "finalized" => "finalized",
                    "eth_getBlockByNumber" if request["params"][0] == "0x64" => "canonical",
                    _ => "unknown",
                };
                if reading["delay"].as_bool() == Some(true) {
                    for _ in 0..350 {
                        if done.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                }
                let fallback =
                    json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32601}}).to_string();
                let body = reading[field].as_str().unwrap_or(&fallback);
                let status = reading["http_status"].as_u64().unwrap_or(200);
                let _=write!(stream,"HTTP/1.1 {status} test\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{body}",body.len());
            }
        });
        Self {
            endpoint: format!("http://{address}/rpc"),
            calls,
            stop,
            worker: Some(worker),
        }
    }
    pub fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }
}
impl Drop for Rpc {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}
pub fn reading(order_hash: &str, wallet: &str) -> Value {
    let all: Value =
        serde_json::from_str(include_str!("../../../../fixtures/ctf_v2_receipts.json")).unwrap();
    let mut reading = all["buy"]["readings"][0].clone();
    let mut receipt: Value = serde_json::from_str(reading["receipt"].as_str().unwrap()).unwrap();
    for log in receipt["result"]["logs"].as_array_mut().unwrap() {
        log["topics"][1] = json!(order_hash);
        log["topics"][2] = json!(format!(
            "0x{}{}",
            "00".repeat(12),
            wallet.trim_start_matches("0x")
        ));
    }
    reading["receipt"] = json!(receipt.to_string());
    reading
}
