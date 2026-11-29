//! CLI exit policy; the program library owns capture and inspection.
fn main() {
    if let Err(error) = pm_recorder::run() {
        eprintln!("pm-recorder: {error}");
        std::process::exit(1);
    }
}
