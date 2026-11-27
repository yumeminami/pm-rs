//! Serve the E1 venue on one loopback listener with serial, durable mutations.
use pm_mock_exchange::{api, http, log, state::State, Domain, Error, Result};
use std::{
    io::{self, Write},
    net::SocketAddrV4,
    path::PathBuf,
    process::ExitCode,
};

struct Config {
    addr: SocketAddrV4,
    state: PathBuf,
    log: PathBuf,
    domain: Domain,
    init: bool,
    idle: std::time::Duration,
    read: std::time::Duration,
}
fn config() -> Option<Config> {
    let (mut addr, mut state, mut log) = (None, None, None);
    let mut domain = Domain::default();
    let (mut init, mut idle, mut read) = (false, 2000, 2000);
    let mut args = std::env::args().skip(1);
    while let Some(key) = args.next() {
        if key == "--init" {
            init = true;
            continue;
        }
        let val = args.next()?;
        match key.as_str() {
            "--idle-timeout-ms" => idle = val.parse().ok()?,
            "--read-timeout-ms" => read = val.parse().ok()?,
            "--bind" => addr = Some(val.parse().ok()?),
            "--state" => state = Some(val.into()),
            "--log" => log = Some(val.into()),
            "--chain-id" => domain.chain_id = val.parse().ok()?,
            "--exchange" => domain.set_exchange(&val).ok()?,
            _ => return None,
        }
    }
    if idle == 0 || read == 0 {
        return None;
    }
    Some(Config {
        init,
        idle: std::time::Duration::from_millis(idle),
        read: std::time::Duration::from_millis(read),
        addr: addr?,
        state: state?,
        log: log?,
        domain,
    })
}
fn run(c: Config) -> Result<()> {
    let listener = http::listen(c.addr)?;
    let mut state = if c.init {
        State::init(&c.state, &c.domain)?
    } else {
        State::open(&c.state, &c.domain)?
    };
    println!("{}", listener.local_addr()?);
    io::stdout().flush()?;
    for stream in listener.incoming() {
        let mut stream = stream?;
        stream.set_read_timeout(Some(c.idle))?;
        stream.set_write_timeout(Some(c.read))?;
        let (method, path, intent, response, fatal) =
            match http::parse_socket(&stream, c.idle, c.read) {
                Ok(req) => {
                    log::attempt(&c.log, &req.method, &req.path, req.intent.as_deref())?;
                    let result = api::handle(&req, &mut state, &c.domain);
                    let (response, fatal) = match result {
                        Ok(r) => (r, None),
                        Err(e @ (Error::Snapshot(_, _) | Error::Io(_))) => (e.response(), Some(e)),
                        Err(e) => (e.response(), None),
                    };
                    (req.method, req.path, req.intent, response, fatal)
                }
                Err(e) => {
                    let response = e.response();
                    let (method, path, intent) = match e {
                        Error::Framing(m, p, i) => (m, p, i),
                        _ => ("-".into(), "-".into(), None),
                    };
                    log::attempt(&c.log, &method, &path, intent.as_deref())?;
                    if method == "POST" && path == "/order" {
                        state.record_post()?;
                    }
                    (method, path, intent, response, None)
                }
            };
        log::outcome(
            &c.log,
            &method,
            &path,
            intent.as_deref(),
            response.hash.as_deref(),
            response.status,
        )?;
        let written = http::write(&mut stream, &response);
        if let Some(e) = fatal {
            return Err(e);
        }
        if let Err(e) = written {
            eprintln!("response write failed: {e:?}");
        }
    }
    Ok(())
}
fn main() -> ExitCode {
    let Some(c) = config() else {
        eprintln!("Usage: pm-mock-exchange --bind 127.0.0.1:PORT --state PATH --log PATH [--init] [--idle-timeout-ms MS] [--read-timeout-ms MS] [--chain-id ID] [--exchange ADDRESS]");
        return ExitCode::from(2);
    };
    match run(c) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e:?}");
            ExitCode::FAILURE
        }
    }
}
