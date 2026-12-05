//! Explicit operator commands. A STOP latch does not cancel existing orders.
use pm_ctl::{Action, Request};
use std::{io::Read, path::Path, process::ExitCode};
mod btc5_watch;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn now() -> Result<u64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs())
}
fn latch_operation(
    mut operation: impl FnMut() -> std::result::Result<(), pm_journal::StopError>,
) -> Result<()> {
    let deadline = std::time::Instant::now()
        .checked_add(std::time::Duration::from_secs(2))
        .ok_or("stop deadline")?;
    loop {
        match operation() {
            Ok(()) => return Ok(()),
            // Busy means the exclusive lock was never acquired: no mutation ran.
            Err(pm_journal::StopError::Busy) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10))
            }
            Err(error) => return Err(error.into()),
        }
    }
}
fn run(args: &[String]) -> Result<bool> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["watch-btc5", socket] => {
            btc5_watch::run(Path::new(socket))?;
            return Ok(true);
        }
        ["stop", root, id, reason] => {
            let directory = pm_journal::StopDirectory::new(Path::new(root))?;
            let record = pm_journal::StopRecord::new(id, now()?, reason)?;
            latch_operation(|| directory.publish(&record))?;
            println!(
                "{}",
                serde_json::json!({"latched":true,"stop_id":id,"orders_canceled":false})
            );
            return Ok(true);
        }
        ["clear-stop", root, id, approval] => {
            let directory = pm_journal::StopDirectory::new(Path::new(root))?;
            let at = now()?;
            latch_operation(|| directory.clear_approved(id, approval, at))?;
            println!(
                "{}",
                serde_json::json!({"latched":false,"restart_and_resume_required":true})
            );
            return Ok(true);
        }
        ["stop-status", root] => {
            let stop = pm_journal::StopDirectory::new(Path::new(root))?.status()?;
            println!(
                "{}",
                match stop {
                    Some(s) =>
                        serde_json::json!({"latched":true,"stop_id":s.id(),"at":s.at(),"reason":s.reason()}),
                    None => serde_json::json!({"latched":false}),
                }
            );
            return Ok(true);
        }
        _ => {}
    }
    let (path, session, request_id, action) = match args.as_slice() {
        ["info", path] => (*path, 0, format!("info-{}", std::process::id()), Action::Info),
        ["redeem-requests", path] => (*path, 0, format!("redeem-{}", std::process::id()), Action::RedeemRequests),
        ["paired-parameters", path] => (*path, 0, format!("params-{}", std::process::id()), Action::PairedParameters),
        ["auto-parameters", path] => (*path, 0, format!("params-{}", std::process::id()), Action::AutoParameters),
        [command, path, session, id, tail @ ..] => {
            let action = match (*command, tail) {
                ("pause", [reason]) => Action::Pause { reason: (*reason).into() },
                ("resume", [approval]) => Action::Resume { approval: (*approval).into() },
                ("resume-balances", [approval, instrument]) => Action::ResumeBalances {approval: (*approval).into(), instrument: Some((*instrument).into())},
                ("resume-balances", [approval]) => Action::ResumeBalances { approval: (*approval).into(), instrument: None },
                ("shutdown", [reason]) => Action::Shutdown { reason: (*reason).into() },
                ("cancel", [order]) => Action::Cancel { id: order.parse()? },
                ("cancel-all", []) => Action::CancelAll,
                ("redeem-result", [redemption, transaction, approval]) => Action::RedeemResult {
                    redemption: (*redemption).into(), transaction: (*transaction).into(), approval: (*approval).into(),
                },
                ("paper-resolve", [payout, reference]) => Action::PaperResolve { payout_pips: payout.parse()?, reference: (*reference).into() },
                ("paired-configure" | "auto-configure", [expected, file]) => {
                    let mut bytes = Vec::new();
                    std::fs::File::open(file)?.take(8193).read_to_end(&mut bytes)?;
                    if bytes.len() > pm_ctl::PAIRED_DOCUMENT_LIMIT { return Err("parameters too large".into()); }
                    let expected = (*expected).into();
                    let document = String::from_utf8(bytes)?;
                    if *command == "auto-configure" { Action::AutoConfigure { expected, document } }
                    else { Action::PairedConfigure { expected, document } }
                }
                ("place", [file]) => {
                    let mut bytes = Vec::new();
                    std::fs::File::open(file)?.take(16_385).read_to_end(&mut bytes)?;
                    if bytes.len() > 16_384 { return Err("input too large".into()); }
                    Action::Place { input: serde_json::from_slice(&bytes)? }
                }
                _ => return Err("unknown control command/arguments".into()),
            };
            (*path, session.parse()?, (*id).into(), action)
        }
        _ => return Err("info SOCKET | watch-btc5 SOCKET | auto-parameters SOCKET | auto-configure SOCKET SESSION REQUEST_ID EXPECTED_SHA256 FILE | paired-parameters SOCKET | paired-configure SOCKET SESSION REQUEST_ID EXPECTED_SHA256 FILE | COMMAND SOCKET SESSION REQUEST_ID [ARG] | stop ROOT ID REASON | clear-stop ROOT ID APPROVAL | stop-status ROOT".into()),
    };
    let response = pm_ctl::call(
        Path::new(path),
        &Request {
            version: 1,
            session,
            request_id,
            action,
        },
    )?;
    println!("{}", serde_json::to_string(&response)?);
    Ok(response.ok)
}
fn main() -> ExitCode {
    match run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
