use std::cell::Cell;
use std::rc::Rc;

use formcore::{
    ErrorSource, Form, FormCore, SubmitBlocker, SubmitDecision, ValidationTarget, ValidationTrigger,
};
use formcore_derive::Form;

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct LineItem {
    qty: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct ProfileForm {
    age: u32,
    price: f64,
    items: Vec<LineItem>,
}

#[derive(Clone, Debug, PartialEq)]
struct PartialDateDraft {
    year: Option<u16>,
    month: Option<u8>,
}

#[test]
fn fm_fc_03_raw_draft_parse_blocker_isolation_and_dirty_accounting() {
    let mut form = FormCore::new(ProfileForm {
        age: 20,
        price: 10.0,
        items: vec![LineItem { qty: 1 }, LineItem { qty: 2 }],
    });

    let typed_validator_calls = Rc::new(Cell::new(0usize));
    let calls_clone = Rc::clone(&typed_validator_calls);
    form.register_sync_field_validator(
        ProfileForm::fields().age(),
        ValidationTrigger::ALL,
        move |age, _| {
            calls_clone.set(calls_clone.get() + 1);
            if *age < 18 {
                vec!["must be at least 18".to_string()]
            } else {
                vec![]
            }
        },
    );

    let age_path = ProfileForm::fields().age();
    let age_id = age_path.identity().clone();

    // 1) Typing "abc" into age: u32 (initial 20):
    //    - keeps model.age == 20
    //    - raw_draft_text == Some("abc")
    //    - is_field_dirty == true, is_dirty == true, is_touched == true
    //    - skips typed min(18) validator
    //    - blocks request_submit() with SubmitBlocker::ParseErrors
    let _ = form.set_raw_text(&age_path, "abc", |s| {
        s.parse::<u32>().map_err(|_| "invalid integer".to_string())
    });

    assert_eq!(form.values().age, 20);
    assert_eq!(form.raw_draft_text(&age_id), Some("abc"));
    assert_eq!(form.parse_error(&age_id).map(String::as_str), Some("invalid integer"));
    assert_eq!(
        form.errors_for_source(&ValidationTarget::Field(age_id.clone()), ErrorSource::Parse),
        vec![&"invalid integer".to_string()]
    );
    assert!(form.is_field_dirty(&age_path));
    assert!(form.is_dirty());
    assert!(form.is_field_touched(&age_id));
    assert_eq!(typed_validator_calls.get(), 0, "typed validator must be skipped while parse-blocked");
    assert!(!form.can_submit());

    let submit = form.request_submit().expect("not already submitting");
    match submit.decision {
        SubmitDecision::Blocked(blockers) => {
            assert!(blockers.contains(&SubmitBlocker::ParseErrors {
                fields: vec![age_id.clone()]
            }));
        }
        other => panic!("expected Blocked(ParseErrors), got {other:?}"),
    }
    assert_eq!(typed_validator_calls.get(), 0, "submit must also skip typed validator on parse-blocked field");

    // 2) Re-typing "20" clears parse_error and returns is_dirty == false (non-sticky dirty!)
    let _ = form.set_raw_text(&age_path, "20", |s| {
        s.parse::<u32>().map_err(|_| "invalid integer".to_string())
    });
    assert_eq!(form.values().age, 20);
    assert_eq!(form.parse_error(&age_id), None);
    assert!(!form.has_parse_blocker(&age_id));
    assert!(!form.is_field_dirty(&age_path));
    assert!(!form.is_dirty());
    assert!(form.is_field_touched(&age_id), "touched remains sticky");
    assert_eq!(typed_validator_calls.get(), 1, "typed validator runs once parse succeeds");
    assert!(form.can_submit());

    // 3) Typing "12.0" into f64 preserves raw text until clear_clean_raw_draft or set_field.
    let price_path = ProfileForm::fields().price();
    let price_id = price_path.identity().clone();
    let _ = form.set_raw_text(&price_path, "12.0", |s| {
        s.parse::<f64>().map_err(|_| "invalid float".to_string())
    });
    assert_eq!(form.values().price, 12.0);
    assert_eq!(form.raw_draft_text(&price_id), Some("12.0"));

    let _ = form.clear_clean_raw_draft(&price_id);
    assert_eq!(form.raw_draft_text(&price_id), None);

    // Programmatic set_field also clears overlapping raw drafts.
    let _ = form.set_raw_text(&price_path, "15.50", |s| {
        s.parse::<f64>().map_err(|_| "invalid float".to_string())
    });
    assert_eq!(form.raw_draft_text(&price_id), Some("15.50"));
    let _ = form.set_field(&price_path, 15.5);
    assert_eq!(form.raw_draft_text(&price_id), None);

    // Custom typed RawDraftValue::Custom works cleanly.
    let _ = form.set_raw_draft(
        &age_path,
        PartialDateDraft {
            year: Some(2026),
            month: None,
        },
        |d| {
            d.month
                .map(u32::from)
                .ok_or_else(|| "incomplete draft".to_string())
        },
    );
    assert_eq!(
        form.raw_draft(&age_id)
            .and_then(|e| e.downcast_ref::<PartialDateDraft>()),
        Some(&PartialDateDraft {
            year: Some(2026),
            month: None,
        })
    );
    assert!(form.has_parse_blocker(&age_id));
    let _ = form.set_field(&age_path, 20);
    assert!(!form.has_parse_blocker(&age_id));

    // 4) Swapping/moving collection rows preserves parse blockers with CollectionItemId,
    //    and removing the parse-blocked row unblocks submission.
    let item_ids = form
        .track_collection(&ProfileForm::fields().items())
        .expect("items tracked");
    let id1 = item_ids[0];
    let id2 = item_ids[1];
    let item1_qty = ProfileForm::fields()
        .items()
        .item(id1)
        .join(LineItem::fields().qty());

    let _ = form
        .set_item_raw_text(&item1_qty, "NaN", |s| {
            s.parse::<u32>().map_err(|_| "bad qty".to_string())
        })
        .expect("item1 live");
    assert!(form.has_parse_blocker(item1_qty.identity()));
    assert!(!form.can_submit());

    // Swap rows [id1, id2] -> [id2, id1]: parse blocker stays bound to id1.
    let _ = form
        .collection_swap(&ProfileForm::fields().items(), id1, id2)
        .expect("swap");
    assert_eq!(form.collection_index_of(&ProfileForm::fields().items(), id1), Some(1));
    assert!(form.has_parse_blocker(item1_qty.identity()));
    assert_eq!(form.raw_draft_text(item1_qty.identity()), Some("NaN"));
    assert!(!form.can_submit());

    // Removing id1 prunes the parse blocker and unblocks submission!
    let _ = form
        .collection_remove(&ProfileForm::fields().items(), id1)
        .expect("remove id1");
    assert!(!form.has_parse_blockers());
    assert!(form.can_submit());
    let ready = form.request_submit().expect("submit succeeds");
    assert!(matches!(ready.decision, SubmitDecision::Ready(_)));
}
