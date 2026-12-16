// SPDX-License-Identifier: AGPL-3.0-or-later
//! Projects the original FSL check outcome into the requesting root's diagnostic set.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::path::Path;

use fsl_command::command::CheckOutcome;
use fsl_foundation::source::provenance::RawSourceRef;
use fsl_foundation::Source;
use fsl_replay::{OutcomeDiagnostic, OutcomeLocus};
use ix_trace_rs::implements;
use lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, Location, NumberOrString, Uri,
};

use crate::document::Snapshot;
use crate::position::{Encoding, Positions};

pub(crate) fn project(
    snapshot: &Snapshot,
    encoding: Encoding,
    related: bool,
    result: &CheckOutcome,
) -> Vec<Diagnostic> {
    let mut locations = Locations {
        snapshot,
        encoding,
        sources: result.sources().as_slice(),
        indexed: HashMap::new(),
    };
    result
        .document()
        .diagnostics()
        .iter()
        .map(|diagnostic| locations.diagnostic(diagnostic, related))
        .collect()
}

struct Locations<'a> {
    snapshot: &'a Snapshot,
    encoding: Encoding,
    sources: &'a [Source],
    indexed: HashMap<&'a RawSourceRef, (Uri, Positions<'a>)>,
}

impl Locations<'_> {
    #[implements("FR-032-AC-3", "FR-032-AC-6")]
    fn diagnostic(&mut self, diagnostic: &OutcomeDiagnostic, related: bool) -> Diagnostic {
        let location = diagnostic.locus().and_then(|locus| self.locate(locus));
        let mut result = Diagnostic {
            severity: Some(DiagnosticSeverity::ERROR),
            code: Some(NumberOrString::String(diagnostic.code().into())),
            source: Some("fsl".into()),
            message: diagnostic.message().into(),
            ..Diagnostic::default()
        };
        if let Some(location) = &location {
            if location.uri == self.snapshot.stamp.uri {
                result.range = location.range;
                return result;
            }
        }
        result.data = diagnostic
            .locus()
            .and_then(|locus| serde_json::to_value(locus).ok());
        if related {
            result.related_information = location.map(|location| {
                vec![DiagnosticRelatedInformation {
                    location,
                    message: diagnostic.message().into(),
                }]
            });
        }
        result
    }

    fn locate(&mut self, locus: &OutcomeLocus) -> Option<Location> {
        let (source, start, end) = match locus {
            OutcomeLocus::Region { source, start, end } => (
                self.sources
                    .iter()
                    .find(|item| item.reference() == source)?,
                usize::try_from(*start).ok()?,
                usize::try_from(*end).ok()?,
            ),
            OutcomeLocus::Located { file, span } => (
                self.sources.iter().find(|item| item.path() == file)?,
                span.start.byte,
                span.end.byte,
            ),
            _ => return None,
        };
        let (uri, positions) = match self.indexed.entry(source.reference()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert((
                checked_uri(self.snapshot, source)?,
                Positions::new(source.text(), self.encoding),
            )),
        };
        Some(Location::new(
            uri.clone(),
            positions.range(start, end).ok()?,
        ))
    }
}

pub(crate) fn checked_uri(snapshot: &Snapshot, source: &Source) -> Option<Uri> {
    let path = Path::new(source.path());
    if path == snapshot.stamp.path {
        return (source.text() == snapshot.text.as_ref()).then(|| snapshot.stamp.uri.clone());
    }
    let input = snapshot.inputs.get(path)?;
    if input
        .overlay
        .as_ref()
        .is_some_and(|(_, text)| source.text() != text.as_ref())
    {
        return None;
    }
    Some(input.file.uri.clone())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use fsl_command::command::{check_outcome, CheckInputs};
    use ix_trace_rs::trace;
    use serde_json::json;

    use super::*;
    use crate::document::Documents;

    #[trace("FR-032-AC-3", "FR-032-AC-6")]
    #[test]
    fn a_native_dependency_refusal_preserves_its_locus_in_the_checked_root() {
        const ROOT: &str = include_str!("../../fsl-cli/tests/fixtures/check-with-library.fsl");
        const LIBRARY: &str = "language \"ix:native\" edition \"1-draft\";\n\
            profile v = \"filament.value.complete/v1\";\n\
            predicate Ready using v (ready: Boolean): Boolean { ready\n";
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("root.fsl");
        let library = directory.path().join("library.fsl");
        fs::write(&root, ROOT).unwrap();
        fs::write(&library, LIBRARY).unwrap();
        let root_uri = url::Url::from_file_path(&root).unwrap().to_string();
        let library_uri = url::Url::from_file_path(&library).unwrap().to_string();
        let mut documents = Documents::configured(Some(json!({ (&root_uri): {
            "libraries": {"driver/check-library": &library_uri},
        } })))
        .unwrap();
        let uri: Uri = root_uri.parse().unwrap();
        documents.open(uri.clone(), 1, ROOT.into()).unwrap();
        let snapshot = documents.snapshot(&documents.stamp(uri).unwrap()).unwrap();
        let outcome = check_outcome(
            &root,
            &CheckInputs {
                libraries: vec![("driver/check-library".into(), library)],
                ..CheckInputs::default()
            },
        );
        let [original] = outcome.document().diagnostics() else {
            panic!("expected a single native library refusal");
        };

        let projected = project(&snapshot, Encoding::Utf16, true, &outcome);
        let [refusal] = projected.as_slice() else {
            panic!("projected diagnostics {projected:?}");
        };
        assert_eq!(refusal.range, lsp_types::Range::default());
        assert_eq!(refusal.message, original.message());
        assert_eq!(
            refusal.code,
            Some(NumberOrString::String(original.code().into()))
        );
        assert_eq!(
            refusal.data,
            Some(serde_json::to_value(original.locus().unwrap()).unwrap())
        );
        let foreign = &refusal
            .related_information
            .as_ref()
            .expect("located library diagnostic")[0]
            .location;
        assert_eq!(foreign.uri.as_str(), library_uri);
        assert!(
            foreign.range.start.line >= 2,
            "original library predicate location {foreign:?}"
        );

        let projected = project(&snapshot, Encoding::Utf16, false, &outcome);
        assert_eq!(projected[0].data, refusal.data);
        assert_eq!(projected[0].message, refusal.message);
        assert!(projected[0].related_information.is_none());
    }
}
