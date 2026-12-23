// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fixed native packet members. Corpus value/domain leaves remain FSL-owned.

use filament_exact::{
    Bounds, Cancel, Identifier, NodeKey, Origin, Role, StorageBudget, ValueLimits,
};
use filament_semantic_value::provenance::OccurrenceKey;
use fsl_package_base::obligation_identity::{ModelIdentity, ObligationIdentity};
use fsl_package_base::wire_id::WireGraph;
use fsl_replay_base::identity::ProfileSelection;
use fsl_replay_base::target::{FrameOperation, ReplayTargetMembers};
use fsl_replay_base::witness::{ClaimedChange, FrameCounterexample};
use fsl_semantics_model::model::key::PopulationKey;
use fsl_semantics_model::model::observation::{DocumentRef, LinkDifference, SelectedObject};
use ix_trace_rs::implements;
use serde_json::Value;

use super::{poll, IntakeError};

pub(crate) struct ReadContext<'a> {
    pub(crate) graph: &'a WireGraph,
    pub(crate) cancel: &'a Cancel,
    pub(crate) bounds: &'a Bounds,
    pub(crate) storage: &'a StorageBudget,
}

impl ReadContext<'_> {
    #[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
    pub(crate) fn key(&self, value: &Value, pointer: &str) -> Result<NodeKey, IntakeError> {
        poll(self.cancel)?;
        let key = self
            .graph
            .key_of_value(value, self.bounds, self.storage)
            .map_err(|source| IntakeError::Node {
                pointer: pointer.to_owned(),
                source,
            })?;
        poll(self.cancel)?;
        Ok(key)
    }

    #[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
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

    #[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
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
        let role = Role::construct(role.to_owned(), self.bounds, self.storage)
            .map_err(IntakeError::BoundedStop)?;
        let origin = Origin::construct(role, ordinal, self.bounds, self.storage)
            .map_err(IntakeError::BoundedStop)?;
        Ok(OccurrenceKey::new(node, origin))
    }

    #[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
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

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
pub(crate) fn member<'a>(
    value: &'a Value,
    name: &str,
    pointer: &str,
) -> Result<&'a Value, IntakeError> {
    value
        .get(name)
        .ok_or_else(|| invalid(&path(pointer, name), "missing member"))
}

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
pub(crate) fn text<'a>(value: &'a Value, pointer: &str) -> Result<&'a str, IntakeError> {
    value
        .as_str()
        .ok_or_else(|| invalid(pointer, "expected a string"))
}

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
pub(crate) fn array<'a>(value: &'a Value, pointer: &str) -> Result<&'a [Value], IntakeError> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid(pointer, "expected an array"))
}

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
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

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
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

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
pub(crate) fn value_limits(value: &Value, pointer: &str) -> Result<ValueLimits, IntakeError> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid(pointer, "expected an object"))?;
    const MEMBERS: [&str; 8] = [
        "integer_bits",
        "decimal_digits",
        "scale_expansion",
        "text_input_bytes",
        "text_scalars",
        "normalized_scalars",
        "unit_edges",
        "value_occurrences",
    ];
    if let Some(unknown) = object.keys().find(|name| !MEMBERS.contains(&name.as_str())) {
        return Err(invalid(
            &path(pointer, unknown),
            "unknown value-limit member",
        ));
    }
    let counter = |name| unsigned(member(value, name, pointer)?, &path(pointer, name));
    Ok(ValueLimits {
        integer_bits: counter("integer_bits")?,
        decimal_digits: counter("decimal_digits")?,
        scale_expansion: counter("scale_expansion")?,
        text_input_bytes: counter("text_input_bytes")?,
        text_scalars: counter("text_scalars")?,
        normalized_scalars: counter("normalized_scalars")?,
        unit_edges: counter("unit_edges")?,
        value_occurrences: counter("value_occurrences")?,
    })
}

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
pub(crate) fn target(
    value: &Value,
    pointer: &str,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<ReplayTargetMembers, IntakeError> {
    let frame = member(value, "frame_operation", pointer)?;
    let at = path(pointer, "frame_operation");
    let object = text(member(frame, "object", &at)?, &path(&at, "object"))?;
    let segments = object
        .split('.')
        .map(|part| {
            Identifier::construct(part.to_owned(), &bounds, &storage)
                .map_err(IntakeError::BoundedStop)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let object = fsl_foundation::QualifiedName::new(segments)
        .map_err(|_| invalid(&path(&at, "object"), "empty qualified name"))?;
    let operation = Identifier::construct(
        text(member(frame, "operation", &at)?, &path(&at, "operation"))?.to_owned(),
        &bounds,
        &storage,
    )
    .map_err(IntakeError::BoundedStop)?;
    Ok(ReplayTargetMembers::frame_operation(FrameOperation {
        object,
        operation,
    }))
}

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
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

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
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

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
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

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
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

#[cfg(test)]
mod tests {
    use fsl_foundation::unique_json;
    use ix_trace_rs::trace;

    use super::*;

    fn selected(key: &str) -> SelectedObject {
        SelectedObject {
            population: PopulationKey::decode(
                "ix://example/config-version/config_history".to_owned(),
            ),
            key: key.to_owned(),
        }
    }

    fn key(name: &str) -> filament_checked::key::DeclarationKey {
        filament_checked::key::DeclarationKey {
            package: "example/config-version".to_owned(),
            node: format!("ix://example/config-version/{name}"),
        }
    }

    // Published structural controls, not backend or semantic replay receipts.
    #[test]
    #[trace("FR-026-AC-6", "FSpec-FR-336-AC-24")]
    fn all_published_changes_keep_their_complete_native_values() {
        let bytes = filament_specification::published_file(
            "proposals/conformance-corpus-v1/fixtures/frame-replay-structural/changes.json",
        )
        .unwrap();
        let values = unique_json::read(bytes).unwrap();
        let expected = [
            ClaimedChange::FieldWrite {
                object: selected("version-1"),
                field: "audit".to_owned(),
            },
            ClaimedChange::Created {
                object: selected("version-2"),
                type_name: key("ConfigVersion"),
            },
            ClaimedChange::Deleted {
                object: selected("version-1"),
                type_name: key("ConfigVersion"),
            },
            ClaimedChange::Retyped {
                object: selected("version-1"),
                pre_type: key("ConfigVersion"),
                post_type: key("SpecialVersion"),
            },
            ClaimedChange::Link {
                relationship: key("parent"),
                difference: LinkDifference::Added,
                source: selected("version-2"),
                target: selected("version-1"),
            },
            ClaimedChange::Link {
                relationship: key("parent"),
                difference: LinkDifference::Removed,
                source: selected("version-2"),
                target: selected("version-1"),
            },
        ];
        let actual = values
            .as_array()
            .unwrap()
            .iter()
            .map(|value| change(value, "/envelope/family_payload/change").unwrap())
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }

    #[test]
    #[trace("FR-026-AC-6", "FSpec-FR-336-AC-24")]
    fn fixed_packet_members_keep_model_full_ordinals_profiles_and_zero_limits() {
        let bytes = filament_specification::published_file(
            "proposals/conformance-corpus-v1/fixtures/frame-replay-structural/packet.json",
        )
        .unwrap();
        let packet = unique_json::read(bytes).unwrap();
        let cancel = Cancel::new();
        let bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            cancel.clone(),
        );
        let storage = StorageBudget::new(filament_exact::StorageClass::Workspace, 4096);
        let node = NodeKey::construct(
            "example".to_owned(),
            vec![
                filament_exact::PathSegment::Text("App".to_owned()),
                filament_exact::PathSegment::Text("check".to_owned()),
            ],
            0,
            &bounds,
            &storage,
        )
        .unwrap();
        let id = fsl_package_base::wire_id::structural_id(&node);
        let graph = WireGraph::new([&id], &bounds, &storage).unwrap();
        let read = ReadContext {
            graph: &graph,
            cancel: &cancel,
            bounds: &bounds,
            storage: &storage,
        };
        let identity = read
            .identity(
                &packet["obligation_identity"],
                "/envelope/obligation_identity",
            )
            .unwrap();
        assert_eq!(identity.node(), &node);
        assert_eq!(identity.model().unwrap().as_str(), "example/config-version");
        assert_eq!(identity.ordinal(), 0);
        let mut occurrence = unique_json::Deep::copy(&packet["occurrence_key"]);
        occurrence["ordinal"] = serde_json::json!("18446744073709551615");
        let parsed = read
            .occurrence(&occurrence, "/envelope/occurrence_key")
            .unwrap();
        assert_eq!(parsed.node(), &node);
        assert_eq!(parsed.origin().role().as_str(), "generated");
        assert_eq!(parsed.origin().ordinal(), u64::MAX);
        let selections = profiles(
            &packet["profile_selections"],
            "/envelope/profile_selections",
            &cancel,
        )
        .unwrap();
        assert_eq!(
            selections
                .iter()
                .map(|row| (row.profile(), row.value()))
                .collect::<Vec<_>>(),
            [
                ("zeta", "filament.model.complete/v1"),
                ("alpha", "filament.value.complete/v1")
            ]
        );
        let limits = value_limits(&packet["value_limits"], "/envelope/value_limits").unwrap();
        assert_eq!(
            limits,
            ValueLimits {
                integer_bits: 4096,
                decimal_digits: 4096,
                scale_expansion: 4096,
                text_input_bytes: 1_048_576,
                text_scalars: 1_048_576,
                normalized_scalars: 1_048_576,
                unit_edges: 256,
                value_occurrences: 1_048_576
            }
        );
        // A zero counter is a limit, not an absent member to default.
        let zeros: serde_json::Map<_, _> = packet["value_limits"]
            .as_object()
            .unwrap()
            .keys()
            .map(|name| (name.clone(), serde_json::json!("0")))
            .collect();
        assert_eq!(
            value_limits(&zeros.into(), "/envelope/value_limits").unwrap(),
            ValueLimits {
                integer_bits: 0,
                decimal_digits: 0,
                scale_expansion: 0,
                text_input_bytes: 0,
                text_scalars: 0,
                normalized_scalars: 0,
                unit_edges: 0,
                value_occurrences: 0
            }
        );
        let payload = read
            .payload(&packet["family_payload"], "/envelope/family_payload")
            .unwrap();
        assert_eq!(payload.anchor, node);
        assert_eq!(
            payload.invocation,
            DocumentRef {
                authority: "frame-structural".to_owned(),
                identity: "attemptUpdate".to_owned()
            }
        );
        assert_eq!(
            payload.change,
            ClaimedChange::FieldWrite {
                object: selected("version-1"),
                field: "audit".to_owned()
            }
        );
        let decoded_target = target(
            &packet["replay_target"],
            "/envelope/replay_target",
            &bounds,
            &storage,
        )
        .unwrap();
        let target = decoded_target.frame_operation.unwrap();
        assert_eq!(target.object.render_double_colon(), "Config::ConfigVersion");
        assert_eq!(target.operation.as_str(), "attemptUpdate");
    }

    #[test]
    #[trace("FR-026-AC-6", "FSpec-FR-336-AC-24")]
    fn value_limit_lexemes_refuse_without_defaulting_and_keep_the_exact_path() {
        let at = "/envelope/value_limits/value_occurrences";
        for value in [
            serde_json::json!("00"),
            serde_json::json!("+1"),
            serde_json::json!("18446744073709551616"),
            serde_json::json!(1),
        ] {
            assert!(
                matches!(unsigned(&value, at), Err(IntakeError::Shape { pointer, .. }) if pointer == at)
            );
        }
        assert_eq!(unsigned(&serde_json::json!("0"), at).unwrap(), 0);
        assert_eq!(
            unsigned(&serde_json::json!("18446744073709551615"), at).unwrap(),
            u64::MAX
        );
    }

    #[test]
    #[trace("FR-026-AC-6", "FSpec-FR-336-AC-24")]
    fn value_limits_reject_unknown_members_before_dispatch() {
        let zero = || {
            serde_json::json!({
                "integer_bits": "0",
                "decimal_digits": "0",
                "scale_expansion": "0",
                "text_input_bytes": "0",
                "text_scalars": "0",
                "normalized_scalars": "0",
                "unit_edges": "0",
                "value_occurrences": "0"
            })
        };
        for member in ["unexpected"] {
            let mut limits = zero();
            limits[member] = serde_json::json!("0");
            let expected = format!("/envelope/value_limits/{member}");
            assert!(matches!(
                value_limits(&limits, "/envelope/value_limits"),
                Err(IntakeError::Shape { pointer, .. }) if pointer == expected
            ));
        }
    }

    #[test]
    #[trace("FR-026-AC-7", "FSpec-FR-336-AC-27")]
    fn the_original_deadline_cause_stops_before_invalid_node_lookup() {
        let cancel = Cancel::new();
        let bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            cancel.clone(),
        );
        let storage = StorageBudget::new(filament_exact::StorageClass::Workspace, 4096);
        let node = NodeKey::construct(
            "codec".to_owned(),
            vec![filament_exact::PathSegment::Text("node".to_owned())],
            0,
            &bounds,
            &storage,
        )
        .unwrap();
        let id = fsl_package_base::wire_id::structural_id(&node);
        let graph = WireGraph::new([&id], &bounds, &storage).unwrap();
        cancel.cancel(filament_exact::CancelCause::Deadline);
        let read = ReadContext {
            graph: &graph,
            cancel: &cancel,
            bounds: &bounds,
            storage: &storage,
        };
        assert!(matches!(
            read.key(&Value::Null, "/envelope/frame"),
            Err(IntakeError::Cancelled(
                filament_exact::CancelCause::Deadline
            ))
        ));
    }
}
