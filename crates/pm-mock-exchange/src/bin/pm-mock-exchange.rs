//! Serve the E1 venue on one loopback listener with serial, durable mutations.
use pm_mock_exchange::{
    api, http,
    knobs::{FirstRead, Knobs},
    log,
    state::State,
    Domain, Error, Result,
};
use std::{
    io::{self, ErrorKind, Read, Write},
    net::SocketAddrV4,
    path::PathBuf,
    process::ExitCode,
};

struct Config {
    knobs: Knobs,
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
    let mut knobs = Knobs::default();
    let mut args = std::env::args().skip(1);
    while let Some(key) = args.next() {
        match key.as_str() {
            "--init" => init = true,
            "--idle-timeout-ms" => idle = args.next()?.parse().ok()?,
            "--read-timeout-ms" => read = args.next()?.parse().ok()?,
            "--bind" => addr = Some(args.next()?.parse().ok()?),
            "--state" => state = Some(args.next()?.into()),
            "--log" => log = Some(args.next()?.into()),
            "--chain-id" => domain.chain_id = args.next()?.parse().ok()?,
            "--signing-version" => domain.version = args.next()?.parse().ok()?,
            "--exchange" => domain.set_exchange(&args.next()?).ok()?,
            "--drop-reply" => knobs.drop_reply = true,
            "--hold-until" => knobs.hold_until = Some(args.next()?.into()),
            "--list-lag" => knobs.list_lag = args.next()?.parse().ok()?,
            "--s5d" => knobs.s5d = true,
            "--s5c" => {
                knobs.s5c = Some(match args.next()?.as_str() {
                    "404" => FirstRead::NotFound,
                    "null" => FirstRead::Null,
                    _ => return None,
                })
            }
            "--get-null" => knobs.get_null = true,
            "--fill-during-cancel" => knobs.fill_during_cancel = true,
            "--fill-during-cancel-partial" => knobs.fill_during_cancel_partial = true,
            "--invalid-status" => knobs.invalid_status = true,
            "--user-scoped-404" => knobs.user_scoped_404 = true,
            _ => return None,
        }
    }
    if idle == 0
        || read == 0
        || !matches!(domain.version, 2 | 3)
        || (knobs.fill_during_cancel && knobs.fill_during_cancel_partial)
    {
        return None;
    }
    Some(Config {
        knobs,
        init,
        idle: std::time::Duration::from_millis(idle),
        read: std::time::Duration::from_millis(read),
        addr: addr?,
        state: state?,
        log: log?,
        domain,
    })
}
fn write_after_gate(
    gate: &std::path::Path,
    stream: &mut std::net::TcpStream,
    response: &http::Response,
) -> Result<()> {
    stream.set_nonblocking(true)?;
    loop {
        // This connection serves one request. Drain trailing bytes so they cannot mask EOF.
        match stream.read(&mut [0; 4096]) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e) => match e.kind() {
                ErrorKind::ConnectionReset | ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof => {
                    return Ok(())
                }
                ErrorKind::WouldBlock | ErrorKind::Interrupted => {}
                _ => return Err(e.into()),
            },
        }
        if gate.try_exists()? {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    stream.set_nonblocking(false)?;
    http::write(stream, response)
}

fn run(mut c: Config) -> Result<()> {
    let mut lock_path = c.state.as_os_str().to_owned();
    lock_path.push(".lock");
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    // On Unix this calls flock(LOCK_EX | LOCK_NB). Keep the fd across snapshot renames.
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Err(Error::StateLocked),
        Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
    }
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
                    let result = api::handle(&req, &mut state, &c.domain, &mut c.knobs);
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
        let mutation_reply = path == "/order"
            && matches!(method.as_str(), "POST" | "DELETE")
            && response.status == 200;
        let dropped = mutation_reply && c.knobs.drop_reply;
        log::outcome(
            &c.log,
            &method,
            &path,
            intent.as_deref(),
            response.hash.as_deref(),
            response.status,
            dropped,
        )?;
        if dropped {
            continue;
        }
        if let Some(gate) = c.knobs.hold_until.as_ref().filter(|_| mutation_reply) {
            if !gate.try_exists()? {
                let gate = gate.clone();
                std::thread::Builder::new().spawn(move || {
                    if let Err(e) = write_after_gate(&gate, &mut stream, &response) {
                        eprintln!("held reply failed: {e:?}");
                    }
                })?;
                continue;
            }
        }
        if let Err(e) = http::write(&mut stream, &response) {
            eprintln!("response write failed: {e:?}");
        }
        if let Some(e) = fatal {
            return Err(e);
        }
    }
    Ok(())
}
fn main() -> ExitCode {
    let Some(c) = config() else {
        eprintln!("Usage: pm-mock-exchange --bind 127.0.0.1:PORT --state PATH --log PATH [--init] [--idle-timeout-ms MS] [--read-timeout-ms MS] [--chain-id ID] [--signing-version 2|3] [--exchange ADDRESS] [--drop-reply] [--hold-until PATH] [--list-lag SECS] [--s5c 404|null] [--s5d] [--get-null] [--fill-during-cancel | --fill-during-cancel-partial] [--invalid-status] [--user-scoped-404]");
        return ExitCode::from(2);
    };
    match run(c) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::StateLocked) => {
            eprintln!("state locked by another mock");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("{e:?}");
            ExitCode::FAILURE
        }
    }
}
