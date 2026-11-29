//! Independent bounded public-data capture; no trading-account authority.
#[cfg(feature = "capture")]
mod capture;
mod format;
#[cfg(feature = "capture")]
mod log;
#[cfg(test)]
mod tests;
mod verify;

use std::{
    io::{Read, Write},
    path::Path,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn require(ok: bool, why: &'static str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(why.into())
    }
}
fn read_config(path: &Path) -> Result<format::Config> {
    require(
        std::fs::symlink_metadata(path)?.is_file(),
        "config file type",
    )?;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(16_385)
        .read_to_end(&mut bytes)?;
    require(bytes.len() <= 16_384, "config size")?;
    let config: format::Config = serde_json::from_slice(&bytes)?;
    config.validate()?;
    Ok(config)
}
pub fn run() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["verify", dir] => {
            let report = verify::inspect(Path::new(dir), None)?;
            println!("{}", serde_json::to_string(&report)?);
            require(report.complete, "capture incomplete: missing end record")
        }
        ["export", dir, output] => {
            let dir = std::fs::canonicalize(dir)?;
            let output = Path::new(output);
            let parent = std::fs::canonicalize(output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")))?;
            require(!parent.starts_with(&dir), "export must be outside capture directory")?;
            let report = verify::inspect(&dir, None)?;
            require(report.complete, "capture incomplete: missing end record")?;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)] {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = std::io::BufWriter::with_capacity(64 * 1024, options.open(output)?);
            let result = (|| -> Result<()> {
                let checked = verify::inspect(&dir, Some(&mut file))?;
                require(checked == report, "capture changed during export")?;
                file.flush()?;
                file.get_ref().sync_all()?;
                Ok(())
            })();
            if result.is_err() { let _ = std::fs::remove_file(output); }
            result?;
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
        ["check-config", file] => {
            read_config(Path::new(file))?;
            println!("config valid");
            Ok(())
        }
        #[cfg(feature = "capture")]
        ["record", dir, config] => capture::run(Path::new(dir), read_config(Path::new(config))?, None),
        #[cfg(feature = "capture")]
        ["record", dir, config, credentials] => capture::run(Path::new(dir), read_config(Path::new(config))?, Some(Path::new(credentials))),
        _ => Err("usage: pm-recorder verify DIR | export DIR FILE | check-config FILE | record NEW_DIR CONFIG [PRIVATE_REFERENCE_CREDENTIALS] (record requires --features capture)".into()),
    }
}
