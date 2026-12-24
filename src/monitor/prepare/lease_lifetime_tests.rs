// SPDX-License-Identifier: AGPL-3.0-or-later

use std::rc::Rc;

use filament_contract_runtime::monitor::StepBudget;
use filament_exact::Cancel;
use ix_trace_rs::trace;

use super::tests::prepare_real_monitor;

#[trace("FR-019-AC-1", "FR-019-AC-2", "FR-019-AC-7")]
#[test]
fn complete_preparation_retains_cross_phase_leases_until_monitor_drop() {
    let mut phases = Vec::new();
    let prepared = prepare_real_monitor(64 * 1024 * 1024, &mut |phase, leases, live, _scratch| {
        phases.push((phase, leases.to_vec(), live));
    })
    .expect("complete bounded monitor preparation");
    assert_eq!(
        phases
            .iter()
            .map(|(phase, _, _)| *phase)
            .collect::<Vec<_>>(),
        ["closure", "types", "lowering", "layout"]
    );
    for pair in phases.windows(2) {
        let (_, previous, previous_live) = &pair[0];
        let (_, current, current_live) = &pair[1];
        assert!(
            current.starts_with(previous),
            "each later phase retains the earlier lease prefix"
        );
        let added = current[previous.len()..].iter().sum::<u64>();
        assert!(added > 0, "each real phase retains new storage");
        assert!(
            *current_live >= previous_live.saturating_add(added),
            "the shared storage owner accounts for each retained phase"
        );
    }

    let owner = Rc::downgrade(&prepared._leases);
    assert!(
        !prepared._leases.borrow().is_empty(),
        "the prepared program retains charged leases"
    );
    assert!(owner.upgrade().is_some(), "the program owns its leases");

    let cancel = Cancel::new();
    let monitor = prepared
        .build(
            StepBudget {
                work: u64::MAX,
                scalar: fsl_foundation::setting::default_value_limits(),
                stack_frames: 1_024,
                scratch_elements: 100_000,
                scratch_bytes: 64 * 1024 * 1024,
                retained_bytes: 64 * 1024 * 1024,
            },
            &cancel,
        )
        .expect("runtime monitor build retains the prepared owner");
    assert!(
        owner.upgrade().is_some(),
        "the built monitor owns its leases"
    );
    drop(monitor);
    assert!(
        owner.upgrade().is_none(),
        "dropping the monitor releases its retained leases"
    );
}
