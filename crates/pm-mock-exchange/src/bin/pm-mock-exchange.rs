//! Usage: pm-mock-exchange --bind 127.0.0.1:0 --state PATH --log PATH [--chain-id ID] [--exchange ADDRESS].
//! The implemented server will print its bound address as one line on stdout.
use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("Usage: pm-mock-exchange --bind 127.0.0.1:PORT --state PATH --log PATH [--chain-id ID] [--exchange ADDRESS]");
    eprintln!("Server unavailable in the design skeleton.");
    ExitCode::from(2)
}
