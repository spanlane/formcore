use formcore::{Form, FormCore, FormStateSnapshot};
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
