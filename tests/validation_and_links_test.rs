use std::cell::Cell;
use std::rc::Rc;

use formcore::{
    ErrorSource, FieldIdentity, Form, FormCore, FormEffect, RevalidateTrigger, SubmitDecision,
    SubmitErrors, SubmissionOutcome, ValidationLogic, ValidationTarget, ValidationTrigger,
};
use formcore_derive::Form;

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct AccountForm {
    a: String,
    b: String,
    c: String,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct DateRow {
    start: u32,
    end: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct ScheduleForm {
    rows: Vec<DateRow>,
}

#[test]
fn fm_fc_04_revalidate_logic_before_after_submit_and_reset() {
    let mut form = FormCore::new(AccountForm::default()).with_validation_logic(
        ValidationLogic::Revalidate {
            before_submit: RevalidateTrigger::Submit,
            after_submit: RevalidateTrigger::Change,
        },
    );

    let a_path = AccountForm::fields().a();
    let a_id = a_path.identity().clone();
    form.register_sync_field_validator(a_path.clone(), ValidationTrigger::DYNAMIC, |val, _| {
        if val.len() < 3 {
            vec!["too short".to_string()]
        } else {
            vec![]
        }
    });

    // Silent before attempt 1.
    let _ = form.set_field(&a_path, "x".into());
    assert!(form.field_errors(&a_id).is_empty());

    // Fails on attempt 1.
    let res = form.request_submit().expect("not submitting");
    assert!(matches!(res.decision, SubmitDecision::Blocked(_)));
    assert_eq!(form.submission_attempts(), 1);
    assert_eq!(form.field_errors(&a_id), vec![&"too short".to_string()]);

    // Revalidates live on keystroke after attempt 1.
    let _ = form.set_field(&a_path, "xyz".into());
    assert!(form.field_errors(&a_id).is_empty());
    let _ = form.set_field(&a_path, "xy".into());
    assert_eq!(form.field_errors(&a_id), vec![&"too short".to_string()]);

    // Resets back to silent after `reset()`.
    let _ = form.reset();
    assert_eq!(form.submission_attempts(), 0);
    let _ = form.set_field(&a_path, "x".into());
    assert!(form.field_errors(&a_id).is_empty());
}

#[test]
fn fm_fc_04_cyclic_linked_fields_terminate_and_execute_once() {
    let mut form = FormCore::new(AccountForm::default());
    let a_path = AccountForm::fields().a();
    let b_path = AccountForm::fields().b();
    let c_path = AccountForm::fields().c();

    let count_a = Rc::new(Cell::new(0usize));
    let count_b = Rc::new(Cell::new(0usize));
    let count_c = Rc::new(Cell::new(0usize));

    let ca = Rc::clone(&count_a);
    form.register_sync_field_validator(a_path.clone(), ValidationTrigger::CHANGE, move |_, _| {
        ca.set(ca.get() + 1);
        vec![]
    });
    let cb = Rc::clone(&count_b);
    form.register_sync_field_validator(b_path.clone(), ValidationTrigger::CHANGE, move |_, _| {
        cb.set(cb.get() + 1);
        vec![]
    });
    let cc = Rc::clone(&count_c);
    form.register_sync_field_validator(c_path.clone(), ValidationTrigger::CHANGE, move |_, _| {
        cc.set(cc.get() + 1);
        vec![]
    });

    // 2-cycle (a <-> b) plus 3-cycle (a -> b -> c -> a).
    form.on_change_listen_to(b_path.identity().clone(), a_path.identity().clone());
    form.on_change_listen_to(a_path.identity().clone(), b_path.identity().clone());
    form.on_change_listen_to(c_path.identity().clone(), b_path.identity().clone());
    form.on_change_listen_to(a_path.identity().clone(), c_path.identity().clone());

    let _ = form.set_field(&a_path, "hello".into());
    assert_eq!(count_a.get(), 1);
    assert_eq!(count_b.get(), 1);
    assert_eq!(count_c.get(), 1);
}

#[test]
fn fm_fc_04_item_relative_sibling_links() {
    let mut form = FormCore::new(ScheduleForm {
        rows: vec![
            DateRow { start: 1, end: 5 },
            DateRow { start: 10, end: 20 },
        ],
    });
    let ids = form
        .track_collection(&ScheduleForm::fields().rows())
        .expect("rows tracked");
    let r0 = ids[0];
    let r1 = ids[1];

    let r0_start = ScheduleForm::fields()
        .rows()
        .item(r0)
        .join(DateRow::fields().start());
    let r0_end = ScheduleForm::fields()
        .rows()
        .item(r0)
        .join(DateRow::fields().end());
    let r1_end = ScheduleForm::fields()
        .rows()
        .item(r1)
        .join(DateRow::fields().end());

    let r0_end_runs = Rc::new(Cell::new(0usize));
    let r1_end_runs = Rc::new(Cell::new(0usize));

    let c0 = Rc::clone(&r0_end_runs);
    form.register_sync_item_field_validator(
        r0_end.clone(),
        ValidationTrigger::CHANGE,
        move |_, _| {
            c0.set(c0.get() + 1);
            vec![]
        },
    );
    let c1 = Rc::clone(&r1_end_runs);
    form.register_sync_item_field_validator(
        r1_end.clone(),
        ValidationTrigger::CHANGE,
        move |_, _| {
            c1.set(c1.get() + 1);
            vec![]
        },
    );

    form.on_change_listen_to_sibling(
        Some(ScheduleForm::fields().rows().identity().clone()),
        FieldIdentity::field("end"),
        FieldIdentity::field("start"),
    );

    let _ = form.set_item_field(&r0_start, 3).expect("r0 live");
    assert_eq!(r0_end_runs.get(), 1, "sibling end in r0 must revalidate");
    assert_eq!(r1_end_runs.get(), 0, "other row r1 must NOT revalidate");
}

#[test]
fn fm_fc_04_error_source_isolation_and_sync_before_async_short_circuit() {
    let mut form = FormCore::new(AccountForm {
        a: "valid".into(),
        b: "".into(),
        c: "".into(),
    });
    let a_path = AccountForm::fields().a();
    let a_id = a_path.identity().clone();
    let a_target = ValidationTarget::Field(a_id.clone());

    form.register_sync_field_validator(a_path.clone(), ValidationTrigger::CHANGE, |val, _| {
        if val == "bad" {
            vec!["sync failed".to_string()]
        } else {
            vec![]
        }
    });
    let async_default = form.register_async_field_validator(
        a_id.clone(),
        ValidationTrigger::CHANGE,
        150,
        false,
    );
    let async_always = form.register_async_field_validator(
        a_id.clone(),
        ValidationTrigger::CHANGE,
        150,
        true,
    );

    // Seed Manual, FormSync, Server, Submit errors on `a`.
    let _ = form.set_error(a_target.clone(), ErrorSource::Manual, "manual-err".into());
    let _ = form.set_error(a_target.clone(), ErrorSource::FormSync, "form-sync-err".into());
    let _ = form.set_error(a_target.clone(), ErrorSource::Server, "server-err".into());
    let _ = form.set_error(a_target.clone(), ErrorSource::Submit, "submit-err".into());

    // Editing `a` to a valid value clears FormSync/Server/Submit/FieldSync and schedules both async
    // validators, while PRESERVING Manual!
    let fx_ok = form.set_field(&a_path, "good".into());
    assert_eq!(
        form.errors_for_source(&a_target, ErrorSource::Manual),
        vec![&"manual-err".to_string()]
    );
    assert!(form.errors_for_source(&a_target, ErrorSource::FormSync).is_empty());
    assert!(form.errors_for_source(&a_target, ErrorSource::Server).is_empty());
    assert!(form.errors_for_source(&a_target, ErrorSource::Submit).is_empty());

    let scheduled_ids: Vec<_> = fx_ok
        .effects
        .iter()
        .filter_map(|e| match e {
            FormEffect::ScheduleAsyncValidation { token, .. } => Some(token.validator_id),
            _ => None,
        })
        .collect();
    assert!(scheduled_ids.contains(&async_default));
    assert!(scheduled_ids.contains(&async_always));

    // Editing `a` to "bad" triggers sync failure -> cancels `async_default` and skips rescheduling it,
    // while `async_always` still schedules!
    let fx_bad = form.set_field(&a_path, "bad".into());
    let cancelled_ids: Vec<_> = fx_bad
        .effects
        .iter()
        .filter_map(|e| match e {
            FormEffect::CancelAsyncValidation { token } => Some(token.validator_id),
            _ => None,
        })
        .collect();
    let rescheduled_ids: Vec<_> = fx_bad
        .effects
        .iter()
        .filter_map(|e| match e {
            FormEffect::ScheduleAsyncValidation { token, .. } => Some(token.validator_id),
            _ => None,
        })
        .collect();
    assert!(cancelled_ids.contains(&async_default));
    assert!(!rescheduled_ids.contains(&async_default));
    assert!(rescheduled_ids.contains(&async_always));

    // `clear_error(target, Some(ErrorSource::Manual))` clears ONLY Manual, leaving FieldSync intact.
    let _ = form.clear_error(&a_target, Some(ErrorSource::Manual));
    assert!(form.errors_for_source(&a_target, ErrorSource::Manual).is_empty());
    assert_eq!(
        form.errors_for_source(&a_target, ErrorSource::FieldSync),
        vec![&"sync failed".to_string()]
    );

    // Submit start clears prior Submit & Server errors while preserving Manual.
    let _ = form.unregister_validator(async_default);
    let _ = form.unregister_validator(async_always);
    let _ = form.set_field(&a_path, "ok".into());
    let ready = form.request_submit().expect("ready");
    let snap = match ready.decision {
        SubmitDecision::Ready(s) => s,
        other => panic!("expected Ready, got {other:?}"),
    };
    let _ = form.finish_submission(
        snap.submission_id,
        SubmissionOutcome::rejected_server(
            SubmitErrors::new().with_field_error(a_id.clone(), "server rejected".into()),
        ),
    );
    let _ = form.set_error(a_target.clone(), ErrorSource::Manual, "keep manual".into());
    let blocked = form.request_submit().expect("not submitting");
    assert!(matches!(blocked.decision, SubmitDecision::Blocked(_)));
    assert!(form.errors_for_source(&a_target, ErrorSource::Server).is_empty());
    assert_eq!(
        form.errors_for_source(&a_target, ErrorSource::Manual),
        vec![&"keep manual".to_string()]
    );
}

#[test]
fn regression_stale_field_async_error_cleared_on_edit() {
    let mut form = FormCore::new(AccountForm {
        a: "taken".into(),
        b: "".into(),
        c: "".into(),
    });
    let a_path = AccountForm::fields().a();
    let a_id = a_path.identity().clone();
    let a_target = ValidationTarget::Field(a_id.clone());

    // Register a BLUR-only async validator AND a CHANGE sync validator.
    form.register_sync_field_validator(a_path.clone(), ValidationTrigger::CHANGE, |val, _| {
        if val.is_empty() {
            vec!["required".to_string()]
        } else {
            vec![]
        }
    });
    let blur_async = form.register_async_field_validator(
        a_id.clone(),
        ValidationTrigger::BLUR,
        0,
        false,
    );

    // Blur triggers async validation and produces a completed FieldAsync error.
    let blur_fx = form.blur_field(&a_id);
    let token = blur_fx
        .effects
        .iter()
        .find_map(|e| match e {
            FormEffect::ScheduleAsyncValidation { token, .. }
                if token.validator_id == blur_async =>
            {
                Some(*token)
            }
            _ => None,
        })
        .expect("blur async scheduled");
    let _ = form.begin_async_validation(token).expect("begin");
    let _ = form.complete_async_validation(
        token,
        vec![(a_target.clone(), "already taken".to_string())],
    );
    assert_eq!(
        form.errors_for_source(&a_target, ErrorSource::FieldAsync),
        vec![&"already taken".to_string()]
    );

    // Add a Manual error too to ensure it is still preserved.
    let _ = form.set_error(a_target.clone(), ErrorSource::Manual, "manual-sticky".into());

    // Editing `a` to "" fails sync validation (and BLUR-only async does not rerun);
    // the stale completed FieldAsync error MUST be cleared while Manual remains.
    let _ = form.set_field(&a_path, "".into());
    assert!(
        form.errors_for_source(&a_target, ErrorSource::FieldAsync)
            .is_empty(),
        "stale FieldAsync error must be cleared on value edit"
    );
    assert_eq!(
        form.errors_for_source(&a_target, ErrorSource::FieldSync),
        vec![&"required".to_string()]
    );
    assert_eq!(
        form.errors_for_source(&a_target, ErrorSource::Manual),
        vec![&"manual-sticky".to_string()]
    );
}

#[test]
fn regression_form_async_not_short_circuited_by_manual_submit_or_server_errors() {
    let mut form = FormCore::new(AccountForm {
        a: "ok".into(),
        b: "ok".into(),
        c: "".into(),
    });
    let a_path = AccountForm::fields().a();
    let b_path = AccountForm::fields().b();
    let b_target = ValidationTarget::Field(b_path.identity().clone());

    form.register_sync_field_validator(a_path.clone(), ValidationTrigger::CHANGE, |val, _| {
        if val == "sync-bad" {
            vec!["sync failed".to_string()]
        } else {
            vec![]
        }
    });
    let form_async = form.register_async_form_validator(ValidationTrigger::CHANGE, 50, false);

    // Seed Manual, Submit, and Server errors on sibling field `b` (no sync errors anywhere).
    let _ = form.set_error(b_target.clone(), ErrorSource::Manual, "manual".into());
    let _ = form.set_error(b_target.clone(), ErrorSource::Submit, "submit".into());
    let _ = form.set_error(b_target.clone(), ErrorSource::Server, "server".into());

    // Editing `a` to a sync-valid value MUST still schedule the non-`async_always` form async validator.
    let fx_valid = form.set_field(&a_path, "still-ok".into());
    assert!(
        fx_valid.effects.iter().any(|e| matches!(
            e,
            FormEffect::ScheduleAsyncValidation { token, .. } if token.validator_id == form_async
        )),
        "Manual/Submit/Server errors must not short-circuit form async validation"
    );

    // Editing `a` to fail sync validation MUST cancel and short-circuit the form async validator.
    let fx_sync_bad = form.set_field(&a_path, "sync-bad".into());
    assert!(fx_sync_bad.effects.iter().any(|e| matches!(
        e,
        FormEffect::CancelAsyncValidation { token } if token.validator_id == form_async
    )));
    assert!(!fx_sync_bad.effects.iter().any(|e| matches!(
        e,
        FormEffect::ScheduleAsyncValidation { token, .. } if token.validator_id == form_async
    )));
}
