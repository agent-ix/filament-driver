// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed CLI usage failures used while parsing the root invocation.

use std::fmt;

use fsl_foundation::diagnostic::Code;

/// A caller's invalid command-line invocation and its stable refusal code.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct UsageError {
    code: UsageErrorCode,
    message: String,
}

/// Stable catalog code owned by a usage error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UsageErrorCode {
    /// The invocation does not match the CLI grammar.
    InvalidRequest,
}

impl UsageError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            code: UsageErrorCode::InvalidRequest,
            message: message.into(),
        }
    }

    pub(crate) fn code(&self) -> Code {
        match self.code {
            UsageErrorCode::InvalidRequest => Code::InvalidRequest,
        }
    }
}

impl From<String> for UsageError {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

impl From<&str> for UsageError {
    fn from(message: &str) -> Self {
        Self::new(message)
    }
}

impl From<UsageError> for String {
    fn from(error: UsageError) -> Self {
        error.message
    }
}

impl fmt::Display for UsageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.message.fmt(formatter)
    }
}

impl std::error::Error for UsageError {}
