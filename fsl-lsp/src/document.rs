// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fsl_replay::{admit_integer_division, AdmittedIntegerDivision, DefinitionReference};
use ix_trace_rs::implements;
use lsp_types::{TextDocumentContentChangeEvent, Uri};
use serde::{Deserialize, Serialize};

use crate::position::{Encoding, PositionError, Positions};
use crate::wire::{check_named_objects, MAX_DOCUMENT_BYTES};

const MAX_DOCUMENTS: usize = 64;
const MAX_OPEN_BYTES: usize = 16 * MAX_DOCUMENT_BYTES;
const MAX_INPUTS_PER_DOCUMENT: usize = 64;
const MAX_CHANGE_WORK: usize = 8 * MAX_DOCUMENT_BYTES;

#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum DocumentError {
    #[error("Expected an absolute local file URI")]
    Uri,
    #[error("A URI for that file is already open")]
    AlreadyOpen,
    #[error("Document is not open under the supplied URI")]
    NotOpen,
    #[error("Document change does not have a newer version")]
    Version,
    #[error("Document or configured inputs exceed the language server limits")]
    Limit,
    #[error("Document changes exceed the language server edit work limit. Retry this version, send full text, or reopen the document")]
    EditWork,
    #[error("Document change needs a full-text replacement or reopen to resynchronize")]
    Resynchronize,
    #[error("Invalid document input configuration")]
    Configuration,
    #[error("FSL refused the configured integer-division definition")]
    IntegerDivision,
    #[error("Document change has an invalid range: {0}")]
    Range(#[from] PositionError),
}

/// URI spelling for responses, plus the decoded path supplied to native FSL I/O.
#[derive(Clone, Debug)]
pub(crate) struct File {
    pub(crate) uri: Uri,
    pub(crate) path: PathBuf,
}

impl File {
    #[implements("FR-032-AC-2", "FR-032-AC-10")]
    pub(crate) fn new(uri: Uri) -> Result<Self, DocumentError> {
        let local = uri.authority().is_none_or(|auth| {
            let host = auth.host().as_str();
            auth.userinfo().is_none()
                && auth.port().is_none()
                && (host.is_empty() || host.eq_ignore_ascii_case("localhost"))
        });
        if !uri
            .scheme()
            .is_some_and(|scheme| scheme.as_str().eq_ignore_ascii_case("file"))
            || !local
            || uri.query().is_some()
            || uri.fragment().is_some()
        {
            return Err(DocumentError::Uri);
        }
        let decoded = uri
            .path()
            .as_estr()
            .decode()
            .into_string()
            .map_err(|_| DocumentError::Uri)?;
        let decoded: &str = decoded.as_ref();
        if decoded.contains('\0') {
            return Err(DocumentError::Uri);
        }
        #[cfg(windows)]
        let decoded = decoded.strip_prefix('/').unwrap_or(decoded);
        let path = PathBuf::from(decoded);
        if !path.is_absolute() {
            return Err(DocumentError::Uri);
        }
        // Path equality normalizes separators and interior `.` components.
        // Keep the path itself and every `..` for native symlink traversal.
        Ok(Self { uri, path })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct InputOptions {
    models: BTreeMap<String, Uri>,
    libraries: BTreeMap<String, Uri>,
    extensions: Vec<ExtensionOptions>,
    integer_division: Option<DefinitionReference>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ExtensionOptions {
    authority: String,
    identity: String,
    file: Uri,
    #[serde(default)]
    depends_on: Vec<(String, String)>,
    #[serde(default)]
    capabilities: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct Extension {
    pub(crate) authority: String,
    pub(crate) identity: String,
    pub(crate) file: File,
    pub(crate) depends_on: Vec<(String, String)>,
    pub(crate) capabilities: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Configured {
    pub(crate) models: BTreeMap<String, File>,
    pub(crate) libraries: BTreeMap<String, File>,
    pub(crate) extensions: Vec<Extension>,
    pub(crate) integer_division: Option<AdmittedIntegerDivision>,
}

impl Configured {
    fn new(options: InputOptions) -> Result<Self, DocumentError> {
        if options.models.len() + options.libraries.len() + options.extensions.len()
            > MAX_INPUTS_PER_DOCUMENT
        {
            return Err(DocumentError::Limit);
        }
        let paths = |files: BTreeMap<String, Uri>| {
            files
                .into_iter()
                .map(|(identity, uri)| Ok((identity, File::new(uri)?)))
                .collect::<Result<BTreeMap<_, _>, DocumentError>>()
        };
        let extensions = options
            .extensions
            .into_iter()
            .map(|entry| {
                Ok(Extension {
                    authority: entry.authority,
                    identity: entry.identity,
                    file: File::new(entry.file)?,
                    depends_on: entry.depends_on,
                    capabilities: entry.capabilities,
                })
            })
            .collect::<Result<Vec<_>, DocumentError>>()?;
        let integer_division = options
            .integer_division
            .as_ref()
            .map(|selection| {
                admit_integer_division(std::slice::from_ref(selection), None)
                    .map_err(|_| DocumentError::IntegerDivision)
            })
            .transpose()?;
        Ok(Self {
            models: paths(options.models)?,
            libraries: paths(options.libraries)?,
            extensions,
            integer_division,
        })
    }

    fn files(&self) -> impl Iterator<Item = &File> {
        self.models
            .values()
            .chain(self.libraries.values())
            .chain(self.extensions.iter().map(|extension| &extension.file))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Stamp {
    pub(crate) path: PathBuf,
    pub(crate) uri: Uri,
    pub(crate) version: i32,
    generation: u64,
}

pub(crate) struct Snapshot {
    pub(crate) stamp: Stamp,
    pub(crate) text: Arc<str>,
    pub(crate) config: Arc<Configured>,
    pub(crate) inputs: BTreeMap<PathBuf, InputSnapshot>,
}

pub(crate) struct InputSnapshot {
    pub(crate) file: File,
    pub(crate) overlay: Option<(u64, Arc<str>)>,
}

impl Snapshot {
    pub(crate) fn overlays(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        self.inputs
            .iter()
            .filter_map(|(path, snapshot)| {
                snapshot
                    .overlay
                    .as_ref()
                    .map(|(_, text)| (path.clone(), text.as_bytes().to_vec()))
            })
            .collect()
    }
}

#[derive(Default)]
pub(crate) struct Update {
    pub(crate) invalidated: Vec<PathBuf>,
    pub(crate) cleared: Vec<Stamp>,
}

struct Document {
    stamp: Stamp,
    text: Arc<str>,
    text_generation: u64,
    refused_change: Option<RefusedChange>,
    dirty: bool,
    has_diagnostics: bool,
}

struct RefusedChange {
    version: i32,
    can_retry_ranged: bool,
}

#[derive(Default)]
pub(crate) struct Documents {
    open: BTreeMap<PathBuf, Document>,
    config: BTreeMap<PathBuf, Arc<Configured>>,
    empty_config: Arc<Configured>,
    dirty: VecDeque<PathBuf>,
    generation: u64,
    open_bytes: usize,
}

impl Documents {
    pub(crate) fn configured(options: Option<serde_json::Value>) -> Result<Self, DocumentError> {
        let options = match options {
            Some(options) => {
                let parsed = BTreeMap::<String, InputOptions>::deserialize(&options)
                    .map_err(|_| DocumentError::Configuration)?;
                check_named_objects(&options, &parsed).map_err(|_| DocumentError::Configuration)?;
                parsed
            }
            None => BTreeMap::new(),
        };
        if options.len() > MAX_DOCUMENTS {
            return Err(DocumentError::Limit);
        }
        let mut config = BTreeMap::new();
        for (uri, inputs) in options {
            let uri = uri.parse::<Uri>().map_err(|_| DocumentError::Uri)?;
            let file = File::new(uri)?;
            if config
                .insert(file.path, Arc::new(Configured::new(inputs)?))
                .is_some()
            {
                return Err(DocumentError::Configuration);
            }
        }
        Ok(Self {
            config,
            ..Self::default()
        })
    }

    #[implements("FR-032-AC-2", "FR-032-AC-10")]
    pub(crate) fn open(
        &mut self,
        uri: Uri,
        version: i32,
        text: String,
    ) -> Result<Update, DocumentError> {
        let file = File::new(uri)?;
        if self.open.contains_key(&file.path) {
            return Err(DocumentError::AlreadyOpen);
        }
        if self.open.len() == MAX_DOCUMENTS
            || text.len() > MAX_DOCUMENT_BYTES
            || self.open_bytes + text.len() > MAX_OPEN_BYTES
        {
            return Err(DocumentError::Limit);
        }
        self.open_bytes += text.len();
        let stamp = Stamp {
            path: file.path.clone(),
            uri: file.uri,
            version,
            generation: self.generation,
        };
        self.open.insert(
            file.path.clone(),
            Document {
                stamp,
                text: text.into(),
                text_generation: self.generation,
                refused_change: None,
                dirty: false,
                has_diagnostics: false,
            },
        );
        Ok(self.invalidate(&file.path))
    }

    #[implements("FR-032-AC-2", "FR-032-AC-6", "FR-032-AC-10")]
    pub(crate) fn change(
        &mut self,
        uri: Uri,
        version: i32,
        changes: Vec<TextDocumentContentChangeEvent>,
        encoding: Encoding,
    ) -> Result<Update, DocumentError> {
        let file = File::new(uri)?;
        let current = self
            .open
            .get_mut(&file.path)
            .filter(|document| document.stamp.uri == file.uri)
            .ok_or(DocumentError::NotOpen)?;
        if version <= current.stamp.version {
            return Err(DocumentError::Version);
        }
        let starts_with_full_text = changes.first().is_some_and(|change| change.range.is_none());
        // The first refused version can still retry against the retained base.
        // A later observed version may depend on a missing edit, even if the
        // original refused version subsequently arrives again.
        let can_retry_ranged = changes.first().is_some_and(|change| change.range.is_some())
            && current
                .refused_change
                .as_ref()
                .is_none_or(|refused| refused.version == version && refused.can_retry_ranged);
        if let Some(refused) = &mut current.refused_change {
            if version < refused.version {
                return Err(DocumentError::Resynchronize);
            }
            if !starts_with_full_text && !can_retry_ranged {
                if version > refused.version {
                    refused.version = version;
                    refused.can_retry_ranged = false;
                }
                return Err(DocumentError::Resynchronize);
            }
        }
        let previous = current.text.len();
        let mut remaining_work = MAX_CHANGE_WORK;
        let result = apply_changes(
            &current.text,
            changes,
            encoding,
            MAX_DOCUMENT_BYTES.min(MAX_OPEN_BYTES - (self.open_bytes - previous)),
            &mut remaining_work,
        );
        let text = match result {
            Ok(text) => text,
            Err(error) => {
                current.refused_change = Some(RefusedChange {
                    version,
                    can_retry_ranged,
                });
                return Err(error);
            }
        };
        self.open_bytes = self.open_bytes - previous + text.len();
        current.stamp.version = version;
        current.text = text.into();
        current.refused_change = None;
        Ok(self.invalidate(&file.path))
    }

    #[implements("FR-032-AC-2")]
    pub(crate) fn save(&mut self, uri: Uri) -> Result<(), DocumentError> {
        let file = File::new(uri)?;
        self.find(&file)?;
        self.mark_dirty(&file.path);
        Ok(())
    }

    #[implements("FR-032-AC-2", "FR-032-AC-10")]
    pub(crate) fn close(&mut self, uri: Uri) -> Result<Update, DocumentError> {
        let file = File::new(uri)?;
        self.find(&file)?;
        let removed = self
            .open
            .remove(&file.path)
            .expect("the admitted document is open");
        self.dirty.retain(|path| path != &file.path);
        self.open_bytes -= removed.text.len();
        let mut update = self.invalidate(&file.path);
        update.invalidated.push(file.path);
        update.cleared.push(removed.stamp);
        Ok(update)
    }

    pub(crate) fn stamp(&self, uri: Uri) -> Result<Stamp, DocumentError> {
        let file = File::new(uri)?;
        Ok(self.find(&file)?.stamp.clone())
    }

    pub(crate) fn snapshot(&self, stamp: &Stamp) -> Option<Snapshot> {
        let document = self.open.get(&stamp.path)?;
        if document.stamp.generation != stamp.generation {
            return None;
        }
        let config = self
            .config
            .get(&stamp.path)
            .unwrap_or(&self.empty_config)
            .clone();
        let inputs = config
            .files()
            .map(|file| {
                let open = self.open.get(&file.path);
                let overlay = open.map(|doc| (doc.text_generation, Arc::clone(&doc.text)));
                let mut file = file.clone();
                if let Some(doc) = open {
                    file.uri = doc.stamp.uri.clone();
                }
                (file.path.clone(), InputSnapshot { file, overlay })
            })
            .collect();
        Some(Snapshot {
            stamp: stamp.clone(),
            text: Arc::clone(&document.text),
            config,
            inputs,
        })
    }

    #[implements("FR-032-AC-10")]
    pub(crate) fn is_current(&self, snapshot: &Snapshot) -> bool {
        self.open
            .get(&snapshot.stamp.path)
            .is_some_and(|doc| doc.stamp.generation == snapshot.stamp.generation)
            && snapshot.inputs.iter().all(|(path, input)| {
                self.open.get(path).map(|doc| doc.text_generation)
                    == input.overlay.as_ref().map(|(generation, _)| *generation)
            })
    }

    pub(crate) fn next_dirty(&mut self) -> Option<Stamp> {
        let path = self.dirty.pop_front()?;
        let document = self
            .open
            .get_mut(&path)
            .expect("closed documents leave the diagnostics queue");
        document.dirty = false;
        Some(document.stamp.clone())
    }

    pub(crate) fn set_publication(&mut self, stamp: &Stamp, nonempty: bool) {
        if let Some(document) = self.open.get_mut(&stamp.path) {
            document.has_diagnostics = nonempty;
        }
    }

    fn find(&self, file: &File) -> Result<&Document, DocumentError> {
        self.open
            .get(&file.path)
            .filter(|document| document.stamp.uri == file.uri)
            .ok_or(DocumentError::NotOpen)
    }

    #[implements("FR-032-AC-2", "FR-032-AC-10")]
    fn invalidate(&mut self, changed: &Path) -> Update {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("an LSP session cannot receive 2^64 document changes");
        let mut update = Update::default();
        for (path, document) in &mut self.open {
            let root_changed = path == changed;
            let dependency_changed = self
                .config
                .get(path)
                .is_some_and(|config| config.files().any(|file| file.path == changed));
            if root_changed {
                document.text_generation = self.generation;
            }
            if root_changed || dependency_changed {
                document.stamp.generation = self.generation;
                update.invalidated.push(path.clone());
                if !root_changed && document.has_diagnostics {
                    document.has_diagnostics = false;
                    update.cleared.push(document.stamp.clone());
                }
            }
        }
        for path in &update.invalidated {
            self.mark_dirty(path);
        }
        update
    }

    fn mark_dirty(&mut self, path: &Path) {
        let document = self
            .open
            .get_mut(path)
            .expect("only open documents schedule diagnostics");
        if !document.dirty {
            document.dirty = true;
            self.dirty.push_back(path.to_owned());
        }
    }
}

#[implements("FR-032-AC-2")]
fn apply_changes(
    original: &str,
    changes: Vec<TextDocumentContentChangeEvent>,
    encoding: Encoding,
    limit: usize,
    remaining_work: &mut usize,
) -> Result<String, DocumentError> {
    fn charge(remaining: &mut usize, work: usize) -> Result<(), DocumentError> {
        *remaining = remaining.checked_sub(work).ok_or(DocumentError::EditWork)?;
        Ok(())
    }

    charge(remaining_work, original.len())?;
    let mut text = original.to_owned();
    for change in changes {
        // Charge before the line index, two endpoint scans, a possible tail
        // move, and copying the replacement. Even no-op ranges consume work.
        let range_work = change.range.map_or(0, |_| 4 * text.len());
        charge(remaining_work, 1 + range_work + change.text.len())?;
        let range = match change.range {
            Some(range) => Positions::new(&text, encoding).bytes(range)?,
            None => 0..text.len(),
        };
        if text.len() - range.len() + change.text.len() > limit {
            return Err(DocumentError::Limit);
        }
        text.replace_range(range, &change.text);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;
    use lsp_types::{Position, Range};

    use super::*;

    #[trace("FR-032-AC-2")]
    #[test]
    fn ranged_batch_work_is_charged_before_scanning_and_rolls_back_on_refusal() {
        let text = "x".repeat(MAX_DOCUMENT_BYTES / 2);
        let range = |start, end| Some(Range::new(Position::new(0, start), Position::new(0, end)));
        let replace = TextDocumentContentChangeEvent {
            range: range(0, 1),
            range_length: None,
            text: "y".into(),
        };
        let noop = TextDocumentContentChangeEvent {
            range: range(0, 0),
            range_length: None,
            text: String::new(),
        };
        let changes = vec![replace.clone(), noop.clone(), noop.clone(), noop];
        let mut work = MAX_CHANGE_WORK;
        assert_eq!(
            apply_changes(
                &text,
                changes.clone(),
                Encoding::Utf16,
                MAX_DOCUMENT_BYTES,
                &mut work
            ),
            Err(DocumentError::EditWork)
        );
        let accepted_cost = text.len() + (4 * text.len() + 2) + 2 * (4 * text.len() + 1);
        assert_eq!(work, MAX_CHANGE_WORK - accepted_cost);

        let mut documents = Documents::default();
        let uri: Uri = "file:///fsl/edit-work.fsl".parse().unwrap();
        documents.open(uri.clone(), 1, text.clone()).unwrap();
        let original = documents.stamp(uri.clone()).unwrap();
        assert!(matches!(
            documents.change(uri.clone(), 2, changes, Encoding::Utf16),
            Err(DocumentError::EditWork)
        ));
        let retained = documents.snapshot(&original).unwrap();
        assert_eq!(retained.stamp.version, 1);
        assert_eq!(retained.text.as_ref(), text);
        documents
            .change(uri.clone(), 2, vec![replace], Encoding::Utf16)
            .unwrap();
        let current = documents.snapshot(&documents.stamp(uri).unwrap()).unwrap();
        assert_eq!(current.stamp.version, 2);
        assert!(current.text.starts_with("yx"));
        documents
            .change(
                current.stamp.uri.clone(),
                3,
                vec![TextDocumentContentChangeEvent {
                    range: range(1, 2),
                    range_length: None,
                    text: "z".into(),
                }],
                Encoding::Utf16,
            )
            .unwrap();
        let third = documents.stamp(current.stamp.uri).unwrap();
        assert_eq!(third.version, 3);
        assert!(documents.snapshot(&third).unwrap().text.starts_with("yz"));
    }

    #[trace("FR-032-AC-2", "FR-032-AC-10")]
    #[test]
    fn a_new_version_without_text_changes_still_retires_the_old_snapshot() {
        let uri: Uri = "file:///fsl/unchanged.fsl".parse().unwrap();
        let mut documents = Documents::default();
        documents.open(uri.clone(), 1, "source".into()).unwrap();
        let first = documents
            .snapshot(&documents.stamp(uri.clone()).unwrap())
            .unwrap();
        documents
            .change(uri.clone(), 2, Vec::new(), Encoding::Utf16)
            .unwrap();
        assert!(!documents.is_current(&first));
        let second = documents.snapshot(&documents.stamp(uri).unwrap()).unwrap();
        assert_eq!(second.stamp.version, 2);
        assert_eq!(second.text.as_ref(), "source");
    }

    #[cfg(unix)]
    #[trace("FR-032-AC-2")]
    #[test]
    fn a_parent_component_after_a_symlink_keeps_native_path_traversal() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let child = root.join("target/child");
        fs::create_dir_all(&child).unwrap();
        fs::write(root.join("library.fsl"), "different root file").unwrap();
        fs::write(root.join("target/library.fsl"), "configured library").unwrap();
        symlink(child, root.join("link")).unwrap();
        let prefix = url::Url::from_directory_path(root).unwrap();
        let uri = format!("{prefix}link/../library.fsl").parse().unwrap();
        let file = File::new(uri).unwrap();
        assert_ne!(file.path, root.join("library.fsl"));
        assert_eq!(file.path, root.join("link/../library.fsl"));
        assert_eq!(fs::read_to_string(file.path).unwrap(), "configured library");
    }
}
