use formcore::{CollectionItemId, FieldIdentity, Form, FormCore, FormStateSnapshot, SubmitErrors};
use formcore_derive::Form;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Form)]
struct Row {
    qty: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Form)]
struct CartForm {
    rows: Vec<Row>,
}

#[test]
fn snapshot_round_trip_and_retired_id_non_reuse_across_restore() {
    let mut form = FormCore::new(CartForm {
        rows: vec![Row { qty: 1 }, Row { qty: 2 }],
    });
    let ids = form
        .track_collection(&CartForm::fields().rows())
        .expect("tracked");
    let id1 = ids[0];
    let id2 = ids[1];

    let id1_qty = CartForm::fields()
        .rows()
        .item(id1)
        .join(Row::fields().qty());
    let _ = form.set_item_raw_text(&id1_qty, "oops", |s| {
        s.parse::<u32>().map_err(|_| "bad qty".to_string())
    });

    // Serialize & deserialize snapshot via JSON.
    let snap = form.snapshot();
    let json = serde_json::to_string(&snap).expect("serialize");
    let decoded: FormStateSnapshot<CartForm, String> =
        serde_json::from_str(&json).expect("deserialize");

    // 1) Fresh FormCore::from_snapshot preserves exact CollectionItemIds & parse blocker.
    let hydrated = FormCore::from_snapshot(decoded.clone());
    assert_eq!(
        hydrated.collection_ids(&CartForm::fields().rows()),
        Some(&[id1, id2][..])
    );
    assert!(hydrated.has_parse_blocker(id1_qty.identity()));
    assert_eq!(hydrated.raw_draft_text(id1_qty.identity()), Some("oops"));

    // 2) Removing id1 on live form then restoring the older snapshot MUST NOT reuse retired id1
    //    and MUST NOT rewind next_item_id!
    let _ = form
        .collection_remove(&CartForm::fields().rows(), id1)
        .expect("remove id1");
    let next_before_restore = form.collections().next_item_id();
    let _ = form.restore(decoded);
    assert!(form.collections().next_item_id() >= next_before_restore);

    let restored_ids = form
        .collection_ids(&CartForm::fields().rows())
        .expect("rows after restore");
    assert_eq!(restored_ids.len(), 2);
    assert!(
        !restored_ids.contains(&id1),
        "retired id1 must never be reused across restore"
    );
    assert!(restored_ids.contains(&id2), "non-retired id2 is preserved");
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct NonDefaultError {
    code: u16,
    message: String,
}

#[test]
fn fm_fc_09_submit_errors_serde_round_trip_and_partial_defaults() {
    let item_field = FieldIdentity::field("rows")
        .join_item(CollectionItemId::new(42))
        .join_field("qty");

    let original = SubmitErrors::new()
        .with_form_error("server unavailable".to_string())
        .with_field_error(item_field.clone(), "must be positive".to_string())
        .with_external_path_error("rows[0].qty", "out of stock".to_string());

    let json = serde_json::to_string(&original).expect("serialize SubmitErrors");
    let decoded: SubmitErrors<String> =
        serde_json::from_str(&json).expect("deserialize SubmitErrors");
    assert_eq!(decoded, original);

    // Partial JSON objects default omitted fields to empty Vecs.
    let empty_decoded: SubmitErrors<String> =
        serde_json::from_str("{}").expect("deserialize empty object");
    assert!(empty_decoded.is_empty());

    let form_only: SubmitErrors<String> =
        serde_json::from_str(r#"{"form_errors":["rate limited"]}"#)
            .expect("deserialize form_errors only");
    assert_eq!(form_only.form_errors, vec!["rate limited".to_string()]);
    assert!(form_only.field_errors.is_empty());
    assert!(form_only.external_path_errors.is_empty());

    let ext_only: SubmitErrors<String> =
        serde_json::from_str(r#"{"external_path_errors":[["email","taken"]]}"#)
            .expect("deserialize external_path_errors only");
    assert!(ext_only.form_errors.is_empty());
    assert!(ext_only.field_errors.is_empty());
    assert_eq!(
        ext_only.external_path_errors,
        vec![("email".to_string(), "taken".to_string())]
    );

    // Verify `E` does NOT require `Default` for serde(default) on SubmitErrors<E>.
    let custom_empty: SubmitErrors<NonDefaultError> =
        serde_json::from_str("{}").expect("deserialize non-Default E");
    assert!(custom_empty.is_empty());

    let custom = SubmitErrors::new().with_field_error(
        item_field,
        NonDefaultError {
            code: 422,
            message: "invalid".into(),
        },
    );
    let custom_json = serde_json::to_string(&custom).expect("serialize custom SubmitErrors");
    let custom_decoded: SubmitErrors<NonDefaultError> =
        serde_json::from_str(&custom_json).expect("deserialize custom SubmitErrors");
    assert_eq!(custom_decoded, custom);
}
