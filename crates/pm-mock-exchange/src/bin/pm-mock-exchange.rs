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
}
fn config() -> Option<Config> {
    let (mut addr, mut state, mut log) = (None, None, None);
    let mut domain = Domain::default();
    let mut args = std::env::args().skip(1);
    while let Some(key) = args.next() {
        let val = args.next()?;
        match key.as_str() {
            "--bind" => addr = Some(val.parse().ok()?),
            "--state" => state = Some(val.into()),
            "--log" => log = Some(val.into()),
            "--chain-id" => domain.chain_id = val.parse().ok()?,
            "--exchange" => domain.set_exchange(&val).ok()?,
            _ => return None,
        }
    }
    Some(Config {
        addr: addr?,
        state: state?,
        log: log?,
        domain,
    })
}
fn run(c: Config) -> Result<()> {
    let listener = http::listen(c.addr)?;
    let mut state = State::open(&c.state)?;
    println!("{}", listener.local_addr()?);
    io::stdout().flush()?;
    for stream in listener.incoming() {
        let mut stream = stream?;
        let (method, path, intent, response, fatal) = match http::parse(&mut stream) {
            Ok(req) => {
                let result = api::handle(&req, &mut state, &c.domain);
                let (response, fatal) = match result {
                    Ok(r) => (r, None),
                    Err(e @ Error::Snapshot(_, _)) => (e.response(), Some(e)),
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
                (method, path, intent, response, None)
            }
        };
        let written = http::write(&mut stream, &response);
        log::append(
            &c.log,
            &method,
            &path,
            intent.as_deref(),
            response.hash.as_deref(),
            response.status,
        )?;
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
        eprintln!("Usage: pm-mock-exchange --bind 127.0.0.1:PORT --state PATH --log PATH [--chain-id ID] [--exchange ADDRESS]");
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
