//! Expose explicit paper operations and stable exit codes. Invalid commands
//! fail before the runner starts. Rejected: implicit modes and config loading.
use pm_paper_pack::{
    config::Config,
    guard::Probes,
    registry::{self, RUNTIME_SHA},
    replay,
    runner::Exit,
};
use std::{ffi::OsString, io, path::Path, process::ExitCode};

fn main() -> ExitCode {
    match command(std::env::args_os().skip(1).collect()) {
        Ok(exit) => ExitCode::from(exit.code()),
        Err(error) => {
            eprintln!("pm-paper-pack: {error}");
            ExitCode::from(Exit::BadInput.code())
        }
    }
}

fn command(args: Vec<OsString>) -> io::Result<Exit> {
    match args.as_slice() {
        [command, path] if command == "check-config" => {
            let (config, _) = Config::read(Path::new(path))?;
            for entry in config.strategies {
                println!(
                    "{} {}",
                    entry.id,
                    if entry.enabled { "enabled" } else { "disabled" }
                );
            }
            Ok(Exit::Clean)
        }
        [command, path, events, state] if command == "replay" => {
            let (config, digest) = Config::read(Path::new(path))?;
            replay::run(
                &config,
                &digest,
                Path::new(events),
                Path::new(state),
                Probes::default(),
                RUNTIME_SHA,
            )
        }
        #[cfg(feature = "live")]
        [command, path] if command == "probe" => Ok(probe(Path::new(path))),
        #[cfg(not(feature = "live"))]
        [command, _] if command == "probe" => Err(io::Error::other("built without live feeds")),
        [command, path, state] if command == "serve" => serve(Path::new(path), Path::new(state)),
        [command, cards, file, config_option, config, runtime_option, sha, out_option, out]
            if command == "register"
                && config_option == "--config"
                && runtime_option == "--runtime-sha"
                && out_option == "--out" =>
        {
            let sha = sha
                .to_str()
                .ok_or_else(|| io::Error::other("invalid runtime SHA"))?;
            let (config, _) = Config::read(Path::new(config))?;
            for refusal in registry::register(
                &config,
                Path::new(cards),
                Path::new(file),
                sha,
                Path::new(out),
                registry::wall_ms()?,
            )? {
                eprintln!("RegistryRefuse {refusal}");
            }
            Ok(Exit::Clean)
        }
        _ => Err(io::Error::other(
            "expected check-config, replay, serve, probe or register",
        )),
    }
}

#[cfg(feature = "live")]
fn probe(path: &Path) -> Exit {
    use std::io::Write as _;
    let (report, exit) = match Config::read(path) {
        Ok((config, _)) => (pm_paper_pack::live::probe(&config), Exit::Clean),
        Err(error) => (
            serde_json::json!({"error":error.to_string()}),
            Exit::BadInput,
        ),
    };
    let mut stdout = io::stdout().lock();
    if serde_json::to_writer_pretty(&mut stdout, &report).is_ok() && writeln!(stdout).is_ok() {
        exit
    } else {
        Exit::BadInput
    }
}

#[cfg(feature = "live")]
fn serve(path: &Path, state: &Path) -> io::Result<Exit> {
    let (config, digest) = Config::read(path)?;
    pm_paper_pack::live::serve(&config, &digest, state)
}

#[cfg(not(feature = "live"))]
fn serve(_: &Path, _: &Path) -> io::Result<Exit> {
    Err(io::Error::other("built without live feeds"))
}
