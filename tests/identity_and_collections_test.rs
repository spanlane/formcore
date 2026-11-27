use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use formcore::{
    CollectionItemId, ErrorSource, FieldDirtyFlags, FieldIdentity, FieldKey, Form, FormCore,
    ValidationTarget,
};
use formcore_derive::Form;

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct Tag {
    label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct SubGroup {
    title: String,
    tags: Vec<Tag>,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct OrderItem {
    sku: String,
    sub: Vec<SubGroup>,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct OrderForm {
    counterparty: String,
    counterparty_account: String,
    items: Vec<OrderItem>,
}

fn hash_of<T: Hash>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn fm_fc_01_field_key_equivalence_and_send_sync() {
    assert_send_sync::<FieldKey>();
    assert_send_sync::<FieldIdentity>();
    assert_send_sync::<CollectionItemId>();

    let static_key = FieldKey::Static("x");
    let shared_key = FieldKey::Shared(Arc::from("x"));

    assert_eq!(static_key, shared_key);
    assert_eq!(static_key.cmp(&shared_key), std::cmp::Ordering::Equal);
    assert_eq!(hash_of(&static_key), hash_of(&shared_key));
}

#[test]
fn fm_fc_01_sibling_prefix_and_boundary_isolation() {
    let counterparty = OrderForm::fields().counterparty().identity().clone();
    let counterparty_account = OrderForm::fields().counterparty_account().identity().clone();

    assert!(!counterparty.contains(&counterparty_account));
    assert!(!counterparty_account.contains(&counterparty));
    assert!(!counterparty.relates_same_boundary(&counterparty_account));

    let items = OrderForm::fields().items().identity().clone();
    let id1 = CollectionItemId::new(1);
    let item1 = items.join_item(id1);
    let item1_sku = item1.join_field("sku");
    assert!(items.contains(&item1));
    assert!(items.contains(&item1_sku));
    assert!(!items.relates_same_boundary(&item1));
    assert!(!items.relates_same_boundary(&item1_sku));
    assert!(item1.relates_same_boundary(&item1_sku));
}

#[test]
fn fm_fc_01_three_level_nesting_dirty_isolation_cascade_cleanup_and_non_reuse() {
    let initial = OrderForm {
        counterparty: "Acme".into(),
        counterparty_account: "ACC-1".into(),
        items: vec![OrderItem {
            sku: "SKU-1".into(),
            sub: vec![SubGroup {
                title: "Sub-1".into(),
                tags: vec![Tag {
                    label: "urgent".into(),
                }],
            }],
        }],
    };

    let mut form = FormCore::new(initial.clone());

    // Track 3-level nested collections: items[id1].sub[id2].tags[id3].label
    let item_ids = form
        .track_collection(&OrderForm::fields().items())
        .expect("items tracked");
    let id1 = item_ids[0];

    let sub_path = OrderForm::fields()
        .items()
        .item(id1)
        .join(OrderItem::fields().sub());
    let sub_ids = form.track_collection(&sub_path).expect("sub tracked");
    let id2 = sub_ids[0];

    let tags_path = sub_path.item(id2).join(SubGroup::fields().tags());
    let tag_ids = form.track_collection(&tags_path).expect("tags tracked");
    let id3 = tag_ids[0];

    let label_path = tags_path.item(id3).join(Tag::fields().label());
    assert_eq!(form.item_value(&label_path).map(String::as_str), Some("urgent"));

    // Attach draft, manual error, and metadata to the deepest leaf so we can verify cascade cleanup.
    let _ = form.set_item_raw_text(&label_path, "bad", |_| Err("parse failed".to_string()));
    let _ = form.set_error(
        ValidationTarget::Field(label_path.identity().clone()),
        ErrorSource::Manual,
        "manual leaf error".to_string(),
    );
    assert!(form.has_parse_blocker(label_path.identity()));
    assert!(!form.field_errors(label_path.identity()).is_empty());
    assert!(form.is_field_touched(label_path.identity()));

    // 1) Appending a sibling item to `items` MUST NOT dirty `items[id1]` or `items[id1].sub[id2]`
    //    or `items[id1].sub[id2].tags[id3].label`.
    let (id4, append_effects) = form
        .collection_append(
            &OrderForm::fields().items(),
            OrderItem {
                sku: "SKU-2".into(),
                sub: vec![],
            },
        )
        .expect("append succeeded");
    assert_ne!(id4, id1);
    assert_eq!(
        append_effects
            .dirty
            .flags_for(OrderForm::fields().items().identity()),
        FieldDirtyFlags::STRUCTURE | FieldDirtyFlags::VALUE | FieldDirtyFlags::META
    );
    assert_eq!(
        append_effects
            .dirty
            .flags_for(OrderForm::fields().items().item(id1).identity()),
        FieldDirtyFlags::NONE
    );
    assert_eq!(
        append_effects
            .dirty
            .flags_for(sub_path.item(id2).identity()),
        FieldDirtyFlags::NONE
    );
    assert_eq!(
        append_effects.dirty.flags_for(label_path.identity()),
        FieldDirtyFlags::NONE
    );

    // 2) Removing `items[id1]` MUST cascade cleanup of nested CollectionState, raw_drafts,
    //    errors, and meta.
    let (removed, remove_effects) = form
        .collection_remove(&OrderForm::fields().items(), id1)
        .expect("remove id1");
    assert_eq!(removed.sku, "SKU-1");
    assert!(
        remove_effects
            .dirty
            .affects_field(label_path.identity())
    );
    assert!(!form.collections().contains_collection(sub_path.identity()));
    assert!(!form.collections().contains_collection(tags_path.identity()));
    assert!(form.raw_draft(label_path.identity()).is_none());
    assert!(form.field_errors(label_path.identity()).is_empty());
    assert!(form.store().field_meta.get(label_path.identity()).is_none());
    assert!(!form.has_parse_blockers());

    // 3) Retired IDs (`id1`, `id2`, `id3`) are NEVER reused across `reset()` or `reinitialize()`.
    let _ = form.reset();
    let reset_item_ids = form
        .collection_ids(&OrderForm::fields().items())
        .expect("items tracked after reset")
        .to_vec();
    assert_eq!(reset_item_ids.len(), 1);
    let reset_id1 = reset_item_ids[0];
    assert!(reset_id1 > id4, "reset must allocate fresh ID for retired baseline row");
    assert_ne!(reset_id1, id1);
    assert_ne!(reset_id1, id2);
    assert_ne!(reset_id1, id3);

    let reset_sub_path = OrderForm::fields()
        .items()
        .item(reset_id1)
        .join(OrderItem::fields().sub());
    let reset_sub_ids = form.track_collection(&reset_sub_path).expect("sub after reset");
    assert!(reset_sub_ids[0] > reset_id1);

    let _ = form.reinitialize(initial);
    let reinit_ids = form
        .track_collection(&OrderForm::fields().items())
        .expect("reinit items");
    assert!(reinit_ids[0] > reset_sub_ids[0]);
    assert_ne!(reinit_ids[0], id1);
    assert_ne!(reinit_ids[0], id2);
    assert_ne!(reinit_ids[0], id3);
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct NoteItem {
    text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct MultiCollectionForm {
    items: Vec<OrderItem>,
    notes: Vec<NoteItem>,
}

#[test]
fn regression_multi_collection_baseline_reset_and_item_dirty() {
    let initial = MultiCollectionForm {
        items: vec![
            OrderItem {
                sku: "SKU-1".into(),
                sub: vec![SubGroup {
                    title: "Sub-1".into(),
                    tags: vec![Tag { label: "t1".into() }],
                }],
            },
            OrderItem {
                sku: "SKU-2".into(),
                sub: vec![],
            },
        ],
        notes: vec![NoteItem {
            text: "initial note".into(),
        }],
    };

    let mut form = FormCore::new(initial);

    // Track 3+ baseline collections simultaneously (`items`, `notes`, `items[id1].sub`,
    // `items[id1].sub[id2].tags`).
    let item_ids = form
        .track_collection(&MultiCollectionForm::fields().items())
        .expect("items tracked");
    let id1 = item_ids[0];
    let id2 = item_ids[1];

    let note_ids = form
        .track_collection(&MultiCollectionForm::fields().notes())
        .expect("notes tracked");
    let n1 = note_ids[0];

    let sub_col = MultiCollectionForm::fields()
        .items()
        .item(id1)
        .join(OrderItem::fields().sub());
    let sub_ids = form.track_collection(&sub_col).expect("sub tracked");
    let s1 = sub_ids[0];

    let tags_col = sub_col.item(s1).join(SubGroup::fields().tags());
    let tag_ids = form.track_collection(&tags_col).expect("tags tracked");
    let t1 = tag_ids[0];

    // Nested baseline collections must all be marked `is_baseline == true` (regression for
    // `restore_from_snapshot` loop wipe).
    assert!(form.collections().get(sub_col.identity()).unwrap().is_baseline);
    assert!(form.collections().get(tags_col.identity()).unwrap().is_baseline);

    let sub_title = sub_col.item(s1).join(SubGroup::fields().title());
    let tag_label = tags_col.item(t1).join(Tag::fields().label());
    let note_text = MultiCollectionForm::fields()
        .notes()
        .item(n1)
        .join(NoteItem::fields().text());

    // Initially clean across all baseline collections.
    assert!(!form.is_item_field_dirty(&sub_title));
    assert!(!form.is_item_field_dirty(&tag_label));
    assert!(!form.is_item_field_dirty(&note_text));

    // Edit nested item field and reorder outer items; dirty tracks accurately and reverts cleanly.
    let _ = form
        .collection_swap(&MultiCollectionForm::fields().items(), id1, id2)
        .expect("swap");
    let _ = form
        .set_item_field(&tag_label, "t1-edited".into())
        .expect("edit tag");
    let _ = form
        .set_item_field(&note_text, "edited note".into())
        .expect("edit note");
    assert!(form.is_item_field_dirty(&tag_label));
    assert!(form.is_item_field_dirty(&note_text));
    assert!(!form.is_item_field_dirty(&sub_title));

    // Reverting leaf back to baseline makes `is_item_field_dirty` return false despite multiple
    // baseline collections and reordered outer rows.
    let _ = form
        .set_item_field(&tag_label, "t1".into())
        .expect("revert tag");
    assert!(!form.is_item_field_dirty(&tag_label));

    // Edit again and append a non-baseline row, then `reset()` surviving baseline collections.
    let _ = form
        .set_item_field(&sub_title, "Sub-1-changed".into())
        .expect("edit sub_title");
    let (extra_id, _) = form
        .collection_append(&MultiCollectionForm::fields().items(), OrderItem::default())
        .expect("append extra");

    let _ = form.reset();

    // Surviving baseline IDs are preserved in baseline order across all nested collections.
    assert_eq!(
        form.collection_ids(&MultiCollectionForm::fields().items()),
        Some(&[id1, id2][..])
    );
    assert_eq!(
        form.collection_ids(&MultiCollectionForm::fields().notes()),
        Some(&[n1][..])
    );
    assert_eq!(form.collection_ids(&sub_col), Some(&[s1][..]));
    assert_eq!(form.collection_ids(&tags_col), Some(&[t1][..]));
    assert!(form.collections().is_retired(extra_id));

    assert_eq!(form.item_value(&sub_title).map(String::as_str), Some("Sub-1"));
    assert_eq!(form.item_value(&tag_label).map(String::as_str), Some("t1"));
    assert_eq!(
        form.item_value(&note_text).map(String::as_str),
        Some("initial note")
    );
    assert!(!form.is_item_field_dirty(&sub_title));
    assert!(!form.is_item_field_dirty(&tag_label));
    assert!(!form.is_item_field_dirty(&note_text));
    assert!(!form.is_dirty());
}
