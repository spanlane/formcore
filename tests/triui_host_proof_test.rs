//! Slice F2-C (`FM-FC-09` & `FM-FC-10`): Host-neutral retained 2D UI (`triui`) simulation proving
//! `DirtySet` -> `WidgetId` dirty-flag routing, collection subtree unmounting, zero-idle
//! `DebounceQueue` driving, and static `Send + Sync` contracts with zero async runtime or Dioxus.

use std::collections::{BTreeMap, BTreeSet};

use formcore::{
    DebounceQueue, DirtySet, ErrorSource, FieldDirtyFlags, FieldIdentity, FieldPath, Form,
    FormCore, FormEffect, FormEffects, ItemPath, RawDraftValue, SubmissionOutcome,
    SubmissionSnapshot, SubmitDecision, SubmitIntent, ValidationTarget, ValidationTrigger,
};
use formcore_derive::Form;

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct LineItem {
    sku: String,
    qty: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct OrderForm {
    customer: String,
    lines: Vec<LineItem>,
}

/// Static `Send + Sync` compile-time contract assertions (`DEC-FRM-09` / `DEC-FRM-10`).
fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn static_send_sync_bounds_on_cross_thread_types() {
    assert_send_sync::<DebounceQueue>();
    assert_send_sync::<FieldIdentity>();
    assert_send_sync::<FieldPath<OrderForm, String>>();
    assert_send_sync::<ItemPath<OrderForm, LineItem>>();
    assert_send_sync::<RawDraftValue>();
    assert_send_sync::<DirtySet>();
    assert_send_sync::<FormEffect>();
    assert_send_sync::<SubmissionSnapshot<OrderForm>>();
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
struct WidgetId(u64);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct RetainedDirtyFlags(u8);

impl RetainedDirtyFlags {
    const NONE: Self = Self(0);
    const PAINT: Self = Self(1 << 0);
    const LAYOUT: Self = Self(1 << 1);
    const TOPOLOGY: Self = Self(1 << 2);

    fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Simulated retained 2D UI host (analogous to `triui` / WGPU canvas).
struct RetainedUiHost {
    next_widget_id: u64,
    widgets: BTreeMap<FieldIdentity, WidgetId>,
    dirty: BTreeMap<WidgetId, RetainedDirtyFlags>,
    mounted_error_banners: BTreeSet<FieldIdentity>,
    unmounted_widgets: Vec<(FieldIdentity, WidgetId)>,
    debounce: DebounceQueue,
    pending_submit_ready: Option<u64>,
}

impl RetainedUiHost {
    fn new() -> Self {
        Self {
            next_widget_id: 1,
            widgets: BTreeMap::new(),
            dirty: BTreeMap::new(),
            mounted_error_banners: BTreeSet::new(),
            unmounted_widgets: Vec::new(),
            debounce: DebounceQueue::new(),
            pending_submit_ready: None,
        }
    }

    fn mount(&mut self, id: FieldIdentity) -> WidgetId {
        let wid = WidgetId(self.next_widget_id);
        self.next_widget_id += 1;
        self.widgets.insert(id, wid);
        self.dirty.insert(wid, RetainedDirtyFlags::NONE);
        wid
    }

    fn clear_frame_dirty(&mut self) {
        for flags in self.dirty.values_mut() {
            *flags = RetainedDirtyFlags::NONE;
        }
        self.unmounted_widgets.clear();
    }

    fn dirty_of(&self, wid: WidgetId) -> RetainedDirtyFlags {
        self.dirty
            .get(&wid)
            .copied()
            .unwrap_or(RetainedDirtyFlags::NONE)
    }

    /// Applies `FormEffects` from `FormCore` to the retained widget tree and `DebounceQueue`.
    fn apply_form_effects(&mut self, form: &FormCore<OrderForm>, fx: &FormEffects) {
        // 1) Feed timer effects into `#![no_std]` DebounceQueue & capture SubmitReady.
        self.debounce.apply_effects(&fx.effects);
        for effect in &fx.effects {
            if let FormEffect::SubmitReady { form_version } = effect {
                self.pending_submit_ready = Some(*form_version);
            }
        }

        // 2) Route exact field dirty flags to mounted WidgetIds.
        for (id, flags) in &fx.dirty.fields {
            if let Some(&wid) = self.widgets.get(id) {
                let mut ui_flags = RetainedDirtyFlags::NONE;

                if flags.intersects(
                    FieldDirtyFlags::VALUE | FieldDirtyFlags::DRAFT | FieldDirtyFlags::META,
                ) {
                    ui_flags.insert(RetainedDirtyFlags::PAINT);
                }

                if flags.intersects(FieldDirtyFlags::ERRORS) {
                    let has_errors_now = !form.field_errors(id).is_empty();
                    let had_banner = self.mounted_error_banners.contains(id);
                    if has_errors_now != had_banner {
                        if has_errors_now {
                            self.mounted_error_banners.insert(id.clone());
                        } else {
                            self.mounted_error_banners.remove(id);
                        }
                        // Mounting or unmounting an error banner shifts layout.
                        ui_flags.insert(RetainedDirtyFlags::LAYOUT);
                        ui_flags.insert(RetainedDirtyFlags::PAINT);
                    } else {
                        // Error message updated in place: paint-only.
                        ui_flags.insert(RetainedDirtyFlags::PAINT);
                    }
                }

                if flags.intersects(FieldDirtyFlags::STRUCTURE) {
                    ui_flags.insert(RetainedDirtyFlags::TOPOLOGY);
                    ui_flags.insert(RetainedDirtyFlags::LAYOUT);
                    ui_flags.insert(RetainedDirtyFlags::PAINT);
                }

                if !ui_flags.is_empty() {
                    self.dirty
                        .entry(wid)
                        .or_insert(RetainedDirtyFlags::NONE)
                        .insert(ui_flags);
                }
            }
        }

        // 3) Unmount retired collection item subtrees via `dirty.subtrees` + `FieldIdentity::subtree_keys`.
        for (subtree_root, flags) in &fx.dirty.subtrees {
            if flags.intersects(FieldDirtyFlags::STRUCTURE) {
                let retired_keys = subtree_root.subtree_keys(&self.widgets);
                for key in retired_keys {
                    if let Some(wid) = self.widgets.remove(&key) {
                        self.dirty.remove(&wid);
                        self.mounted_error_banners.remove(&key);
                        self.unmounted_widgets.push((key, wid));
                    }
                }
            }
        }
    }
}

#[test]
fn fm_fc_10_triui_retained_dirty_routing_subtree_unmount_and_zero_idle_debounce_loop() {
    let mut form = FormCore::new(OrderForm {
        customer: "Acme".into(),
        lines: vec![
            LineItem {
                sku: "A-1".into(),
                qty: 2,
            },
            LineItem {
                sku: "B-2".into(),
                qty: 5,
            },
        ],
    });

    let customer_path = OrderForm::fields().customer();
    let lines_path = OrderForm::fields().lines();
    let initial_ids = form.track_collection(&lines_path).expect("track lines");
    let item1 = initial_ids[0];
    let item2 = initial_ids[1];

    let item1_sku = lines_path.item(item1).join(LineItem::fields().sku());
    let item1_qty = lines_path.item(item1).join(LineItem::fields().qty());
    let item2_sku = lines_path.item(item2).join(LineItem::fields().sku());
    let item2_qty = lines_path.item(item2).join(LineItem::fields().qty());

    let mut ui = RetainedUiHost::new();
    let w_customer = ui.mount(customer_path.identity().clone());
    let w_lines = ui.mount(lines_path.identity().clone());
    let w_item1 = ui.mount(lines_path.item(item1).identity().clone());
    let w_item1_sku = ui.mount(item1_sku.identity().clone());
    let w_item1_qty = ui.mount(item1_qty.identity().clone());
    let w_item2 = ui.mount(lines_path.item(item2).identity().clone());
    let w_item2_sku = ui.mount(item2_sku.identity().clone());
    let w_item2_qty = ui.mount(item2_qty.identity().clone());

    // 1) VALUE | DRAFT | META -> PAINT-only on target; untouched siblings stay completely clean.
    let fx = form.set_field(&customer_path, "Acme Corp".into());
    ui.apply_form_effects(&form, &fx);
    assert_eq!(ui.dirty_of(w_customer), RetainedDirtyFlags::PAINT);
    assert!(ui.dirty_of(w_lines).is_empty());
    assert!(ui.dirty_of(w_item1_sku).is_empty());
    assert!(ui.dirty_of(w_item2_sku).is_empty());

    // 2) ERRORS: first error mounts banner -> LAYOUT | PAINT; updating error -> PAINT-only;
    //    clearing error unmounts banner -> LAYOUT | PAINT.
    ui.clear_frame_dirty();
    let fx = form.set_error(
        ValidationTarget::Field(customer_path.identity().clone()),
        ErrorSource::Manual,
        "manual 1".into(),
    );
    ui.apply_form_effects(&form, &fx);
    assert_eq!(
        ui.dirty_of(w_customer),
        RetainedDirtyFlags(RetainedDirtyFlags::LAYOUT.0 | RetainedDirtyFlags::PAINT.0)
    );

    ui.clear_frame_dirty();
    let fx = form.set_error(
        ValidationTarget::Field(customer_path.identity().clone()),
        ErrorSource::Manual,
        "manual 2".into(),
    );
    ui.apply_form_effects(&form, &fx);
    assert_eq!(ui.dirty_of(w_customer), RetainedDirtyFlags::PAINT);

    ui.clear_frame_dirty();
    let fx = form.clear_error(
        &ValidationTarget::Field(customer_path.identity().clone()),
        Some(ErrorSource::Manual),
    );
    ui.apply_form_effects(&form, &fx);
    assert_eq!(
        ui.dirty_of(w_customer),
        RetainedDirtyFlags(RetainedDirtyFlags::LAYOUT.0 | RetainedDirtyFlags::PAINT.0)
    );

    // 3) Collection append, move, and swap:
    //    `lines` container gets TOPOLOGY | LAYOUT | PAINT while untouched sibling WidgetIds stay clean!
    ui.clear_frame_dirty();
    let (item3, append_fx) = form
        .collection_append(
            &lines_path,
            LineItem {
                sku: "C-3".into(),
                qty: 1,
            },
        )
        .expect("append item3");
    ui.apply_form_effects(&form, &append_fx);
    assert_eq!(
        ui.dirty_of(w_lines),
        RetainedDirtyFlags(
            RetainedDirtyFlags::TOPOLOGY.0
                | RetainedDirtyFlags::LAYOUT.0
                | RetainedDirtyFlags::PAINT.0
        )
    );
    assert!(ui.dirty_of(w_item1).is_empty());
    assert!(ui.dirty_of(w_item1_sku).is_empty());
    assert!(ui.dirty_of(w_item1_qty).is_empty());
    assert!(ui.dirty_of(w_item2).is_empty());
    assert!(ui.dirty_of(w_item2_sku).is_empty());
    assert!(ui.dirty_of(w_item2_qty).is_empty());

    let item3_sku = lines_path.item(item3).join(LineItem::fields().sku());
    let w_item3 = ui.mount(lines_path.item(item3).identity().clone());
    let w_item3_sku = ui.mount(item3_sku.identity().clone());

    // Move item3 from index 2 to index 0.
    ui.clear_frame_dirty();
    let move_fx = form
        .collection_move_to_index(&lines_path, item3, 0)
        .expect("move");
    ui.apply_form_effects(&form, &move_fx);
    assert_eq!(
        ui.dirty_of(w_lines),
        RetainedDirtyFlags(
            RetainedDirtyFlags::TOPOLOGY.0
                | RetainedDirtyFlags::LAYOUT.0
                | RetainedDirtyFlags::PAINT.0
        )
    );
    assert!(ui.dirty_of(w_item1_sku).is_empty());
    assert!(ui.dirty_of(w_item2_sku).is_empty());
    assert!(ui.dirty_of(w_item3_sku).is_empty());

    // Swap item3 and item1.
    ui.clear_frame_dirty();
    let swap_fx = form
        .collection_swap(&lines_path, item3, item1)
        .expect("swap");
    ui.apply_form_effects(&form, &swap_fx);
    assert_eq!(
        ui.dirty_of(w_lines),
        RetainedDirtyFlags(
            RetainedDirtyFlags::TOPOLOGY.0
                | RetainedDirtyFlags::LAYOUT.0
                | RetainedDirtyFlags::PAINT.0
        )
    );
    assert!(ui.dirty_of(w_item1_sku).is_empty());
    assert!(ui.dirty_of(w_item2_sku).is_empty());
    assert!(ui.dirty_of(w_item3_sku).is_empty());

    // 4) Removing item1 unmounts all retired descendant WidgetIds via `dirty.subtrees` + `subtree_keys`.
    ui.clear_frame_dirty();
    let (_removed_item, remove_fx) = form.collection_remove(&lines_path, item1).expect("remove");
    ui.apply_form_effects(&form, &remove_fx);
    let unmounted_ids: BTreeSet<WidgetId> = ui
        .unmounted_widgets
        .iter()
        .map(|(_, wid)| *wid)
        .collect();
    assert_eq!(
        unmounted_ids,
        BTreeSet::from([w_item1, w_item1_sku, w_item1_qty])
    );
    assert!(ui.widgets.contains_key(lines_path.item(item2).identity()));
    assert!(ui.widgets.contains_key(item2_sku.identity()));
    assert!(ui.widgets.contains_key(lines_path.item(item3).identity()));
    assert!(ui.dirty_of(w_item2_sku).is_empty());
    assert!(ui.dirty_of(w_item3).is_empty());

    // 5) Full zero-idle `DebounceQueue` loop (ControlFlow::Wait pattern):
    //    register debounced async validator -> edit field -> sleep to next_deadline_ms ->
    //    request_submit() flushes debounce_ms == 0 -> advance_ms(0) drains immediately ->
    //    begin_async_validation -> complete_async_validation -> SubmitReady ->
    //    begin_submission_with_intent -> finish_submission.
    let async_vid = form.register_async_field_validator(
        customer_path.identity().clone(),
        ValidationTrigger::DYNAMIC,
        250,
        false,
    );

    assert_eq!(ui.debounce.next_deadline_ms(), None);

    // Edit triggers 250ms debounced async validation.
    let edit_fx = form.set_field(&customer_path, "Acme Industries".into());
    ui.apply_form_effects(&form, &edit_fx);
    assert_eq!(ui.debounce.len(), 1);
    assert_eq!(ui.debounce.next_deadline_ms(), Some(250));
    assert_eq!(ui.debounce.next_delay_ms(), Some(250));

    // Partial tick (100ms) -> still not due.
    assert!(ui.debounce.advance_ms(100).is_empty());
    assert_eq!(ui.debounce.now_ms(), 100);
    assert_eq!(ui.debounce.next_delay_ms(), Some(150));

    // User clicks submit before debounce finishes -> FormCore cancels old debounced run and
    // schedules immediate flush (`debounce_ms == 0`).
    let submit_transition = form.request_submit().expect("request submit");
    assert!(matches!(
        submit_transition.decision,
        SubmitDecision::AwaitingAsyncValidation { .. }
    ));
    ui.apply_form_effects(&form, &submit_transition.effects);
    assert_eq!(ui.debounce.len(), 1);
    assert_eq!(ui.debounce.next_deadline_ms(), Some(100));
    assert_eq!(ui.debounce.next_delay_ms(), Some(0));

    // Zero-idle frame loop wakes immediately (`delay == 0`) and drains the flushed token.
    let delay = ui.debounce.next_delay_ms().expect("immediate deadline");
    assert_eq!(delay, 0);
    let due_tokens = ui.debounce.advance_ms(delay);
    assert_eq!(due_tokens.len(), 1);
    let token = due_tokens[0];
    assert_eq!(token.validator_id, async_vid);
    assert!(ui.debounce.is_empty());
    assert_eq!(ui.debounce.next_deadline_ms(), None);

    // Host runs synchronous/threaded check and completes async validation.
    let (_start, begin_fx) = form
        .begin_async_validation(token)
        .expect("begin async validation");
    ui.apply_form_effects(&form, &begin_fx);
    assert!(form.is_validating());

    let complete_fx = form.complete_async_validation(token, vec![]);
    ui.apply_form_effects(&form, &complete_fx);
    assert!(!form.is_validating());
    assert_eq!(ui.pending_submit_ready, Some(form.form_version()));

    // Host observes `SubmitReady` and begins + finishes submission.
    let ready_transition = form
        .begin_submission_with_intent(SubmitIntent::Custom("checkout".into()))
        .expect("begin submission");
    let snap = match ready_transition.decision {
        SubmitDecision::Ready(snap) => snap,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(snap.intent, SubmitIntent::Custom("checkout".into()));
    assert_eq!(snap.values.customer, "Acme Industries");
    assert!(form.is_submitting());

    let finish_fx = form.finish_submission(snap.submission_id, SubmissionOutcome::accepted());
    ui.apply_form_effects(&form, &finish_fx);
    assert!(!form.is_submitting());
    assert_eq!(form.successful_submissions(), 1);
}
