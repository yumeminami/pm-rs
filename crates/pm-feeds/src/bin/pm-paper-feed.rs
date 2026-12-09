//! Rust market-data manager for calibrated Paper accounts.
#[cfg(all(unix, feature = "market-stream"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use pm_feeds::paper_feed::{self, IoOptions};
    use std::path::Path;

    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let (path, options) = match args.as_slice() {
        [path] => (Path::new(path), None),
        [path, state, address] => {
            let health_addr = address.to_str().ok_or("invalid health address")?.parse()?;
            (
                Path::new(path),
                Some(IoOptions {
                    state_file: Path::new(state),
                    health_addr,
                }),
            )
        }
        _ => return Err("usage: pm-paper-feed SOCKET [STATE_FILE HEALTH_ADDR]".into()),
    };
    paper_feed::serve(path, options)?;
    Ok(())
}

#[cfg(not(all(unix, feature = "market-stream")))]
fn main() {
    eprintln!("pm-paper-feed requires Unix and the market-stream feature");
    std::process::exit(2);
}
