// SPDX-License-Identifier: AGPL-3.0-or-later
//! Transport admission for retained frame replay; semantic selection belongs to Codegen.

use std::io::{self, Read};
use std::path::Path;

use filament_exact::Cancel;
use fsl_foundation::unique_json::{self, Deep, UniqueJsonError};

/// A refusal before any retained-frame dispatch or native format classification.
#[derive(Debug, thiserror::Error)]
pub(crate) enum IntakeError {
    #[error("could not read replay request: {0}")]
    Read(#[from] io::Error),
    #[error("replay request exceeds its {limit} byte ceiling")]
    Bytes { limit: usize },
    #[error("replay request intake was cancelled")]
    Cancelled,
    #[error("invalid replay request JSON: {0}")]
    Json(#[from] UniqueJsonError),
}

/// Admit raw bytes before looking up `format`, retaining the owner's deep JSON tree.
pub(crate) fn read(path: &Path, limit: usize, cancel: &Cancel) -> Result<Deep, IntakeError> {
    poll(cancel)?;
    read_from(std::fs::File::open(path)?, limit, cancel)
}

fn poll(cancel: &Cancel) -> Result<(), IntakeError> {
    if cancel.poll() {
        Err(IntakeError::Cancelled)
    } else {
        Ok(())
    }
}

fn read_from(mut reader: impl Read, limit: usize, cancel: &Cancel) -> Result<Deep, IntakeError> {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        poll(cancel)?;
        // Read no more than one sentinel byte beyond the caller's ceiling.
        let available = limit.saturating_sub(bytes.len()).saturating_add(1);
        let capacity = available.min(buffer.len());
        let count = reader.read(&mut buffer[..capacity])?;
        poll(cancel)?;
        if count == 0 {
            break;
        }
        if count > limit.saturating_sub(bytes.len()) {
            return Err(IntakeError::Bytes { limit });
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    // This shared reader rejects duplicates throughout the document and owns
    // iterative parsing/release; no Value conversion precedes that admission.
    let document = unique_json::read(&bytes)?;
    poll(cancel)?;
    Ok(document)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use ix_trace_rs::trace;

    use super::*;

    #[test]
    #[trace("FR-026-AC-6", "FSpec-FR-336-AC-24")]
    fn repeated_format_is_refused_in_both_lexical_orders_before_classification() {
        for bytes in [
            br#"{"format":"native-frame-replay/1","format":"native-replay/1"}"#.as_slice(),
            br#"{"format":"native-replay/1","format":"native-frame-replay/1"}"#.as_slice(),
            br#"{"format":"native-frame-replay/1","request":{"x":{"a":1,"a":2}}}"#.as_slice(),
        ] {
            let result = read_from(Cursor::new(bytes), bytes.len(), &Cancel::new());
            assert!(matches!(
                result,
                Err(IntakeError::Json(UniqueJsonError::Duplicate { .. }))
            ));
        }
    }

    #[test]
    #[trace("FR-026-AC-6", "FSpec-FR-336-AC-27")]
    fn raw_bytes_accept_exact_ceiling_and_refuse_one_short_before_json() {
        let bytes = br#"{"format":"native-frame-replay/1"}"#;
        let admitted = read_from(Cursor::new(bytes), bytes.len(), &Cancel::new())
            .expect("exactly admitted JSON");
        assert_eq!(admitted["format"], "native-frame-replay/1");
        assert!(matches!(
            read_from(Cursor::new(bytes), bytes.len() - 1, &Cancel::new()),
            Err(IntakeError::Bytes { limit }) if limit == bytes.len() - 1
        ));
    }

    #[test]
    #[trace("FR-026-AC-7", "FSpec-FR-336-AC-27")]
    fn cancellation_during_successful_read_precedes_json_admission() {
        struct CancellingReader<'a>(&'a Cancel);
        impl Read for CancellingReader<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.0.cancel(filament_exact::CancelCause::Requested);
                buffer[0] = b'!';
                Ok(1)
            }
        }
        let cancel = Cancel::new();
        assert!(matches!(
            read_from(CancellingReader(&cancel), 1, &cancel),
            Err(IntakeError::Cancelled)
        ));
    }
}
