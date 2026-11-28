//! Independent mutable JSON-RPC peer. Only public synthetic data is captured.
use super::*;
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{atomic::AtomicBool, Arc, Mutex},
};
pub struct Rpc {
    pub endpoint: String,
    settings: Arc<Mutex<Value>>,
    calls: Arc<Mutex<Vec<Value>>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
fn hash(height: u64) -> String {
    format!("0x{height:064x}")
}
impl Rpc {
    pub fn new(head: u64) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!(
            "http://{}/rpc?key=public-provider-secret-canary",
            listener.local_addr().unwrap()
        );
        listener.set_nonblocking(true).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let settings = Arc::new(Mutex::new(
            json!({"head":head,"cash":10_000_000,"shares":0,"timestamp":now-10,"allowance":"ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff","adapter_allowance":"ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff","approved":1,"adapter_approved":1,"code":"0x6000","signature_valid":true}),
        ));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (data, logged, done) = (settings.clone(), calls.clone(), stop.clone());
        let worker = thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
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
                for _ in 0..32 {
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
                let call: Value = serde_json::from_slice(&bytes).unwrap();
                logged.lock().unwrap().push(call.clone());
                let config = data.lock().unwrap().clone();
                let id = call["id"].as_u64().unwrap();
                let fail = config["fail_id"].as_u64() == Some(id);
                let fault = if fail {
                    config["fault"].as_str().unwrap_or("")
                } else {
                    ""
                };
                let delay = if fault == "timeout" {
                    3_500
                } else {
                    config["delay_ms"].as_u64().unwrap_or(0)
                };
                for _ in 0..delay.div_ceil(10) {
                    if done.load(Ordering::Relaxed) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                let result = match call["method"].as_str().unwrap() {
                    "eth_chainId" => json!(if fault == "wrong_chain" {
                        "0x1"
                    } else {
                        "0x89"
                    }),
                    "eth_getBlockByNumber" => {
                        assert_eq!(call["params"][1], false);
                        let height = if call["params"][0] == "finalized" {
                            config["head"].as_u64().unwrap()
                        } else {
                            u64::from_str_radix(
                                call["params"][0]
                                    .as_str()
                                    .unwrap()
                                    .strip_prefix("0x")
                                    .unwrap(),
                                16,
                            )
                            .unwrap()
                        };
                        json!({"number":format!("0x{height:x}"),"hash":config["hash"].as_str().map(str::to_owned).unwrap_or_else(||hash(height)),"timestamp":format!("0x{:x}",config["timestamp"].as_u64().unwrap()),"unknown_secret":"public-provider-secret-canary"})
                    }
                    "eth_getCode" => {
                        assert_eq!(call["params"][1]["requireCanonical"], true);
                        config["code"].clone()
                    }
                    "eth_call" => {
                        assert_eq!(call["params"][1]["requireCanonical"], true);
                        let data = call["params"][0]["data"].as_str().unwrap();
                        let selector = data.get(2..10).unwrap();
                        if selector == "1626ba7e" {
                            assert_eq!(
                                data.len(),
                                if config["session"] == true { 1162 } else { 842 }
                            );
                            assert_eq!(call["params"][0]["from"], pm_venue::CTF_EXCHANGE);
                            json!(if config["signature_valid"] == true {
                                format!("0x1626ba7e{}", "00".repeat(28))
                            } else {
                                format!("0xffffffff{}", "00".repeat(28))
                            })
                        } else if selector == "dd62ed3e" {
                            assert_eq!(call["params"][0]["to"], pm_venue::PUSD_TOKEN);
                            let field = if id == 6 {
                                "adapter_allowance"
                            } else {
                                "allowance"
                            };
                            json!(format!("0x{}", config[field].as_str().unwrap()))
                        } else if selector == "e985e9c5" {
                            assert_eq!(call["params"][0]["to"], pm_venue::CTF_TOKEN);
                            let field = if id == 7 {
                                "adapter_approved"
                            } else {
                                "approved"
                            };
                            json!(format!("0x{:064x}", config[field].as_u64().unwrap()))
                        } else {
                            let field = match call["params"][0]["to"].as_str().unwrap() {
                                pm_venue::PUSD_TOKEN => "cash",
                                pm_venue::CTF_TOKEN => "shares",
                                _ => panic!("unexpected contract"),
                            };
                            json!(format!("0x{:064x}", config[field].as_u64().unwrap()))
                        }
                    }
                    _ => panic!("unexpected RPC method"),
                };
                let body=match fault {
                    "garbage"=>"public-provider-secret-canary".into(),
                    "error"=>json!({"jsonrpc":"2.0","id":id,"error":{"code":-1,"message":"public-provider-secret-canary"}}).to_string(),
                    "oversized"=>"x".repeat(70_000),
                    _=>json!({"jsonrpc":"2.0","id":id,"result":result}).to_string(),
                };
                let status = if fault == "http" { 503 } else { 200 };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body.as_bytes());
            }
        });
        Self {
            endpoint,
            settings,
            calls,
            stop,
            worker: Some(worker),
        }
    }
    pub fn set(&self, changes: Value) {
        self.settings
            .lock()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .extend(changes.as_object().unwrap().clone());
    }
    pub fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }
}
impl Drop for Rpc {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap();
    }
}
pub fn config(s: &Scenario, a: &Rpc, b: &Rpc) -> PathBuf {
    // Construction may straddle a wall-clock second. Both witnesses describe
    // the same block timestamp, independent of fixture startup timing.
    b.set(json!({"timestamp":a.settings.lock().unwrap()["timestamp"]}));
    let path = s.dir.join("balances.json");
    fs::write(
        &path,
        json!({"providers":[a.endpoint,b.endpoint]}).to_string(),
    )
    .unwrap();
    path
}
