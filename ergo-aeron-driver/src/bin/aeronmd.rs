//! Aeron's own `aeronmd` program, compiled into the driver library: same arguments, properties
//! loading, signals and exit status as the C executable.

use std::process::ExitCode;

fn main() -> ExitCode {
    match ergo_aeron::run_aeronmd(std::env::args_os()) {
        Ok(status) => ExitCode::from(status as u8),
        Err(error) => {
            eprintln!("aeronmd: {error}");
            ExitCode::FAILURE
        }
    }
}
