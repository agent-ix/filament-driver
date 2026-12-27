// SPDX-License-Identifier: AGPL-3.0-or-later
//! Entry point for the user-facing `fsl` executable.

mod analyze_provider;
#[allow(
    dead_code,
    reason = "FR-331 request members await the remaining FSL projection support"
)]
mod backend_provider;
mod cli;
mod clocks;
mod composition_text;
mod extension_set;
mod frame_replay;
mod native_text;
mod options;
#[allow(
    dead_code,
    reason = "QSL-2986: monitor preparation wiring is blocked on a MonitorTarget input in native-monitor/1 (FSL and driver); it remains tracked under QSL-2986"
)]
mod preparation;
mod process_provider;
mod provider_config;
mod signals;
#[cfg(test)]
mod test_support;
mod usage_error;

fn main() -> std::process::ExitCode {
    if let Some(status) = fsl_command::dispatch_lean_inspection(std::env::args_os().skip(1)) {
        return status;
    }
    cli::entrypoint()
}
