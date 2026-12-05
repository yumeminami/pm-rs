//! A read-only worker for the Dashboard. Requests never run on its HTTP threads.
use pm_feeds::outcome_venues::{hyperliquid, now_ms, okx, Snapshot};
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::Path,
    time::Duration,
};

#[derive(Serialize)]
struct Reading {
    status: &'static str,
    detail: Option<String>,
    snapshot: Option<Snapshot>,
}

impl Reading {
    fn update(prior: Self, result: pm_feeds::Result<Option<Snapshot>>) -> Self {
        match result {
            Ok(snapshot) => Self {
                status: if snapshot.is_some() {
                    "available"
                } else {
                    "no_market"
                },
                detail: None,
                snapshot,
            },
            Err(error) => Self {
                status: "unavailable",
                detail: Some(error.to_string()),
                snapshot: prior.snapshot,
            },
        }
    }

    fn empty() -> Self {
        Self {
            status: "unavailable",
            detail: None,
            snapshot: None,
        }
    }
}

#[derive(Serialize)]
struct Monitor {
    version: u8,
    observed_at_ms: u64,
    okx: Reading,
    hyperliquid: Reading,
}

fn publish(path: &Path, data: &Monitor) -> Result<(), Box<dyn std::error::Error>> {
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let mut writer = BufWriter::new(File::options().write(true).create_new(true).open(&temp)?);
        serde_json::to_writer(&mut writer, data)?;
        writer.flush()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let (path, once) = match args.as_slice() {
        [path] => (Path::new(path), false),
        [path, once] if once == "--once" => (Path::new(path), true),
        _ => return Err("usage: pm-outcome-monitor SNAPSHOT.json [--once]".into()),
    };
    let mut state = Monitor {
        version: 1,
        observed_at_ms: 0,
        okx: Reading::empty(),
        hyperliquid: Reading::empty(),
    };
    loop {
        let (okx_read, hyper_read) = std::thread::scope(|scope| {
            let left = scope.spawn(|| okx(std::env::var_os("OKX_PUBLIC_PROXY").as_deref()));
            let right = hyperliquid();
            let left = left.join().map_err(|_| "OKX snapshot worker stopped")?;
            Ok::<_, &'static str>((left, right))
        })?;
        state.okx = Reading::update(state.okx, okx_read);
        state.hyperliquid = Reading::update(state.hyperliquid, hyper_read);
        state.observed_at_ms = now_ms()?;
        publish(path, &state)?;
        if once {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(3));
    }
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
