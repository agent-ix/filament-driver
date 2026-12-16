// SPDX-License-Identifier: AGPL-3.0-or-later
//! Transport and document lifecycle of the standalone FSL language server.

#![forbid(unsafe_code)]

mod diagnostic;
mod document;
mod position;
mod server;
mod wire;
