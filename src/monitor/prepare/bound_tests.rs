// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shared value-size and storage bounds, and the deadline, through complete
//! preparation: exact bound succeeds, one under stops with its own typed cause.

use filament_exact::{Cancel, CancelCause, Stop};
use ix_trace_rs::trace;

use super::tests::prepare_real_monitor_with;
use crate::monitor::{MonitorPreparationError as Error, MonitorPreparationLimits};

const AMPLE_VALUES: u64 = 1_000_000;
const AMPLE_STORAGE: u64 = 64 * 1024 * 1024;

fn prepares(limits: MonitorPreparationLimits) -> Result<(), Error> {
    prepare_real_monitor_with(limits, &Cancel::new(), &mut |_, _, _, _| {}).map(drop)
}

/// The least `bound` in `1..=ceiling` for which `succeeds` holds, assuming it is monotone.
fn least_sufficient(ceiling: u64, succeeds: impl Fn(u64) -> bool) -> u64 {
    assert!(succeeds(ceiling), "the ceiling must succeed");
    let (mut low, mut high) = (0, ceiling);
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if succeeds(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

#[trace("FR-019-AC-2")]
#[test]
fn value_occurrence_bound_succeeds_at_its_size_and_stops_one_under() {
    let at = |value_occurrences| MonitorPreparationLimits {
        value_occurrences,
        storage: AMPLE_STORAGE,
    };
    let exact = least_sufficient(AMPLE_VALUES, |bound| prepares(at(bound)).is_ok());
    assert!(exact > 1, "the real monitor needs more than one occurrence");
    prepares(at(exact)).expect("the exact value bound succeeds");
    assert!(matches!(
        prepares(at(exact - 1)),
        Err(Error::BoundedStop(Stop::ValueLimit { .. }))
    ));
}

#[trace("FR-019-AC-2")]
#[test]
fn storage_bound_succeeds_at_its_size_and_stops_one_under_with_a_storage_cause() {
    let at = |storage| MonitorPreparationLimits {
        value_occurrences: AMPLE_VALUES,
        storage,
    };
    let exact = least_sufficient(AMPLE_STORAGE, |bound| prepares(at(bound)).is_ok());
    assert!(exact > 1, "the real monitor retains storage");
    prepares(at(exact)).expect("the exact storage bound succeeds");
    assert!(matches!(
        prepares(at(exact - 1)),
        Err(Error::Storage { .. })
    ));
}

#[trace("FR-019-AC-2")]
#[test]
fn deadline_and_request_cancellation_keep_their_typed_causes_with_no_program() {
    for cause in [CancelCause::Deadline, CancelCause::Requested] {
        let cancel = Cancel::new();
        cancel.cancel(cause);
        let outcome = prepare_real_monitor_with(
            MonitorPreparationLimits {
                value_occurrences: AMPLE_VALUES,
                storage: AMPLE_STORAGE,
            },
            &cancel,
            &mut |_, _, _, _| {},
        );
        assert!(
            matches!(outcome, Err(Error::Cancelled(seen)) if seen == cause),
            "{cause:?} is retained"
        );
    }
}
