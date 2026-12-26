// SPDX-License-Identifier: AGPL-3.0-or-later
//! Resolve and apply FR-003's caller-selected FSL limit settings through FSL.

use fsl_foundation::{Setting, SettingLimits, UsageRefusal};
use fsl_replay_base::limits::spine_limits::SpineLimits;
use fsl_replay_base::limits::CallerLimits;
use fsl_replay_spine::spine::{Call, ClauseRunRequest};
use fsl_semantics_model::model::observation::ObservationLimits;

/// A recognized caller-selected setting unavailable to the selected operation.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum LimitError {
    /// FSL recognizes the setting, but this operation does not expose it.
    #[error("limit setting `{}` is unavailable for the `{operation}` operation", setting.name())]
    OperationUnavailable {
        /// The recognized setting absent from the operation's bounds.
        setting: Setting,
        /// The operation that refused the setting.
        operation: &'static str,
    },
}

/// Named, non-negative settings supplied with repeatable `--limit` options.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LimitOverrides(Vec<(Setting, u64)>);

impl LimitOverrides {
    /// Parse operands with FSL's canonical setting grammar.
    pub fn parse(operands: &[String]) -> Result<Self, UsageRefusal> {
        fsl_foundation::setting::parse_operands(operands.iter().map(String::as_str)).map(Self)
    }

    /// Apply settings exposed by the selected `run` operation.
    pub fn apply_to(&self, limits: &mut SpineLimits, call: &mut Call) -> Result<(), LimitError> {
        self.apply_parts(limits, None, &mut call.accounting, "run")
    }

    /// Apply stage settings exposed by a source operation.
    pub fn apply_to_spine(
        &self,
        limits: &mut SpineLimits,
        operation: &'static str,
    ) -> Result<(), LimitError> {
        let mut caller_limits = CallerLimits {
            spine: *limits,
            ..CallerLimits::default()
        };
        for (name, value) in &self.0 {
            if is_value_setting(*name) {
                return Err(LimitError::OperationUnavailable {
                    setting: *name,
                    operation,
                });
            }
            if !caller_limits.set_bound(*name, *value) {
                return Err(LimitError::OperationUnavailable {
                    setting: *name,
                    operation,
                });
            }
        }
        *limits = caller_limits.spine;
        Ok(())
    }

    /// Apply each supplied setting to the first matching value in `limits`.
    pub fn apply_to_setting_group(
        &self,
        limits: &mut [&mut dyn SettingLimits],
        operation: &'static str,
    ) -> Result<(), LimitError> {
        let mut updates = Vec::with_capacity(self.0.len());
        for (name, value) in &self.0 {
            if is_value_setting(*name) {
                return Err(LimitError::OperationUnavailable {
                    setting: *name,
                    operation,
                });
            }
            let Some((index, previous)) = limits.iter().enumerate().find_map(|(index, target)| {
                target
                    .bounds()
                    .into_iter()
                    .find(|(candidate, _)| candidate == name)
                    .map(|(_, previous)| (index, previous))
            }) else {
                return Err(LimitError::OperationUnavailable {
                    setting: *name,
                    operation,
                });
            };
            updates.push((index, *name, previous, *value));
        }

        let mut applied: Vec<(usize, Setting, u64)> = Vec::with_capacity(updates.len());
        for (index, setting, previous, value) in updates {
            if !limits[index].set_bound(setting, value) {
                for (index, setting, previous) in applied.into_iter().rev() {
                    let restored = limits[index].set_bound(setting, previous);
                    debug_assert!(restored, "a previously applied bound must be restorable");
                }
                return Err(LimitError::OperationUnavailable { setting, operation });
            }
            applied.push((index, setting, previous));
        }
        Ok(())
    }

    /// Apply stage settings to the bounds an operation accepts.
    ///
    /// Value settings require a run call and are unavailable to front-end
    /// operations such as parse and check.
    pub fn apply_to_limits<T: SettingLimits>(
        &self,
        limits: &mut T,
        operation: &'static str,
    ) -> Result<(), LimitError> {
        let available = limits.bounds();
        let mut updates = Vec::with_capacity(self.0.len());
        for (name, value) in &self.0 {
            match name {
                setting
                    if !is_value_setting(*setting)
                        && available.iter().any(|(available, _)| available == setting) =>
                {
                    updates.push((*setting, *value));
                }
                setting => {
                    return Err(LimitError::OperationUnavailable {
                        setting: *setting,
                        operation,
                    });
                }
            }
        }
        for (setting, value) in updates {
            // `bounds()` and `set_bound()` are the paired FSL API for an
            // operation's exposed settings.
            let updated = limits.set_bound(setting, value);
            debug_assert!(updated, "FSL bound listed by bounds() must be settable");
            if !updated {
                return Err(LimitError::OperationUnavailable { setting, operation });
            }
        }
        Ok(())
    }

    /// Apply compile-stage and caller-supplied export ceilings for `fsl export`.
    /// Export limits are optional in FSL's bounds view, so this applies them
    /// directly while routing the remaining settings through the shared API.
    pub fn apply_to_export(&self, limits: &mut SpineLimits) -> Result<(), LimitError> {
        let mut export = limits.export;
        let mut compile = Vec::new();
        for (name, value) in &self.0 {
            match name {
                Setting::ExportOutputBytes => {
                    export.output_bytes = Some(*value);
                }
                Setting::ExportNodes => {
                    export.nodes = Some(*value);
                }
                _ => compile.push((*name, *value)),
            }
        }
        Self(compile).apply_to_limits(limits, "export")?;
        limits.export = export;
        Ok(())
    }

    /// Apply settings to the actual stage, observation and value limits of a clause run.
    pub fn apply_to_clause(&self, request: &mut ClauseRunRequest) -> Result<(), LimitError> {
        self.apply_parts(
            &mut request.limits,
            Some(&mut request.observation_limits),
            &mut request.accounting,
            "run",
        )
    }

    fn apply_parts(
        &self,
        limits: &mut SpineLimits,
        mut observation: Option<&mut ObservationLimits>,
        value_limits: &mut filament_exact::ValueLimits,
        operation: &'static str,
    ) -> Result<(), LimitError> {
        let mut available: Vec<Setting> = limits
            .bounds()
            .into_iter()
            .map(|(setting, _)| setting)
            .collect();
        if let Some(observation) = observation.as_deref() {
            available.extend(observation.bounds().into_iter().map(|(setting, _)| setting));
        }
        let mut caller_limits = CallerLimits {
            spine: *limits,
            ..CallerLimits::default()
        };
        if let Some(observation) = observation.as_deref() {
            caller_limits.observation = *observation;
        }
        let mut updated_value_limits = *value_limits;
        for (setting, value) in &self.0 {
            if is_value_setting(*setting) {
                let Some(bound) =
                    fsl_foundation::setting::value_limit_field(&mut updated_value_limits, *setting)
                else {
                    return Err(LimitError::OperationUnavailable {
                        setting: *setting,
                        operation,
                    });
                };
                *bound = *value;
            } else {
                if !available.contains(setting) {
                    return Err(LimitError::OperationUnavailable {
                        setting: *setting,
                        operation,
                    });
                }
                // `bounds()` and `set_bound()` are the paired FSL API for
                // the selected operation; an exposed setting must be writable.
                let updated = caller_limits.set_bound(*setting, *value);
                debug_assert!(updated, "FSL bound listed by bounds() must be settable");
                if !updated {
                    return Err(LimitError::OperationUnavailable {
                        setting: *setting,
                        operation,
                    });
                }
            }
        }
        *limits = caller_limits.spine;
        if let Some(observation) = observation.as_mut() {
            **observation = caller_limits.observation;
        }
        *value_limits = updated_value_limits;
        Ok(())
    }

    /// FSL's default value limits with each supplied `value.*` setting applied.
    /// Stage settings do not affect the result.
    #[ix_trace_rs::implements("FR-003-AC-10")]
    #[must_use]
    pub fn value_limits(&self) -> filament_exact::ValueLimits {
        let mut limits = fsl_foundation::setting::default_value_limits();
        for (setting, value) in &self.0 {
            if let Some(bound) = fsl_foundation::setting::value_limit_field(&mut limits, *setting) {
                *bound = *value;
            }
        }
        limits
    }

    /// The parsed FSL settings, for caller inspection.
    pub fn values(&self) -> &[(Setting, u64)] {
        &self.0
    }
}

fn is_value_setting(setting: Setting) -> bool {
    matches!(
        setting,
        Setting::ValueIntegerBits
            | Setting::ValueDecimalDigits
            | Setting::ValueScaleExpansion
            | Setting::ValueTextInputBytes
            | Setting::ValueTextScalars
            | Setting::ValueNormalizedScalars
            | Setting::ValueUnitEdges
            | Setting::ValueValueOccurrences
    )
}

impl LimitError {
    /// Format the refusal for the selected operation.
    pub fn message_for(&self, operation: &str) -> String {
        match self {
            Self::OperationUnavailable { setting, .. } => format!(
                "limit setting `{}` is unavailable for the `{operation}` operation",
                setting.name()
            ),
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed assertion is the test failure report"
)]
mod tests {
    use fsl_foundation::{Setting, SettingLimits, UsageCause, UsageRefusal};
    use fsl_replay_base::limits::spine_limits::SpineLimits;
    use fsl_replay_spine::spine::Call;
    use ix_trace_rs::trace;

    use super::{LimitError, LimitOverrides};

    fn call() -> Call {
        Call {
            function: "run".to_owned(),
            arguments: Vec::new(),
            wire_arguments: Vec::new(),
            canonical_values: false,
            snapshot: None,
            accounting: fsl_foundation::setting::default_value_limits(),
            storage: Default::default(),
            supplied: filament_semantic_value::supplied_stop::SuppliedLimits::default(),
            backend: Default::default(),
            clocks: Default::default(),
            live_occurrences: fsl_replay_spine::spine::DEFAULT_LIVE_OCCURRENCES,
        }
    }

    fn clause_request() -> fsl_replay_spine::spine::ClauseRunRequest {
        fsl_replay_spine::spine::ClauseRunRequest {
            source: fsl_replay_spine::spine::ClauseRunSource::Program {
                identity: fsl_foundation::SourceIdentity::new("issuer", "unit"),
                path: "unit.fsl".to_owned(),
                bytes: Vec::new(),
            },
            package_name: "unit".to_owned(),
            packages: Default::default(),
            dependencies: Default::default(),
            snapshots: Default::default(),
            invocations: Default::default(),
            selection: fsl_replay_spine::spine::ClauseRunSelection::Function {
                name: "yes".to_owned(),
                arguments: Vec::new(),
                snapshot: fsl_semantics_model::model::observation::DocumentRef {
                    authority: "issuer".to_owned(),
                    identity: "snapshot".to_owned(),
                },
                snapshot_path: None,
            },
            limits: SpineLimits::default(),
            observation_limits: fsl_semantics_model::model::observation::ObservationLimits::default(
            ),
            accounting: fsl_foundation::setting::default_value_limits(),
            cancel: filament_exact::Cancel::new(),
            clocks: Default::default(),
        }
    }

    #[ix_trace_rs::trace("TC-010", "FR-003-AC-4")]
    #[test]
    fn clause_limits_apply_to_the_actual_observation_and_value_bounds() {
        let mut request = clause_request();
        let original = request.observation_limits;
        let (setting, value) = original.bounds()[0];
        let value = value.saturating_sub(1);
        let limits = LimitOverrides::parse(&[
            format!("{}={value}", setting.name()),
            "value.integer_bits=3".to_owned(),
        ])
        .expect("parse owner setting names");
        limits
            .apply_to_clause(&mut request)
            .expect("clause exposes observation and value bounds");
        assert_eq!(
            request
                .observation_limits
                .bounds()
                .into_iter()
                .find(|(name, _)| *name == setting),
            Some((setting, value))
        );
        assert_eq!(request.accounting.integer_bits, 3);
        assert_eq!(request.limits, SpineLimits::default());
    }

    #[ix_trace_rs::trace("TC-010", "FR-003-AC-10")]
    #[test]
    fn value_limits_change_only_the_named_value_setting() {
        let limits =
            LimitOverrides::parse(&["value.integer_bits=3".to_owned(), "s1.nodes=7".to_owned()])
                .expect("parse setting names");
        let mut expected = fsl_foundation::setting::default_value_limits();
        assert_eq!(LimitOverrides::default().value_limits(), expected);
        expected.integer_bits = 3;
        assert_eq!(limits.value_limits(), expected);
    }

    #[ix_trace_rs::trace("TC-010", "FR-003-AC-5")]
    #[test]
    fn invalid_clause_limit_is_atomic_across_all_actual_bounds() {
        let mut request = clause_request();
        let original_spine = request.limits;
        let original_observation = request.observation_limits;
        let original_accounting = request.accounting;
        let limits = LimitOverrides::parse(&[
            "s1.input_bytes=1".to_owned(),
            "value.integer_bits=0".to_owned(),
            "explore.states=1".to_owned(),
        ])
        .expect("all settings are recognized");
        assert!(limits.apply_to_clause(&mut request).is_err());
        assert_eq!(request.limits, original_spine);
        assert_eq!(request.observation_limits, original_observation);
        assert_eq!(request.accounting, original_accounting);
    }

    /// Trace: FR-003-AC-1, FR-003-AC-4, FR-003-AC-6.
    #[test]
    fn one_limit_override_preserves_other_defaults() {
        let mut before = SpineLimits::default();
        let prior_tokens = 17_u64;
        assert!(SettingLimits::set_bound(
            &mut before,
            Setting::S1Tokens,
            prior_tokens
        ));
        let mut limits = before;
        let mut call = call();
        let before_accounting = call.accounting;
        let override_ = LimitOverrides::parse(&["s1.input_bytes=5".to_owned()])
            .expect("FSL parses its setting operand");
        assert_eq!(override_.values(), &[(Setting::S1InputBytes, 5)]);
        override_
            .apply_to(&mut limits, &mut call)
            .expect("setting is exposed");
        assert_eq!(limits.source.source_bytes, 5);
        assert_eq!(call.accounting, before_accounting);
        assert_eq!(limits.source.tokens, before.source.tokens);
        assert_eq!(limits.checking, before.checking);
        assert_eq!(limits.model, before.model);
    }

    /// Trace: FR-003-AC-5, applying a later unavailable setting is atomic.
    #[test]
    fn unavailable_setting_leaves_all_prior_bounds_unchanged() {
        let before = SpineLimits::default();
        let mut limits = before;
        let mut call = call();
        let before_accounting = call.accounting;
        let overrides = LimitOverrides::parse(&[
            "s1.input_bytes=5".to_owned(),
            "explore.states=11".to_owned(),
        ])
        .expect("both setting names are recognized by FSL");

        assert_eq!(
            overrides.apply_to(&mut limits, &mut call),
            Err(LimitError::OperationUnavailable {
                setting: Setting::ExploreStates,
                operation: "run",
            })
        );
        assert_eq!(limits, before);
        assert_eq!(call.accounting, before_accounting);
    }

    /// Trace: FR-003-AC-5, a later unavailable group setting is atomic.
    #[ix_trace_rs::trace("FR-003-AC-5")]
    #[test]
    fn unavailable_group_setting_leaves_prior_bounds_unchanged() {
        let before = SpineLimits::default();
        let mut limits = before;
        let overrides = LimitOverrides::parse(&[
            "s1.input_bytes=5".to_owned(),
            "observation.input_bytes=7".to_owned(),
        ])
        .expect("both settings are recognized by FSL");
        let mut groups: [&mut dyn SettingLimits; 1] = [&mut limits];

        assert_eq!(
            overrides.apply_to_setting_group(&mut groups, "check"),
            Err(LimitError::OperationUnavailable {
                setting: Setting::ObservationInputBytes,
                operation: "check",
            })
        );
        assert_eq!(limits, before);
    }

    /// Trace: FR-003-AC-1, FR-003-AC-4, FR-003-AC-6.
    #[test]
    fn every_exposed_setting_updates_only_its_fsl_bound() {
        let defaults = SpineLimits::default();
        let default_bounds = defaults.bounds();
        for (setting, original) in default_bounds.iter().copied() {
            let requested = if original < u64::MAX {
                original + 1
            } else {
                original - 1
            };
            let operand = format!("{}={requested}", setting.name());
            let overrides = LimitOverrides::parse(&[operand]).expect("FSL parses exposed name");
            let mut effective = defaults;
            let mut call = call();
            overrides
                .apply_to(&mut effective, &mut call)
                .expect("FSL exposes setting to run");
            for (observed, bound) in effective.bounds() {
                assert_eq!(
                    bound,
                    if observed == setting {
                        requested
                    } else {
                        default_bounds
                            .iter()
                            .copied()
                            .find(|(default_setting, _)| *default_setting == observed)
                            .map(|(_, default_bound)| default_bound)
                            .expect("default has the same exposed setting")
                    },
                    "only {setting} should change"
                );
            }
        }
    }

    /// Trace: FR-003-AC-2, FR-003-AC-7, FR-003-AC-8.
    #[test]
    fn fsl_parser_refuses_unknown_malformed_and_duplicate_operands() {
        assert!(matches!(
            LimitOverrides::parse(&["model.declaration_records=1".to_owned()]),
            Err(UsageRefusal {
                cause: UsageCause::UnknownSetting,
                ..
            })
        ));
        assert!(matches!(
            LimitOverrides::parse(&["s1.nodes=ten".to_owned()]),
            Err(UsageRefusal {
                cause: UsageCause::NotAnInteger,
                ..
            })
        ));
        assert!(matches!(
            LimitOverrides::parse(&["s1.nodes=1".to_owned(), "s1.nodes=2".to_owned()]),
            Err(UsageRefusal {
                cause: UsageCause::Repeated,
                ..
            })
        ));
    }

    /// Trace: FR-003-AC-5, recognized settings outside run bounds are distinct refusals.
    #[test]
    fn recognized_but_unavailable_setting_has_operation_specific_error() {
        let overrides = LimitOverrides::parse(&["explore.states=11".to_owned()])
            .expect("FSL recognizes exploration settings");
        let mut limits = SpineLimits::default();
        let mut call = call();
        assert_eq!(
            overrides.apply_to(&mut limits, &mut call),
            Err(LimitError::OperationUnavailable {
                setting: Setting::ExploreStates,
                operation: "run",
            })
        );
    }

    /// Trace: FR-003-AC-1, FR-003-AC-6, FSL applies the exposed setting.
    #[test]
    fn s3_nodes_changes_only_the_checking_node_ceiling() {
        let overrides =
            LimitOverrides::parse(&["s3.nodes=7".to_owned()]).expect("FSL recognizes the setting");
        let mut limits = SpineLimits::default();
        let mut call = call();
        let original_checking = limits.checking;
        overrides
            .apply_to(&mut limits, &mut call)
            .expect("FSL exposes the typed node setting");
        assert_eq!(limits.checking, original_checking.with_nodes(7));
    }

    #[trace("FR-003-AC-9", "FR-003-AC-10")]
    #[test]
    fn each_named_value_setting_updates_only_call_limits() {
        let defaults = call().accounting;
        let settings = [
            Setting::ValueIntegerBits,
            Setting::ValueDecimalDigits,
            Setting::ValueScaleExpansion,
            Setting::ValueTextInputBytes,
            Setting::ValueTextScalars,
            Setting::ValueNormalizedScalars,
            Setting::ValueUnitEdges,
            Setting::ValueValueOccurrences,
        ];
        for setting in settings {
            let operand = format!("{}=7", setting.name());
            let overrides = LimitOverrides::parse(&[operand]).expect("FSL parses value name");
            assert_eq!(overrides.values(), &[(setting, 7)]);
            let mut limits = SpineLimits::default();
            let before_limits = limits;
            let mut call = call();
            overrides
                .apply_to(&mut limits, &mut call)
                .expect("value bounds are available to execute");
            assert_eq!(limits, before_limits);
            let mut expected = defaults;
            *fsl_foundation::setting::value_limit_field(&mut expected, setting)
                .expect("named value setting has a field") = 7;
            assert_eq!(call.accounting, expected, "only {setting} should change");
        }
    }

    #[trace("FR-003-AC-9")]
    #[test]
    fn unknown_limit_setting_is_rejected() {
        for setting in ["accounting.unknown=1"] {
            assert!(matches!(
                LimitOverrides::parse(&[setting.to_owned()]),
                Err(UsageRefusal {
                    cause: UsageCause::UnknownSetting,
                    ..
                })
            ));
        }
    }

    /// Trace: FR-003-AC-1, typed defaults are inherited when no override is supplied.
    #[test]
    fn an_empty_limit_set_is_a_noop() {
        let mut limits = SpineLimits::default();
        let mut call = call();
        let expected = limits;
        let overrides = LimitOverrides::parse(&[]).expect("empty set");
        overrides
            .apply_to(&mut limits, &mut call)
            .expect("empty set applies");
        assert_eq!(limits, expected);
        assert!(overrides.values().is_empty());
    }
}
