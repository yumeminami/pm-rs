//! CLI exits on any error so a partially buffered operation cannot be reused.
fn main() -> std::process::ExitCode {
    match pm_engine::run(std::env::args().skip(1).collect()) {
        Ok(output) => {
            use std::io::Write;
            if writeln!(std::io::stdout().lock(), "{output}").is_ok() {
                std::process::ExitCode::SUCCESS
            } else {
                std::process::ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("{error}");
            if matches!(error, pm_engine::Error::Stop(_)) {
                std::process::ExitCode::from(78)
            } else {
                std::process::ExitCode::FAILURE
            }
        }
    }
}
