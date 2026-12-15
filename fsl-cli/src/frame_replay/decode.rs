// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fixed native packet members. Corpus value/domain leaves remain FSL-owned.

use filament_exact::{Cancel, Identifier, NodeKey, Origin, Role, ScalarLimits};
use filament_semantic_value::provenance::OccurrenceKey;
use fsl_package_base::obligation_identity::{ModelIdentity, ObligationIdentity};
use fsl_package_base::wire_id::WireGraph;
use fsl_replay_base::identity::ProfileSelection;
use fsl_replay_base::target::{FrameOperation, ReplayTargetMembers};
use fsl_replay_base::witness::{ClaimedChange, FrameCounterexample};
use fsl_semantics_model::model::key::PopulationKey;
use fsl_semantics_model::model::observation::{DocumentRef, LinkDifference, SelectedObject};
use serde_json::Value;

use super::{poll, IntakeError};

pub(crate) struct ReadContext<'a> {
    pub(crate) graph: &'a WireGraph,
    pub(crate) cancel: &'a Cancel,
}

impl ReadContext<'_> {
    pub(crate) fn key(&self, value: &Value, pointer: &str) -> Result<NodeKey, IntakeError> {
        poll(self.cancel)?;
        let key = self
            .graph
            .key_of_value(value)
            .map_err(|source| IntakeError::Node {
                pointer: pointer.to_owned(),
                source,
            })?;
        poll(self.cancel)?;
        Ok(key)
    }

    pub(crate) fn identity(
        &self,
        value: &Value,
        pointer: &str,
    ) -> Result<ObligationIdentity, IntakeError> {
        let node = self.key(
            member(value, "node_id", pointer)?,
            &path(pointer, "node_id"),
        )?;
        let model = match member(value, "model", pointer)? {
            Value::Null => None,
            value => Some(ModelIdentity::new(
                text(value, &path(pointer, "model"))?.to_owned(),
            )),
        };
        let ordinal = member(value, "ordinal", pointer)?
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .ok_or_else(|| invalid(&path(pointer, "ordinal"), "expected a u32 JSON number"))?;
        Ok(ObligationIdentity::new(node, model, ordinal))
    }

    pub(crate) fn occurrence(
        &self,
        value: &Value,
        pointer: &str,
    ) -> Result<OccurrenceKey, IntakeError> {
        let node = self.key(
            member(value, "node_id", pointer)?,
            &path(pointer, "node_id"),
        )?;
        let role = text(member(value, "role", pointer)?, &path(pointer, "role"))?;
        let ordinal = unsigned(
            member(value, "ordinal", pointer)?,
            &path(pointer, "ordinal"),
        )?;
        Ok(OccurrenceKey::new(
            node,
            Origin::new(Role::new(role), ordinal),
        ))
    }

    pub(crate) fn payload(
        &self,
        value: &Value,
        pointer: &str,
    ) -> Result<FrameCounterexample, IntakeError> {
        let anchor = self.key(member(value, "anchor", pointer)?, &path(pointer, "anchor"))?;
        let frame = self.key(member(value, "frame", pointer)?, &path(pointer, "frame"))?;
        let occurrence = self.occurrence(
            member(value, "occurrence", pointer)?,
            &path(pointer, "occurrence"),
        )?;
        let invocation = document(
            member(value, "invocation", pointer)?,
            &path(pointer, "invocation"),
        )?;
        let change = change(member(value, "change", pointer)?, &path(pointer, "change"))?;
        poll(self.cancel)?;
        Ok(FrameCounterexample {
            anchor,
            frame,
            occurrence,
            invocation,
            change,
        })
    }
}

fn invalid(pointer: &str, message: &str) -> IntakeError {
    IntakeError::Shape {
        pointer: pointer.to_owned(),
        message: message.to_owned(),
    }
}

fn path(pointer: &str, name: &str) -> String {
    format!("{pointer}/{name}")
}

pub(crate) fn member<'a>(
    value: &'a Value,
    name: &str,
    pointer: &str,
) -> Result<&'a Value, IntakeError> {
    value
        .get(name)
        .ok_or_else(|| invalid(&path(pointer, name), "missing member"))
}

pub(crate) fn text<'a>(value: &'a Value, pointer: &str) -> Result<&'a str, IntakeError> {
    value
        .as_str()
        .ok_or_else(|| invalid(pointer, "expected a string"))
}

pub(crate) fn array<'a>(value: &'a Value, pointer: &str) -> Result<&'a [Value], IntakeError> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid(pointer, "expected an array"))
}

pub(crate) fn unsigned(value: &Value, pointer: &str) -> Result<u64, IntakeError> {
    let value = text(value, pointer)?;
    let parsed = value
        .parse::<u64>()
        .map_err(|_| invalid(pointer, "unsigned decimal is outside u64"))?;
    if parsed.to_string() != value {
        return Err(invalid(pointer, "noncanonical unsigned decimal"));
    }
    Ok(parsed)
}

pub(crate) fn profiles(
    value: &Value,
    pointer: &str,
    cancel: &Cancel,
) -> Result<Vec<ProfileSelection>, IntakeError> {
    let mut selections = Vec::new();
    for (index, row) in array(value, pointer)?.iter().enumerate() {
        poll(cancel)?;
        let at = format!("{pointer}/{index}");
        selections.push(ProfileSelection::new(
            text(member(row, "profile", &at)?, &path(&at, "profile"))?.to_owned(),
            text(member(row, "value", &at)?, &path(&at, "value"))?.to_owned(),
        ));
    }
    poll(cancel)?;
    Ok(selections)
}

pub(crate) fn scalars(value: &Value, pointer: &str) -> Result<ScalarLimits, IntakeError> {
    let counter = |name| unsigned(member(value, name, pointer)?, &path(pointer, name));
    Ok(ScalarLimits {
        integer_bits: counter("integer_bits")?,
        decimal_digits: counter("decimal_digits")?,
        scale_expansion: counter("scale_expansion")?,
        text_input_bytes: counter("text_input_bytes")?,
        text_scalars: counter("text_scalars")?,
        normalized_scalars: counter("normalized_scalars")?,
        unit_edges: counter("unit_edges")?,
        value_occurrences: counter("value_occurrences")?,
        work_units: counter("work_units")?,
        result_units: counter("result_units")?,
        projection_bytes: counter("projection_bytes")?,
    })
}

pub(crate) fn target(value: &Value, pointer: &str) -> Result<ReplayTargetMembers, IntakeError> {
    let frame = member(value, "frame_operation", pointer)?;
    let at = path(pointer, "frame_operation");
    let object = text(member(frame, "object", &at)?, &path(&at, "object"))?;
    let segments = object
        .split('.')
        .map(|part| {
            Identifier::new(part)
                .map_err(|_| invalid(&path(&at, "object"), "invalid qualified name"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let object = fsl_foundation::QualifiedName::new(segments)
        .map_err(|_| invalid(&path(&at, "object"), "empty qualified name"))?;
    let operation = Identifier::new(text(
        member(frame, "operation", &at)?,
        &path(&at, "operation"),
    )?)
    .map_err(|_| invalid(&path(&at, "operation"), "invalid operation identifier"))?;
    Ok(ReplayTargetMembers::frame_operation(FrameOperation {
        object,
        operation,
    }))
}

fn document(value: &Value, pointer: &str) -> Result<DocumentRef, IntakeError> {
    Ok(DocumentRef {
        authority: text(
            member(value, "authority", pointer)?,
            &path(pointer, "authority"),
        )?
        .to_owned(),
        identity: text(
            member(value, "identity", pointer)?,
            &path(pointer, "identity"),
        )?
        .to_owned(),
    })
}

fn object(value: &Value, pointer: &str) -> Result<SelectedObject, IntakeError> {
    Ok(SelectedObject {
        population: PopulationKey::decode(
            text(
                member(value, "population", pointer)?,
                &path(pointer, "population"),
            )?
            .to_owned(),
        ),
        key: text(member(value, "key", pointer)?, &path(pointer, "key"))?.to_owned(),
    })
}

fn declaration(
    value: &Value,
    pointer: &str,
) -> Result<filament_checked::key::DeclarationKey, IntakeError> {
    Ok(filament_checked::key::DeclarationKey {
        package: text(
            member(value, "package", pointer)?,
            &path(pointer, "package"),
        )?
        .to_owned(),
        node: text(member(value, "node", pointer)?, &path(pointer, "node"))?.to_owned(),
    })
}

pub(crate) fn change(value: &Value, pointer: &str) -> Result<ClaimedChange, IntakeError> {
    let read_object = || object(member(value, "object", pointer)?, &path(pointer, "object"));
    Ok(
        match text(member(value, "kind", pointer)?, &path(pointer, "kind"))? {
            "field_write" => ClaimedChange::FieldWrite {
                object: read_object()?,
                field: text(member(value, "field", pointer)?, &path(pointer, "field"))?.to_owned(),
            },
            "created" => ClaimedChange::Created {
                object: read_object()?,
                type_name: declaration(
                    member(value, "type_name", pointer)?,
                    &path(pointer, "type_name"),
                )?,
            },
            "deleted" => ClaimedChange::Deleted {
                object: read_object()?,
                type_name: declaration(
                    member(value, "type_name", pointer)?,
                    &path(pointer, "type_name"),
                )?,
            },
            "retyped" => ClaimedChange::Retyped {
                object: read_object()?,
                pre_type: declaration(
                    member(value, "pre_type", pointer)?,
                    &path(pointer, "pre_type"),
                )?,
                post_type: declaration(
                    member(value, "post_type", pointer)?,
                    &path(pointer, "post_type"),
                )?,
            },
            "link" => {
                let difference = member(value, "difference", pointer)?;
                let at = path(pointer, "difference");
                let difference = match text(member(difference, "kind", &at)?, &path(&at, "kind"))? {
                    "added" => LinkDifference::Added,
                    "removed" => LinkDifference::Removed,
                    _ => return Err(invalid(&at, "unknown link difference")),
                };
                ClaimedChange::Link {
                    relationship: declaration(
                        member(value, "relationship", pointer)?,
                        &path(pointer, "relationship"),
                    )?,
                    difference,
                    source: object(member(value, "source", pointer)?, &path(pointer, "source"))?,
                    target: object(member(value, "target", pointer)?, &path(pointer, "target"))?,
                }
            }
            _ => return Err(invalid(pointer, "unknown frame change")),
        },
    )
}
