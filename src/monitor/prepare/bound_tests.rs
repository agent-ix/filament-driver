// SPDX-License-Identifier: AGPL-3.0-or-later
//! The deadline and request cancellation through complete preparation.

use filament_exact::{Cancel, CancelCause};
use ix_trace_rs::trace;

use super::tests::prepare_real_monitor_with;
use crate::monitor::{MonitorPreparationError as Error, MonitorPreparationLimits};

#[trace("FR-019-AC-2")]
#[test]
fn deadline_and_request_cancellation_keep_their_typed_causes_with_no_program() {
    for cause in [CancelCause::Deadline, CancelCause::Requested] {
        let cancel = Cancel::new();
        cancel.cancel(cause);
        let outcome = prepare_real_monitor_with(
            MonitorPreparationLimits {
                value_occurrences: 1_000_000,
                storage: 64 * 1024 * 1024,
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
