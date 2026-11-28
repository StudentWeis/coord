//! CLI entrypoint for `coord`.

use std::process::ExitCode;

fn main() -> ExitCode {
    agent_coord::run()
}
