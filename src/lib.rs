pub mod cli;
pub mod db;
pub mod error;
pub mod guardrail;
pub mod model;
pub mod ops;
pub mod path_scope;
pub mod protocol;

pub fn main_entry() -> std::process::ExitCode {
    std::process::ExitCode::from(cli::run_from(std::env::args_os()) as u8)
}
