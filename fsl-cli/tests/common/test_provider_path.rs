// SPDX-License-Identifier: AGPL-3.0-or-later
//! Locate the separate workspace test-provider binary beside the built `fsl`.

use std::path::PathBuf;

/// The `fsl-test-provider` executable built by the workspace's provider package.
///
/// It sits beside the `fsl` binary Cargo builds for the integration tests, which
/// holds in both the classic and the per-package build-directory layouts.
#[must_use]
pub fn executable() -> PathBuf {
    std::path::Path::new(env!("CARGO_BIN_EXE_fsl"))
        .with_file_name(format!("fsl-test-provider{}", std::env::consts::EXE_SUFFIX))
}
