// SPDX-License-Identifier: AGPL-3.0-or-later
//! Transport and document lifecycle of the standalone FSL language server.

#![forbid(unsafe_code)]

use std::io;
use std::sync::Arc;

use filament_spec_language::complete::CompleteParser;
use fsl_cst::ParserContext;

use checked_position::{checked_position, Query};
use server::Operation;

mod checked_position;
mod diagnostic;
mod document;
mod native;
mod position;
mod server;
mod wire;

/// Serve FSL authoring requests on standard input and output.
///
/// `true` records an orderly LSP shutdown and exit. A protocol or stream
/// failure returns an unsuccessful exit or an I/O error.
pub fn run_stdio() -> io::Result<bool> {
    let formatter = ParserContext::new();
    let authoring = Arc::new(CompleteParser::new());
    server::run(io::stdin(), io::stdout().lock(), move |work| {
        match work.operation {
            Operation::Diagnostics => Ok(native::diagnostics(work)),
            Operation::Format => native::format(work, &formatter),
            Operation::Definition(cursor) => {
                checked_position(work, &authoring, cursor, Query::Definition)
            }
            Operation::References(cursor, include_declaration) => checked_position(
                work,
                &authoring,
                cursor,
                Query::References {
                    include_declaration,
                },
            ),
            Operation::Complete(cursor) => {
                checked_position(work, &authoring, cursor, Query::Completion)
            }
        }
    })
}
