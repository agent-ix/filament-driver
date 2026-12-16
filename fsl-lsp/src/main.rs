// SPDX-License-Identifier: AGPL-3.0-or-later
//! The standard-I/O entry point for the FSL language server.

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    match fsl_lsp::run_stdio() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("fsl-lsp: {error}");
            ExitCode::FAILURE
        }
    }
}
