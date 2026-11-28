//! CLI exits on any error so a partially buffered operation cannot be reused.
fn main() -> std::process::ExitCode {
    match pm_engine::run(std::env::args().skip(1).collect()) {
        Ok(output) => {
            println!("{output}");
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
