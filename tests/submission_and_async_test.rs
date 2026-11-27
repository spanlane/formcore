use formcore::{
    Form, FormCore, FormEffect, SubmissionId, SubmissionOutcome, SubmitBlocker, SubmitDecision,
    SubmitErrors, SubmitIntent, ValidationTarget, ValidationTrigger,
};
use formcore_derive::Form;

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct SignupForm {
    username: String,
    email: String,
}

#[test]
fn fm_fc_05_submit_reentry_guard_awaiting_cancel_and_stale_rejection() {
    let mut form = FormCore::new(SignupForm {
        username: "alice".into(),
        email: "alice@example.com".into(),
    });
    let username_path = SignupForm::fields().username();
    let email_path = SignupForm::fields().email();
    let username_id = username_path.identity().clone();
    let email_id = email_path.identity().clone();

    // 1) Request submit with no async validators -> Ready, is_submitting == true.
    let transition = form.request_submit().expect("first submit starts");
    let snap = match transition.decision {
        SubmitDecision::Ready(s) => s,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert!(form.is_submitting());
    assert_eq!(form.submission_attempts(), 1);

    // 2) Concurrent re-entry while is_submitting == true returns Err(AlreadySubmitting)
    //    and MUST NOT increment submission_attempts!
    assert_eq!(form.request_submit(), Err(SubmitBlocker::AlreadySubmitting));
    assert_eq!(form.submission_attempts(), 1);

    // 3) Stale SubmissionId on finish_submission is a complete no-op with empty DirtySet.
    let stale_fx = form.finish_submission(
        SubmissionId::new(9999),
        SubmissionOutcome::accepted(),
    );
    assert!(stale_fx.is_empty());
    assert!(form.is_submitting());
    assert_eq!(form.successful_submissions(), 0);

    // 4) Edit `username` while submission is in flight -> rejection error on `username` is
    //    dropped due to stale field version, while untouched `email` rejection error applies!
    let _ = form.set_field(&username_path, "alice2".into());
    let finish_fx = form.finish_submission(
        snap.submission_id,
        SubmissionOutcome::rejected_server(
            SubmitErrors::new()
                .with_field_error(username_id.clone(), "stale username error".into())
                .with_field_error(email_id.clone(), "email already registered".into()),
        ),
    );
    assert!(!form.is_submitting());
    assert!(!finish_fx.dirty.is_empty());
    assert!(form.field_errors(&username_id).is_empty(), "stale field error must be dropped");
    assert_eq!(
        form.field_errors(&email_id),
        vec![&"email already registered".to_string()]
    );

    // Duplicate finish_submission on same ID is also a complete no-op.
    let dup_fx = form.finish_submission(snap.submission_id, SubmissionOutcome::accepted());
    assert!(dup_fx.is_empty());

    // 5) Register debounced async field validator and test AwaitingAsyncValidation + cancel on edit.
    let _ = form.set_field(&email_path, "alice2@example.com".into());
    let async_vid = form.register_async_field_validator(
        username_id.clone(),
        ValidationTrigger::DYNAMIC,
        200,
        false,
    );

    let awaiting = form.request_submit().expect("not submitting");
    assert!(matches!(
        awaiting.decision,
        SubmitDecision::AwaitingAsyncValidation { .. }
    ));
    let flushed_token = awaiting
        .effects
        .effects
        .iter()
        .find_map(|e| match e {
            FormEffect::ScheduleAsyncValidation {
                token,
                debounce_ms,
                ..
            } => {
                assert_eq!(*debounce_ms, 0, "submit flushes debounce to 0");
                assert_eq!(token.validator_id, async_vid);
                Some(*token)
            }
            _ => None,
        })
        .expect("flushed async token");

    let (_start, _begin_fx) = form
        .begin_async_validation(flushed_token)
        .expect("begin accepted");
    assert!(form.is_validating());
    assert!(form.is_field_validating(&username_id));

    // Mutate field while AwaitingAsyncValidation -> cancels active token and cancels queued SubmitReady.
    let edit_fx = form.set_field(&username_path, "alice3".into());
    assert!(edit_fx.effects.iter().any(|e| matches!(
        e,
        FormEffect::CancelAsyncValidation { token } if *token == flushed_token
    )));
    let new_token = edit_fx
        .effects
        .iter()
        .find_map(|e| match e {
            FormEffect::ScheduleAsyncValidation { token, .. } => Some(*token),
            _ => None,
        })
        .expect("new async token scheduled on change");

    // Late completion of stale token MUST be a complete no-op with empty DirtySet!
    let stale_complete = form.complete_async_validation(
        flushed_token,
        vec![(
            ValidationTarget::Field(username_id.clone()),
            "stale async error".into(),
        )],
    );
    assert!(stale_complete.is_empty());
    assert!(form.field_errors(&username_id).is_empty());

    // Completing new_token MUST NOT emit SubmitReady because edit cancelled awaiting auto-submit!
    let _ = form.begin_async_validation(new_token).expect("begin new");
    let complete_fx = form.complete_async_validation(new_token, vec![]);
    assert!(
        !complete_fx
            .effects
            .iter()
            .any(|e| matches!(e, FormEffect::SubmitReady { .. }))
    );

    // Now request_submit -> AwaitingAsyncValidation -> complete cleanly -> emits SubmitReady!
    let awaiting2 = form.request_submit().expect("submit 3");
    let token2 = awaiting2
        .effects
        .effects
        .iter()
        .find_map(|e| match e {
            FormEffect::ScheduleAsyncValidation { token, .. } => Some(*token),
            _ => None,
        })
        .expect("flushed token 2");
    let _ = form.begin_async_validation(token2).expect("begin 2");
    let ready_fx = form.complete_async_validation(token2, vec![]);
    assert!(ready_fx.effects.iter().any(|e| matches!(
        e,
        FormEffect::SubmitReady { form_version } if *form_version == form.form_version()
    )));

    // Begin submission after SubmitReady without double-incrementing submission_attempts.
    let attempts_before = form.submission_attempts();
    let started = form
        .begin_submission_with_intent(SubmitIntent::Default)
        .expect("begin submission");
    let snap2 = match started.decision {
        SubmitDecision::Ready(s) => s,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(form.submission_attempts(), attempts_before);
    let _ = form.finish_submission(snap2.submission_id, SubmissionOutcome::accepted());
    assert_eq!(form.successful_submissions(), 1);
}
