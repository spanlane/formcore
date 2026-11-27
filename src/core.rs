//! Main [`FormCore`] pure-Rust, host-neutral headless form state machine.

use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use crate::draft::{RawDraftEntry, RawDraftValue};
use crate::effects::{AsyncValidationToken, FieldDirtyFlags, FormEffect, FormEffects};
use crate::identity::{CollectionItemId, FieldIdentity};
use crate::path::{CollectionPath, FieldPath, ItemPath};
use crate::resolver::{ExternalPathSchema, parse_external_path_string};
use crate::store::{CollectionRegistry, FieldMeta, FieldStore};
use crate::submission::{
    ActiveSubmission, SubmissionId, SubmissionOutcome, SubmissionSnapshot, SubmissionState,
    SubmitBlocker, SubmitDecision, SubmitIntent, SubmitTransition,
};
use crate::validation::{
    AsyncRunState, AsyncValidationStart, AsyncValidatorEntry, ErrorSource, FormError,
    FormValidatorContext, LinkPropagationLimits, SiblingLinkRule, SyncFieldValidator,
    SyncFormValidator, ValidationEngine, ValidationEvent, ValidationLogic, ValidationTarget,
    ValidationTrigger, ValidatorId,
};

/// Pure Rust, UI- and runtime-agnostic headless form state machine.
///
/// Every mutating method returns [`FormEffects`] containing a fine-grained [`crate::DirtySet`]
/// and host-neutral [`FormEffect`] commands (`ScheduleAsyncValidation`, `CancelAsyncValidation`,
/// `SubmitReady`). `FormCore` never spawns async tasks or performs timers/DOM operations.
pub struct FormCore<M, E = String> {
    store: FieldStore<M, E>,
    validation: ValidationEngine<M, E>,
    submission: SubmissionState,
    form_touched_on_submit: bool,
}

impl<M> FormCore<M, String> {
    /// Creates a new [`FormCore`] with the default `String` error type and identical current and
    /// initial values.
    pub fn new(initial_values: M) -> Self
    where
        M: Clone,
    {
        Self::from_parts(initial_values.clone(), initial_values)
    }
}

impl<M, E> FormCore<M, E> {
    /// Creates a new [`FormCore`] with an explicit error type `E` and identical current and
    /// initial values.
    pub fn new_with_error(initial_values: M) -> Self
    where
        M: Clone,
    {
        Self::from_parts(initial_values.clone(), initial_values)
    }

    /// Creates a new [`FormCore`] with explicit `values` and `initial_values` (no `M: Clone` required).
    pub fn from_parts(values: M, initial_values: M) -> Self {
        Self {
            store: FieldStore::new(values, initial_values),
            validation: ValidationEngine::new(),
            submission: SubmissionState::new(),
            form_touched_on_submit: false,
        }
    }

    /// Configures [`ValidationLogic`] during construction.
    pub fn with_validation_logic(mut self, logic: ValidationLogic) -> Self {
        self.validation.logic = logic;
        self
    }

    /// Updates the active [`ValidationLogic`].
    pub fn set_validation_logic(&mut self, logic: ValidationLogic) {
        self.validation.logic = logic;
    }

    /// Returns the active [`ValidationLogic`].
    pub fn validation_logic(&self) -> ValidationLogic {
        self.validation.logic
    }

    /// Configures cycle-safe BFS propagation bounds for linked fields.
    pub fn set_link_propagation_limits(&mut self, limits: LinkPropagationLimits) {
        self.validation.link_limits = limits;
    }

    /// Returns the current typed model values.
    pub fn values(&self) -> &M {
        &self.store.values
    }

    /// Returns the baseline initial model values.
    pub fn initial_values(&self) -> &M {
        &self.store.initial_values
    }

    /// Returns a read-only view of the underlying [`FieldStore`].
    pub fn store(&self) -> &FieldStore<M, E> {
        &self.store
    }

    /// Returns the arbitrary-depth [`CollectionRegistry`].
    pub fn collections(&self) -> &CollectionRegistry {
        &self.store.collections
    }

    /// Returns the monotonic form version counter.
    pub fn form_version(&self) -> u64 {
        self.store.form_version
    }

    /// Reads a typed field value using a total [`FieldPath`].
    pub fn field_value<'a, V>(&'a self, path: &FieldPath<M, V>) -> &'a V {
        path.get(&self.store.values)
    }

    /// Reads a typed nested/collection field value using a fallible [`ItemPath`].
    pub fn item_value<'a, V>(&'a self, path: &ItemPath<M, V>) -> Option<&'a V> {
        path.get(&self.store.values, &self.store.collections)
    }

    /// Returns the stored raw draft entry for `id`, if present.
    pub fn raw_draft(&self, id: &FieldIdentity) -> Option<&RawDraftEntry<E>> {
        self.store.raw_drafts.get(id)
    }

    /// Returns the stored raw text draft for `id`, if present and text-typed.
    pub fn raw_draft_text(&self, id: &FieldIdentity) -> Option<&str> {
        self.store
            .raw_drafts
            .get(id)
            .and_then(RawDraftEntry::as_text)
    }

    /// Returns the parse blocker error on `id`, if currently parse-blocked.
    pub fn parse_error(&self, id: &FieldIdentity) -> Option<&E> {
        self.store
            .raw_drafts
            .get(id)
            .and_then(|entry| entry.parse_error.as_ref())
    }

    /// Returns `true` if `id` currently holds a parse error.
    pub fn has_parse_blocker(&self, id: &FieldIdentity) -> bool {
        self.store.has_parse_blocker(id)
    }

    /// Returns `true` if any field in the form currently holds a parse error.
    pub fn has_parse_blockers(&self) -> bool {
        self.store.has_parse_blockers()
    }

    /// Returns metadata for `id`.
    pub fn field_meta(&self, id: &FieldIdentity) -> FieldMeta {
        self.store.meta(id)
    }

    /// Returns `true` if any field has been touched or a submission has been attempted.
    pub fn is_touched(&self) -> bool {
        self.form_touched_on_submit
            || self.store.field_meta.values().any(|meta| meta.is_touched)
    }

    /// Returns `true` if `id` has been touched.
    pub fn is_field_touched(&self, id: &FieldIdentity) -> bool {
        self.form_touched_on_submit
            || self
                .store
                .field_meta
                .get(id)
                .is_some_and(|meta| meta.is_touched)
    }

    /// Returns `true` if `id` has been blurred.
    pub fn is_blurred(&self, id: &FieldIdentity) -> bool {
        self.store
            .field_meta
            .get(id)
            .is_some_and(|meta| meta.is_blurred)
    }

    /// Returns `true` if any async validator is actively running.
    pub fn is_validating(&self) -> bool {
        self.validation.is_any_validating()
    }

    /// Returns `true` if any async validator targeting `id` is actively running.
    pub fn is_field_validating(&self, id: &FieldIdentity) -> bool {
        self.store
            .field_meta
            .get(id)
            .is_some_and(|meta| meta.is_validating)
    }

    /// Non-sticky form-level dirty state: `has_parse_blockers() || values != initial_values`.
    pub fn is_dirty(&self) -> bool
    where
        M: PartialEq,
    {
        self.store.has_parse_blockers() || self.store.values != self.store.initial_values
    }

    /// Non-sticky per-field dirty state: `has_parse_blocker(id) || current != initial`.
    pub fn is_field_dirty<V: PartialEq>(&self, path: &FieldPath<M, V>) -> bool {
        self.store.has_parse_blocker(path.identity())
            || path.get(&self.store.values) != path.get(&self.store.initial_values)
    }

    /// Non-sticky per-item-field dirty state for a fallible [`ItemPath`].
    pub fn is_item_field_dirty<V: PartialEq>(&self, path: &ItemPath<M, V>) -> bool {
        if self.store.has_parse_blocker(path.identity()) {
            return true;
        }
        let Some(current) = path.get(&self.store.values, &self.store.collections) else {
            return false;
        };
        let mut baseline_registry = CollectionRegistry::new();
        for (col_key, state) in self.store.collections.entries() {
            if state.is_baseline {
                let ids: Vec<CollectionItemId> = state
                    .baseline_ids
                    .iter()
                    .map(|slot| slot.unwrap_or(CollectionItemId::new(0)))
                    .collect();
                baseline_registry.restore_from_snapshot(
                    self.store.collections.next_item_id(),
                    [(
                        col_key.clone(),
                        crate::store::CollectionState {
                            live_ids: ids,
                            baseline_ids: Vec::new(),
                            is_baseline: true,
                        },
                    )]
                    .into_iter()
                    .collect(),
                );
            }
        }
        match path.get(&self.store.initial_values, &baseline_registry) {
            Some(initial) => current != initial,
            None => true,
        }
    }

    /// Returns `true` while a submission is actively in flight.
    pub fn is_submitting(&self) -> bool {
        self.submission.is_submitting()
    }

    /// Returns the number of submission attempts since initialization or last `reset()`.
    pub fn submission_attempts(&self) -> u64 {
        self.submission.submission_attempts
    }

    /// Returns the number of accepted submissions since initialization or last `reset()`.
    pub fn successful_submissions(&self) -> u64 {
        self.submission.successful_submissions
    }

    /// Returns `true` when the form is not submitting, has no parse blockers, has no errors,
    /// and has no pending async validations.
    pub fn can_submit(&self) -> bool {
        !self.submission.is_submitting()
            && !self.store.has_parse_blockers()
            && !self.validation.errors.has_any_errors()
            && !self.validation.has_pending_async()
    }

    /// Returns all errors attached to `target`.
    pub fn errors_for(&self, target: &ValidationTarget) -> Vec<&E> {
        self.validation.errors.errors_for(target)
    }

    /// Returns all errors attached to field `id`.
    pub fn field_errors(&self, id: &FieldIdentity) -> Vec<&E> {
        self.validation
            .errors
            .errors_for(&ValidationTarget::Field(id.clone()))
    }

    /// Returns all form-level errors.
    pub fn form_errors(&self) -> Vec<&E> {
        self.validation.errors.errors_for(&ValidationTarget::Form)
    }

    /// Returns all errors attached to `target` from a specific [`ErrorSource`].
    pub fn errors_for_source(&self, target: &ValidationTarget, source: ErrorSource) -> Vec<&E> {
        self.validation.errors.errors_for_source(target, source)
    }

    /// Returns all visible errors across the entire form in deterministic target/source order.
    pub fn visible_errors(&self) -> Vec<FormError<&E>> {
        self.validation.errors.all_errors()
    }

    /// Returns all visible errors for field `id`.
    pub fn visible_field_errors(&self, id: &FieldIdentity) -> Vec<&E> {
        self.field_errors(id)
    }

    // -------------------------------------------------------------------------
    // Validator & Linked-Field Registration
    // -------------------------------------------------------------------------

    /// Registers a synchronous field validator targeting a total [`FieldPath`].
    pub fn register_sync_field_validator<V, F>(
        &mut self,
        path: FieldPath<M, V>,
        triggers: ValidationTrigger,
        validator: F,
    ) -> ValidatorId
    where
        M: 'static,
        V: 'static,
        F: Fn(&V, &M) -> Vec<E> + 'static,
    {
        let id = self.validation.allocate_validator_id();
        let target = path.identity().clone();
        self.validation.sync_field_validators.push(SyncFieldValidator {
            id,
            target,
            triggers,
            run: Box::new(move |model, _| validator(path.get(model), model)),
        });
        id
    }

    /// Registers a synchronous field validator targeting a fallible [`ItemPath`].
    pub fn register_sync_item_field_validator<V, F>(
        &mut self,
        path: ItemPath<M, V>,
        triggers: ValidationTrigger,
        validator: F,
    ) -> ValidatorId
    where
        M: 'static,
        V: 'static,
        F: Fn(&V, &M) -> Vec<E> + 'static,
    {
        let id = self.validation.allocate_validator_id();
        let target = path.identity().clone();
        self.validation.sync_field_validators.push(SyncFieldValidator {
            id,
            target,
            triggers,
            run: Box::new(move |model, collections| match path.get(model, collections) {
                Some(val) => validator(val, model),
                None => Vec::new(),
            }),
        });
        id
    }

    /// Registers a synchronous validator keyed directly by [`FieldIdentity`].
    pub fn register_sync_identity_validator<F>(
        &mut self,
        target: FieldIdentity,
        triggers: ValidationTrigger,
        validator: F,
    ) -> ValidatorId
    where
        F: Fn(&M, &CollectionRegistry) -> Vec<E> + 'static,
    {
        let id = self.validation.allocate_validator_id();
        self.validation.sync_field_validators.push(SyncFieldValidator {
            id,
            target,
            triggers,
            run: Box::new(validator),
        });
        id
    }

    /// Registers a synchronous form-level validator (cross-field or external schema adapter).
    pub fn register_sync_form_validator<F>(
        &mut self,
        triggers: ValidationTrigger,
        validator: F,
    ) -> ValidatorId
    where
        F: Fn(&FormValidatorContext<'_, M>) -> Vec<(ValidationTarget, E)> + 'static,
    {
        let id = self.validation.allocate_validator_id();
        self.validation.sync_form_validators.push(SyncFormValidator {
            id,
            triggers,
            status: crate::validation::FormValidatorStatus::Unknown,
            run: Box::new(validator),
        });
        id
    }

    /// Registers an asynchronous field validator.
    ///
    /// When `async_always` is `false` (default), synchronous failures on `target` short-circuit
    /// and cancel this async validator.
    pub fn register_async_field_validator(
        &mut self,
        target: FieldIdentity,
        triggers: ValidationTrigger,
        debounce_ms: u32,
        async_always: bool,
    ) -> ValidatorId {
        let id = self.validation.allocate_validator_id();
        self.validation.async_validators.push(AsyncValidatorEntry {
            id,
            target: ValidationTarget::Field(target),
            triggers,
            debounce_ms,
            async_always,
            state: AsyncRunState::Idle,
            captured_addressing: None,
        });
        id
    }

    /// Registers an asynchronous form-level validator.
    pub fn register_async_form_validator(
        &mut self,
        triggers: ValidationTrigger,
        debounce_ms: u32,
        async_always: bool,
    ) -> ValidatorId {
        let id = self.validation.allocate_validator_id();
        self.validation.async_validators.push(AsyncValidatorEntry {
            id,
            target: ValidationTarget::Form,
            triggers,
            debounce_ms,
            async_always,
            state: AsyncRunState::Idle,
            captured_addressing: None,
        });
        id
    }

    /// Unregisters a sync or async validator, cancelling any active async run and clearing its errors.
    pub fn unregister_validator(&mut self, id: ValidatorId) -> FormEffects {
        let mut effects = FormEffects::new();
        self.validation
            .sync_field_validators
            .retain(|v| v.id != id);
        self.validation.sync_form_validators.retain(|v| v.id != id);
        self.validation
            .cancel_async_where(|v| v.id == id, &mut self.store, &mut effects);
        self.validation.async_validators.retain(|v| v.id != id);

        let cleared_targets = self.validation.errors.clear_validator(id);
        for target in cleared_targets {
            match target {
                ValidationTarget::Form => effects.dirty.mark_form_errors(),
                ValidationTarget::Field(fid) => {
                    effects.dirty.mark_field(fid, FieldDirtyFlags::ERRORS);
                }
            }
            effects.dirty.mark_form_meta();
        }
        effects
    }

    /// Registers an absolute linked-field dependency: changing `listen_to` revalidates `dependent`.
    pub fn on_change_listen_to(&mut self, dependent: FieldIdentity, listen_to: FieldIdentity) {
        self.validation.add_change_link(dependent, listen_to);
    }

    /// Registers an absolute linked-field dependency: blurring `listen_to` revalidates `dependent`.
    pub fn on_blur_listen_to(&mut self, dependent: FieldIdentity, listen_to: FieldIdentity) {
        self.validation.add_blur_link(dependent, listen_to);
    }

    /// Registers an item-relative sibling change link inside collection items.
    pub fn on_change_listen_to_sibling(
        &mut self,
        scope_prefix: Option<FieldIdentity>,
        dependent_rel: FieldIdentity,
        listen_to_rel: FieldIdentity,
    ) {
        self.validation.add_change_sibling_link(SiblingLinkRule {
            scope_prefix,
            listen_to_rel,
            dependent_rel,
        });
    }

    /// Registers an item-relative sibling blur link inside collection items.
    pub fn on_blur_listen_to_sibling(
        &mut self,
        scope_prefix: Option<FieldIdentity>,
        dependent_rel: FieldIdentity,
        listen_to_rel: FieldIdentity,
    ) {
        self.validation.add_blur_sibling_link(SiblingLinkRule {
            scope_prefix,
            listen_to_rel,
            dependent_rel,
        });
    }

    // -------------------------------------------------------------------------
    // Explicit Error Control
    // -------------------------------------------------------------------------

    /// Imperatively attaches an error to `target` under `source` (typically [`ErrorSource::Manual`]).
    ///
    /// Errors recorded with [`ErrorSource::Manual`] survive automatic field-write and submit-start
    /// clearing until cleared via [`Self::clear_error`] or `reset()`/`reinitialize()`.
    pub fn set_error(
        &mut self,
        target: ValidationTarget,
        source: ErrorSource,
        error: E,
    ) -> FormEffects {
        let mut effects = FormEffects::new();
        self.validation
            .errors
            .push_error(target.clone(), source, error);
        match target {
            ValidationTarget::Form => effects.dirty.mark_form_errors(),
            ValidationTarget::Field(id) => effects.dirty.mark_field(id, FieldDirtyFlags::ERRORS),
        }
        effects.dirty.mark_form_meta();
        effects
    }

    /// Clears errors on `target` matching `source` (or all sources if `source.is_none()`).
    pub fn clear_error(
        &mut self,
        target: &ValidationTarget,
        source: Option<ErrorSource>,
    ) -> FormEffects {
        let mut effects = FormEffects::new();
        if self.validation.errors.clear_target(target, source) {
            match target {
                ValidationTarget::Form => effects.dirty.mark_form_errors(),
                ValidationTarget::Field(id) => {
                    effects.dirty.mark_field(id.clone(), FieldDirtyFlags::ERRORS);
                }
            }
            effects.dirty.mark_form_meta();
        }
        effects
    }

    // -------------------------------------------------------------------------
    // Field Writes, Raw Drafts, Blur, Touch
    // -------------------------------------------------------------------------

    /// Sets a typed field value via a total [`FieldPath`], clearing overlapping raw drafts,
    /// auto-clearing non-manual errors, running sync validators & linked fields, and emitting
    /// host-neutral [`FormEffects`].
    pub fn set_field<V>(&mut self, path: &FieldPath<M, V>, value: V) -> FormEffects {
        *path.get_mut(&mut self.store.values) = value;
        let target = path.identity().clone();
        self.commit_field_write(&target, true)
    }

    /// Mutates a typed field value in place via a total [`FieldPath`].
    pub fn update_field<V>(
        &mut self,
        path: &FieldPath<M, V>,
        update: impl FnOnce(&mut V),
    ) -> FormEffects {
        update(path.get_mut(&mut self.store.values));
        let target = path.identity().clone();
        self.commit_field_write(&target, true)
    }

    /// Sets a typed nested/collection field value via a fallible [`ItemPath`].
    ///
    /// Returns `None` without panic if any ancestor collection item was removed.
    pub fn set_item_field<V>(&mut self, path: &ItemPath<M, V>, value: V) -> Option<FormEffects> {
        let slot = path.get_mut(&mut self.store.values, &self.store.collections)?;
        *slot = value;
        let target = path.identity().clone();
        Some(self.commit_field_write(&target, true))
    }

    /// Mutates a typed nested/collection field value in place via a fallible [`ItemPath`].
    pub fn update_item_field<V>(
        &mut self,
        path: &ItemPath<M, V>,
        update: impl FnOnce(&mut V),
    ) -> Option<FormEffects> {
        let slot = path.get_mut(&mut self.store.values, &self.store.collections)?;
        update(slot);
        let target = path.identity().clone();
        Some(self.commit_field_write(&target, true))
    }

    /// Applies raw text input for a total [`FieldPath`] with host-neutral parse-error isolation.
    ///
    /// - `Ok(val)`: retains `RawDraftEntry { draft: Text(raw), parse_error: None }`, clears
    ///   `ErrorSource::Parse`, and commits `val` through the normal write & validation pipeline.
    /// - `Err(err)`: preserves the last valid typed `Value`, stores `parse_error`, records
    ///   `ErrorSource::Parse`, marks `is_touched = true`, bumps versions (cancelling pending async
    ///   runs and queued auto-submit), skips typed validators on `target`, and blocks submission.
    pub fn set_raw_text<V>(
        &mut self,
        path: &FieldPath<M, V>,
        raw: impl Into<String>,
        parser: impl FnOnce(&str) -> Result<V, E>,
    ) -> FormEffects
    where
        E: Clone,
    {
        let raw_str = raw.into();
        let target = path.identity().clone();
        match parser(raw_str.as_str()) {
            Ok(val) => {
                self.store
                    .raw_drafts
                    .insert(target.clone(), RawDraftEntry::clean(RawDraftValue::Text(raw_str)));
                *path.get_mut(&mut self.store.values) = val;
                let mut effects = self.commit_field_write(&target, false);
                effects.dirty.mark_field(target, FieldDirtyFlags::DRAFT);
                effects
            }
            Err(err) => self.commit_parse_error(&target, RawDraftValue::Text(raw_str), err),
        }
    }

    /// Applies a custom typed raw draft for a total [`FieldPath`].
    pub fn set_raw_draft<V, D>(
        &mut self,
        path: &FieldPath<M, V>,
        draft: D,
        parser: impl FnOnce(&D) -> Result<V, E>,
    ) -> FormEffects
    where
        D: Clone + PartialEq + core::fmt::Debug + Send + Sync + 'static,
        E: Clone,
    {
        let target = path.identity().clone();
        match parser(&draft) {
            Ok(val) => {
                self.store.raw_drafts.insert(
                    target.clone(),
                    RawDraftEntry::clean(RawDraftValue::custom(draft)),
                );
                *path.get_mut(&mut self.store.values) = val;
                let mut effects = self.commit_field_write(&target, false);
                effects.dirty.mark_field(target, FieldDirtyFlags::DRAFT);
                effects
            }
            Err(err) => self.commit_parse_error(&target, RawDraftValue::custom(draft), err),
        }
    }

    /// Applies raw text input for a fallible nested/collection [`ItemPath`].
    pub fn set_item_raw_text<V>(
        &mut self,
        path: &ItemPath<M, V>,
        raw: impl Into<String>,
        parser: impl FnOnce(&str) -> Result<V, E>,
    ) -> Option<FormEffects>
    where
        E: Clone,
    {
        if path.get(&self.store.values, &self.store.collections).is_none() {
            return None;
        }
        let raw_str = raw.into();
        let target = path.identity().clone();
        match parser(raw_str.as_str()) {
            Ok(val) => {
                self.store
                    .raw_drafts
                    .insert(target.clone(), RawDraftEntry::clean(RawDraftValue::Text(raw_str)));
                let slot = path.get_mut(&mut self.store.values, &self.store.collections)?;
                *slot = val;
                let mut effects = self.commit_field_write(&target, false);
                effects.dirty.mark_field(target, FieldDirtyFlags::DRAFT);
                Some(effects)
            }
            Err(err) => Some(self.commit_parse_error(&target, RawDraftValue::Text(raw_str), err)),
        }
    }

    /// Applies a custom typed raw draft for a fallible nested/collection [`ItemPath`].
    pub fn set_item_raw_draft<V, D>(
        &mut self,
        path: &ItemPath<M, V>,
        draft: D,
        parser: impl FnOnce(&D) -> Result<V, E>,
    ) -> Option<FormEffects>
    where
        D: Clone + PartialEq + core::fmt::Debug + Send + Sync + 'static,
        E: Clone,
    {
        if path.get(&self.store.values, &self.store.collections).is_none() {
            return None;
        }
        let target = path.identity().clone();
        match parser(&draft) {
            Ok(val) => {
                self.store.raw_drafts.insert(
                    target.clone(),
                    RawDraftEntry::clean(RawDraftValue::custom(draft)),
                );
                let slot = path.get_mut(&mut self.store.values, &self.store.collections)?;
                *slot = val;
                let mut effects = self.commit_field_write(&target, false);
                effects.dirty.mark_field(target, FieldDirtyFlags::DRAFT);
                Some(effects)
            }
            Err(err) => Some(self.commit_parse_error(&target, RawDraftValue::custom(draft), err)),
        }
    }

    /// Clears a raw draft entry for `id` ONLY when `parse_error.is_none()` (for blur-time formatting).
    pub fn clear_clean_raw_draft(&mut self, id: &FieldIdentity) -> FormEffects {
        let mut effects = FormEffects::new();
        let should_remove = self
            .store
            .raw_drafts
            .get(id)
            .is_some_and(|entry| entry.parse_error.is_none());
        if should_remove {
            self.store.raw_drafts.remove(id);
            effects.dirty.mark_field(id.clone(), FieldDirtyFlags::DRAFT);
        }
        effects
    }

    /// Marks `id` as touched without modifying its value.
    pub fn touch_field(&mut self, id: &FieldIdentity) -> FormEffects {
        let mut effects = FormEffects::new();
        if self.store.mark_touched(id) {
            effects.dirty.mark_field(id.clone(), FieldDirtyFlags::META);
            effects.dirty.mark_form_meta();
        }
        effects
    }

    /// Handles a blur event on `id`: sets `is_blurred` + `is_touched` and runs blur validators
    /// (including cycle-safe BFS linked blur targets).
    pub fn blur_field(&mut self, id: &FieldIdentity) -> FormEffects {
        let mut effects = FormEffects::new();
        if self.store.mark_blurred(id) {
            effects.dirty.mark_field(id.clone(), FieldDirtyFlags::META);
            effects.dirty.mark_form_meta();
        }

        let targets = self
            .validation
            .resolve_linked_targets(id, ValidationEvent::Blur);
        let attempts = self.submission.submission_attempts;
        for target_id in &targets {
            self.validation.run_sync_field(
                target_id,
                ValidationEvent::Blur,
                attempts,
                &self.store,
                &mut effects.dirty,
            );
        }
        self.validation.run_sync_forms(
            ValidationEvent::Blur,
            attempts,
            &self.store,
            &mut effects.dirty,
        );

        let target_set: BTreeSet<FieldIdentity> = targets.into_iter().collect();
        self.validation.schedule_async_matching(
            |t| match t {
                ValidationTarget::Form => true,
                ValidationTarget::Field(fid) => target_set.contains(fid),
            },
            ValidationEvent::Blur,
            attempts,
            None,
            &mut self.store,
            &mut effects,
        );

        effects
    }

    // -------------------------------------------------------------------------
    // Dynamic Collection Operations (Arbitrary Nesting Depth)
    // -------------------------------------------------------------------------

    /// Ensures a top-level or nested collection is tracked in [`CollectionRegistry`] and returns
    /// its ordered live [`CollectionItemId`]s.
    pub fn track_collection<I, P: CollectionPath<M, I>>(
        &mut self,
        path: &P,
    ) -> Option<Vec<CollectionItemId>> {
        let current_len = path.resolve(&self.store.values, &self.store.collections)?.len();
        let initial_len = path
            .resolve_initial(&self.store.initial_values, &self.store.collections)
            .map(Vec::len);
        let col_id = path.collection_identity().clone();
        let ids = self
            .store
            .collections
            .ensure_tracked(&col_id, current_len, initial_len)
            .to_vec();
        Some(ids)
    }

    /// Returns the live ordered [`CollectionItemId`]s for a tracked collection, if tracked.
    pub fn collection_ids<I, P: CollectionPath<M, I>>(
        &self,
        path: &P,
    ) -> Option<&[CollectionItemId]> {
        self.store.collections.live_ids(path.collection_identity())
    }

    /// Returns the live length of a collection.
    pub fn collection_len<I, P: CollectionPath<M, I>>(&self, path: &P) -> Option<usize> {
        path.resolve(&self.store.values, &self.store.collections)
            .map(Vec::len)
    }

    /// Returns the current index of `item_id` inside `path`, if live.
    pub fn collection_index_of<I, P: CollectionPath<M, I>>(
        &self,
        path: &P,
        item_id: CollectionItemId,
    ) -> Option<usize> {
        self.store
            .collections
            .index_of(path.collection_identity(), item_id)
    }

    /// Appends `item` to a top-level or nested collection.
    ///
    /// Marks only `Exact(col)` (`STRUCTURE | VALUE | META`) and `Ancestors(col)` (`VALUE`),
    /// keeping existing untouched item subtrees clean.
    pub fn collection_append<I, P: CollectionPath<M, I>>(
        &mut self,
        path: &P,
        item: I,
    ) -> Option<(CollectionItemId, FormEffects)> {
        let current_len = path.resolve(&self.store.values, &self.store.collections)?.len();
        let initial_len = path
            .resolve_initial(&self.store.initial_values, &self.store.collections)
            .map(Vec::len);
        let col_id = path.collection_identity().clone();
        let vec = path.resolve_mut(&mut self.store.values, &self.store.collections)?;
        vec.push(item);
        let new_id = self
            .store
            .collections
            .append(&col_id, current_len, initial_len);
        let effects = self.commit_collection_structural_change(&col_id, &[]);
        Some((new_id, effects))
    }

    /// Inserts `item` at `index` (clamped to `len`) in a top-level or nested collection.
    pub fn collection_insert<I, P: CollectionPath<M, I>>(
        &mut self,
        path: &P,
        index: usize,
        item: I,
    ) -> Option<(CollectionItemId, FormEffects)> {
        let current_len = path.resolve(&self.store.values, &self.store.collections)?.len();
        let initial_len = path
            .resolve_initial(&self.store.initial_values, &self.store.collections)
            .map(Vec::len);
        let col_id = path.collection_identity().clone();
        let vec = path.resolve_mut(&mut self.store.values, &self.store.collections)?;
        let clamped = index.min(vec.len());
        vec.insert(clamped, item);
        let new_id = self
            .store
            .collections
            .insert(&col_id, clamped, current_len, initial_len);
        let effects = self.commit_collection_structural_change(&col_id, &[]);
        Some((new_id, effects))
    }

    /// Removes `item_id` from a top-level or nested collection, cascading cleanup of nested
    /// `CollectionState`, `raw_drafts`, `errors`, `meta`, and subtree async validators.
    pub fn collection_remove<I, P: CollectionPath<M, I>>(
        &mut self,
        path: &P,
        item_id: CollectionItemId,
    ) -> Option<(I, FormEffects)> {
        let col_id = path.collection_identity().clone();
        let idx = self.store.collections.index_of(&col_id, item_id)?;
        let vec = path.resolve_mut(&mut self.store.values, &self.store.collections)?;
        if idx >= vec.len() {
            return None;
        }
        let removed_value = vec.remove(idx);
        let (_, removed_item_identity) = self.store.collections.remove(&col_id, item_id)?;
        let effects = self.commit_collection_structural_change(&col_id, &[removed_item_identity]);
        Some((removed_value, effects))
    }

    /// Moves `item_id` to `new_index` inside a top-level or nested collection, preserving all
    /// surviving item drafts, metadata, and nested subtrees automatically.
    pub fn collection_move_to_index<I, P: CollectionPath<M, I>>(
        &mut self,
        path: &P,
        item_id: CollectionItemId,
        new_index: usize,
    ) -> Option<FormEffects> {
        let col_id = path.collection_identity().clone();
        let (old_idx, target_idx) =
            self.store
                .collections
                .move_to_index(&col_id, item_id, new_index)?;
        let vec = path.resolve_mut(&mut self.store.values, &self.store.collections)?;
        if old_idx < vec.len() && target_idx < vec.len() && old_idx != target_idx {
            let elem = vec.remove(old_idx);
            vec.insert(target_idx, elem);
        }
        Some(self.commit_collection_structural_change(&col_id, &[]))
    }

    /// Swaps two items by [`CollectionItemId`] inside a top-level or nested collection.
    pub fn collection_swap<I, P: CollectionPath<M, I>>(
        &mut self,
        path: &P,
        a: CollectionItemId,
        b: CollectionItemId,
    ) -> Option<FormEffects> {
        let col_id = path.collection_identity().clone();
        let (idx_a, idx_b) = self.store.collections.swap(&col_id, a, b)?;
        let vec = path.resolve_mut(&mut self.store.values, &self.store.collections)?;
        if idx_a < vec.len() && idx_b < vec.len() {
            vec.swap(idx_a, idx_b);
        }
        Some(self.commit_collection_structural_change(&col_id, &[]))
    }

    /// Replaces all items in a collection, retiring prior item identities and pruning their subtrees.
    pub fn collection_replace<I, P: CollectionPath<M, I>>(
        &mut self,
        path: &P,
        items: Vec<I>,
    ) -> Option<(Vec<CollectionItemId>, FormEffects)> {
        let current_len = path.resolve(&self.store.values, &self.store.collections)?.len();
        let initial_len = path
            .resolve_initial(&self.store.initial_values, &self.store.collections)
            .map(Vec::len);
        let new_len = items.len();
        let col_id = path.collection_identity().clone();
        let vec = path.resolve_mut(&mut self.store.values, &self.store.collections)?;
        *vec = items;
        let (removed_subtrees, new_ids) =
            self.store
                .collections
                .replace(&col_id, current_len, new_len, initial_len);
        let effects = self.commit_collection_structural_change(&col_id, &removed_subtrees);
        Some((new_ids, effects))
    }

    /// Clears all items from a collection, retiring all item identities and pruning their subtrees.
    pub fn collection_clear<I, P: CollectionPath<M, I>>(&mut self, path: &P) -> Option<FormEffects> {
        let (_, effects) = self.collection_replace(path, Vec::new())?;
        Some(effects)
    }

    // -------------------------------------------------------------------------
    // Reset, Reinitialize, Validation Dispatch
    // -------------------------------------------------------------------------

    /// Resets the form back to `initial_values`, clearing drafts, errors, metadata, submission
    /// attempts, and active async runs while never rewinding or reusing retired [`CollectionItemId`]s.
    pub fn reset(&mut self) -> FormEffects
    where
        M: Clone,
    {
        let mut effects = FormEffects::new();
        self.validation
            .cancel_async_where(|_| true, &mut self.store, &mut effects);
        self.store.values = self.store.initial_values.clone();
        self.store.collections.reset_to_baseline();
        self.store.raw_drafts.clear();
        self.store.field_meta.clear();
        self.store.bump_form_version();
        self.validation.errors.clear_all();
        self.validation.collapse_form_sync_status();
        self.submission.clear_lifecycle();
        self.form_touched_on_submit = false;

        effects.dirty.mark_all_fields();
        effects.dirty.mark_form_meta();
        effects.dirty.mark_form_errors();
        effects
    }

    /// Resets one static field back to its value in `initial_values`.
    pub fn reset_field<V: Clone>(&mut self, path: &FieldPath<M, V>) -> FormEffects {
        let mut effects = FormEffects::new();
        let target = path.identity().clone();
        let initial = path.get(&self.store.initial_values).clone();
        *path.get_mut(&mut self.store.values) = initial;

        self.store.bump_field_version(&target);
        self.submission.cancel_awaiting_async();

        let removed_drafts = self.store.clear_overlapping_raw_drafts(&target);
        for d in removed_drafts {
            effects.dirty.mark_field(d, FieldDirtyFlags::DRAFT);
        }
        self.store.field_meta.remove(&target);
        self.validation
            .errors
            .clear_target(&ValidationTarget::Field(target.clone()), None);
        self.validation.collapse_form_sync_status();
        self.validation.cancel_async_where(
            |v| match &v.target {
                ValidationTarget::Form => true,
                ValidationTarget::Field(fid) => target.relates_same_boundary(fid),
            },
            &mut self.store,
            &mut effects,
        );

        effects.dirty.mark_field(
            target.clone(),
            FieldDirtyFlags::VALUE
                | FieldDirtyFlags::DRAFT
                | FieldDirtyFlags::ERRORS
                | FieldDirtyFlags::META,
        );
        effects.dirty.mark_ancestors(&target, FieldDirtyFlags::VALUE);
        effects.dirty.mark_form_meta();
        effects
    }

    /// Replaces both `values` and `initial_values` with `new_initial`, clearing drafts, errors,
    /// metadata, and tracked collections while preserving the monotonic `next_item_id` counter.
    pub fn reinitialize(&mut self, new_initial: M) -> FormEffects
    where
        M: Clone,
    {
        let mut effects = FormEffects::new();
        self.validation
            .cancel_async_where(|_| true, &mut self.store, &mut effects);
        self.store.values = new_initial.clone();
        self.store.initial_values = new_initial;
        self.store.collections.reinitialize();
        self.store.raw_drafts.clear();
        self.store.field_meta.clear();
        self.store.bump_form_version();
        self.validation.errors.clear_all();
        self.validation.collapse_form_sync_status();
        self.submission.clear_lifecycle();
        self.form_touched_on_submit = false;

        effects.dirty.mark_all_fields();
        effects.dirty.mark_form_meta();
        effects.dirty.mark_form_errors();
        effects
    }

    /// Runs mount-time (`ValidationTrigger::MOUNT`) sync and async validators.
    pub fn validate_initialization(&mut self) -> FormEffects {
        self.validate_all(ValidationEvent::Mount)
    }

    /// Explicitly validates a single field for `event`.
    pub fn validate_field(&mut self, id: &FieldIdentity, event: ValidationEvent) -> FormEffects {
        let mut effects = FormEffects::new();
        let attempts = self.submission.submission_attempts;
        self.validation
            .run_sync_field(id, event, attempts, &self.store, &mut effects.dirty);
        self.validation.schedule_async_matching(
            |t| matches!(t, ValidationTarget::Field(fid) if fid == id),
            event,
            attempts,
            None,
            &mut self.store,
            &mut effects,
        );
        effects
    }

    /// Explicitly validates all registered sync and async validators matching `event`.
    pub fn validate_all(&mut self, event: ValidationEvent) -> FormEffects {
        let mut effects = FormEffects::new();
        let attempts = self.submission.submission_attempts;
        let field_targets: Vec<FieldIdentity> = self
            .validation
            .sync_field_validators
            .iter()
            .map(|v| v.target.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        for fid in &field_targets {
            self.validation
                .run_sync_field(fid, event, attempts, &self.store, &mut effects.dirty);
        }
        self.validation
            .run_sync_forms(event, attempts, &self.store, &mut effects.dirty);
        self.validation.schedule_async_matching(
            |_| true,
            event,
            attempts,
            None,
            &mut self.store,
            &mut effects,
        );
        effects
    }

    // -------------------------------------------------------------------------
    // Async Validation Lifecycle
    // -------------------------------------------------------------------------

    /// Transitions a scheduled [`AsyncValidationToken`] into the active running state and captures
    /// a run-start [`crate::CapturedCollectionAddressing`] snapshot.
    ///
    /// Returns `None` if `token` was cancelled, superseded, or already running.
    pub fn begin_async_validation(
        &mut self,
        token: AsyncValidationToken,
    ) -> Option<(AsyncValidationStart, FormEffects)> {
        self.validation.begin_async(token, &mut self.store)
    }

    /// Completes an async validation run for `token` with `errors`.
    ///
    /// If `token` is stale or cancelled, this is a complete no-op returning an empty [`FormEffects`]
    /// with an empty [`crate::DirtySet`].
    pub fn complete_async_validation(
        &mut self,
        token: AsyncValidationToken,
        errors: Vec<(ValidationTarget, E)>,
    ) -> FormEffects {
        let Some(mut effects) =
            self.validation
                .complete_async(token, errors, &mut self.store)
        else {
            return FormEffects::new();
        };

        if let Some(expected_version) = self.submission.awaiting_async_version {
            if expected_version != self.store.form_version {
                self.submission.awaiting_async_version = None;
            } else if !self.validation.has_pending_async() {
                self.submission.awaiting_async_version = None;
                if !self.store.has_parse_blockers() && !self.validation.errors.has_any_errors() {
                    effects.push_effect(FormEffect::SubmitReady {
                        form_version: self.store.form_version,
                    });
                }
                effects.dirty.mark_form_meta();
            }
        }

        effects
    }

    // -------------------------------------------------------------------------
    // Two-Phase Submission Lifecycle
    // -------------------------------------------------------------------------

    /// Requests form submission with [`SubmitIntent::Default`].
    ///
    /// Immediately returns `Err(SubmitBlocker::AlreadySubmitting)` without incrementing
    /// `submission_attempts` whenever `is_submitting == true`.
    pub fn request_submit(&mut self) -> Result<SubmitTransition<M, SubmitIntent>, SubmitBlocker>
    where
        M: Clone,
    {
        self.request_submit_with_intent(SubmitIntent::Default)
    }

    /// Requests form submission with a custom `intent`.
    ///
    /// Immediately returns `Err(SubmitBlocker::AlreadySubmitting)` without incrementing
    /// `submission_attempts` whenever `is_submitting == true`.
    pub fn request_submit_with_intent<Intent>(
        &mut self,
        intent: Intent,
    ) -> Result<SubmitTransition<M, Intent>, SubmitBlocker>
    where
        M: Clone,
    {
        if self.submission.is_submitting() {
            return Err(SubmitBlocker::AlreadySubmitting);
        }

        let mut effects = FormEffects::new();
        self.submission.submission_attempts =
            self.submission.submission_attempts.saturating_add(1);
        self.form_touched_on_submit = true;

        // Clear prior Submit and Server errors while preserving Manual errors.
        for target in self.validation.errors.clear_source_all(ErrorSource::Submit) {
            match target {
                ValidationTarget::Form => effects.dirty.mark_form_errors(),
                ValidationTarget::Field(fid) => {
                    effects.dirty.mark_field(fid, FieldDirtyFlags::ERRORS);
                }
            }
        }
        for target in self.validation.errors.clear_source_all(ErrorSource::Server) {
            match target {
                ValidationTarget::Form => effects.dirty.mark_form_errors(),
                ValidationTarget::Field(fid) => {
                    effects.dirty.mark_field(fid, FieldDirtyFlags::ERRORS);
                }
            }
        }

        // Touch all tracked & validated fields.
        let mut touch_ids: BTreeSet<FieldIdentity> =
            self.store.field_meta.keys().cloned().collect();
        for v in &self.validation.sync_field_validators {
            touch_ids.insert(v.target.clone());
        }
        for v in &self.validation.async_validators {
            if let ValidationTarget::Field(ref fid) = v.target {
                touch_ids.insert(fid.clone());
            }
        }
        for fid in &touch_ids {
            if self.store.mark_touched(fid) {
                effects.dirty.mark_field(fid.clone(), FieldDirtyFlags::META);
            }
        }

        let attempts = self.submission.submission_attempts;

        // Run all sync field validators (skipping parse-blocked fields).
        let sync_field_targets: Vec<FieldIdentity> = self
            .validation
            .sync_field_validators
            .iter()
            .map(|v| v.target.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        for fid in &sync_field_targets {
            self.validation.run_sync_field(
                fid,
                ValidationEvent::Submit,
                attempts,
                &self.store,
                &mut effects.dirty,
            );
        }

        // Run all sync form validators.
        self.validation.run_sync_forms(
            ValidationEvent::Submit,
            attempts,
            &self.store,
            &mut effects.dirty,
        );

        // Flush debounced async validators immediately (`debounce_ms = 0`).
        self.validation.schedule_async_matching(
            |_| true,
            ValidationEvent::Submit,
            attempts,
            Some(0),
            &mut self.store,
            &mut effects,
        );

        effects.dirty.mark_form_meta();

        let parse_blocked = self.store.parse_blocked_fields();
        let (form_error_count, field_error_count) =
            self.validation.errors.non_parse_error_counts();
        let mut blockers = Vec::new();
        if !parse_blocked.is_empty() {
            blockers.push(SubmitBlocker::ParseErrors {
                fields: parse_blocked,
            });
        }
        if form_error_count > 0 || field_error_count > 0 {
            blockers.push(SubmitBlocker::ValidationErrors {
                form_error_count,
                field_error_count,
            });
        }

        if !blockers.is_empty() {
            self.submission.cancel_awaiting_async();
            return Ok(SubmitTransition {
                decision: SubmitDecision::Blocked(blockers),
                effects,
            });
        }

        if self.validation.has_pending_async() {
            let pending_validators = self.validation.pending_async_validator_ids();
            let form_version = self.store.form_version;
            self.submission.awaiting_async_version = Some(form_version);
            return Ok(SubmitTransition {
                decision: SubmitDecision::AwaitingAsyncValidation {
                    pending_validators,
                    form_version,
                },
                effects,
            });
        }

        let snapshot = self.start_active_submission(intent);
        Ok(SubmitTransition {
            decision: SubmitDecision::Ready(snapshot),
            effects,
        })
    }

    /// Begins submission after [`FormEffect::SubmitReady`] (or when already validated) without
    /// incrementing `submission_attempts` again.
    ///
    /// Rejects immediately with `Err(SubmitBlocker::AlreadySubmitting)` when `is_submitting == true`.
    pub fn begin_submission_with_intent<Intent>(
        &mut self,
        intent: Intent,
    ) -> Result<SubmitTransition<M, Intent>, SubmitBlocker>
    where
        M: Clone,
    {
        if self.submission.is_submitting() {
            return Err(SubmitBlocker::AlreadySubmitting);
        }
        let mut effects = FormEffects::new();
        let parse_blocked = self.store.parse_blocked_fields();
        let (form_error_count, field_error_count) =
            self.validation.errors.non_parse_error_counts();
        let mut blockers = Vec::new();
        if !parse_blocked.is_empty() {
            blockers.push(SubmitBlocker::ParseErrors {
                fields: parse_blocked,
            });
        }
        if form_error_count > 0 || field_error_count > 0 {
            blockers.push(SubmitBlocker::ValidationErrors {
                form_error_count,
                field_error_count,
            });
        }
        if self.validation.has_pending_async() {
            blockers.push(SubmitBlocker::PendingAsyncValidation {
                validator_ids: self.validation.pending_async_validator_ids(),
            });
        }
        if !blockers.is_empty() {
            return Ok(SubmitTransition {
                decision: SubmitDecision::Blocked(blockers),
                effects,
            });
        }

        let snapshot = self.start_active_submission(intent);
        effects.dirty.mark_form_meta();
        Ok(SubmitTransition {
            decision: SubmitDecision::Ready(snapshot),
            effects,
        })
    }

    /// Completes an active submission using an empty external-path schema (external string paths
    /// fail closed to [`ValidationTarget::Form`]).
    ///
    /// Stale or mismatched [`SubmissionId`]s are complete no-ops returning an empty [`FormEffects`].
    pub fn finish_submission(
        &mut self,
        id: SubmissionId,
        outcome: SubmissionOutcome<E>,
    ) -> FormEffects {
        let empty = ExternalPathSchema::new();
        self.finish_submission_with_schema(id, outcome, &empty)
    }

    /// Completes an active submission, resolving `external_path_errors` against `schema` and the
    /// submission's run-start [`crate::CapturedCollectionAddressing`].
    ///
    /// Field-targeted rejection errors are dropped if the target field's version changed after the
    /// submission began (stale-version protection).
    pub fn finish_submission_with_schema(
        &mut self,
        id: SubmissionId,
        outcome: SubmissionOutcome<E>,
        schema: &ExternalPathSchema,
    ) -> FormEffects {
        let Some(active) = &self.submission.active else {
            return FormEffects::new();
        };
        if active.id != id {
            return FormEffects::new();
        }
        let active = self.submission.active.take().expect("checked above");
        let mut effects = FormEffects::new();
        effects.dirty.mark_form_meta();

        match outcome {
            SubmissionOutcome::Accepted => {
                self.submission.successful_submissions =
                    self.submission.successful_submissions.saturating_add(1);
            }
            SubmissionOutcome::Cancelled => {}
            SubmissionOutcome::Rejected { source, errors } => {
                let effective_source = match source {
                    ErrorSource::Server => ErrorSource::Server,
                    _ => ErrorSource::Submit,
                };
                for err in errors.form_errors {
                    self.validation
                        .errors
                        .push_error(ValidationTarget::Form, effective_source, err);
                    effects.dirty.mark_form_errors();
                }
                for (field_id, err) in errors.field_errors {
                    let submitted_ver = active
                        .submitted_field_versions
                        .get(&field_id)
                        .copied()
                        .unwrap_or(0);
                    if self.store.field_version(&field_id) != submitted_ver {
                        continue;
                    }
                    self.validation.errors.push_error(
                        ValidationTarget::Field(field_id.clone()),
                        effective_source,
                        err,
                    );
                    effects
                        .dirty
                        .mark_field(field_id, FieldDirtyFlags::ERRORS);
                }
                for (raw_path, err) in errors.external_path_errors {
                    let resolved_target = match parse_external_path_string(&raw_path) {
                        Some(owned_segs) => {
                            let borrowed: Vec<_> =
                                owned_segs.iter().map(|s| s.as_borrowed()).collect();
                            schema.resolve(&borrowed, &active.addressing).target
                        }
                        None => ValidationTarget::Form,
                    };
                    match resolved_target {
                        ValidationTarget::Form => {
                            self.validation.errors.push_error(
                                ValidationTarget::Form,
                                effective_source,
                                err,
                            );
                            effects.dirty.mark_form_errors();
                        }
                        ValidationTarget::Field(field_id) => {
                            let submitted_ver = active
                                .submitted_field_versions
                                .get(&field_id)
                                .copied()
                                .unwrap_or(0);
                            if self.store.field_version(&field_id) != submitted_ver {
                                continue;
                            }
                            self.validation.errors.push_error(
                                ValidationTarget::Field(field_id.clone()),
                                effective_source,
                                err,
                            );
                            effects
                                .dirty
                                .mark_field(field_id, FieldDirtyFlags::ERRORS);
                        }
                    }
                }
            }
        }

        effects
    }

    // -------------------------------------------------------------------------
    // Internal Pipeline Helpers
    // -------------------------------------------------------------------------

    fn start_active_submission<Intent>(&mut self, intent: Intent) -> SubmissionSnapshot<M, Intent>
    where
        M: Clone,
    {
        let submission_id = self.submission.allocate_id();
        let addressing = self.store.collections.capture_addressing();
        let submitted_field_versions = self.store.capture_field_versions();
        self.submission.awaiting_async_version = None;
        self.submission.active = Some(ActiveSubmission {
            id: submission_id,
            addressing: addressing.clone(),
            submitted_field_versions: submitted_field_versions.clone(),
        });
        SubmissionSnapshot {
            submission_id,
            form_version: self.store.form_version,
            intent,
            values: self.store.values.clone(),
            addressing,
            submitted_field_versions,
        }
    }

    fn commit_field_write(
        &mut self,
        target: &FieldIdentity,
        clear_raw_drafts: bool,
    ) -> FormEffects {
        let mut effects = FormEffects::new();
        self.store.bump_field_version(target);
        self.submission.cancel_awaiting_async();
        self.store.mark_touched(target);

        if clear_raw_drafts {
            let removed_drafts = self.store.clear_overlapping_raw_drafts(target);
            for d in removed_drafts {
                self.validation
                    .errors
                    .clear_target(&ValidationTarget::Field(d.clone()), Some(ErrorSource::Parse));
                effects
                    .dirty
                    .mark_field(d, FieldDirtyFlags::DRAFT | FieldDirtyFlags::ERRORS);
            }
        }

        // Source-aware auto-clearing: clear FieldSync, field-targeted FormSync/Submit/Server,
        // Parse on target, collapse FormSync status to Unknown, cancel stale FieldAsync/FormAsync.
        // Preserve ErrorSource::Manual!
        let target_key = ValidationTarget::Field(target.clone());
        let mut errors_cleared = false;
        for src in [
            ErrorSource::FieldSync,
            ErrorSource::FormSync,
            ErrorSource::Submit,
            ErrorSource::Server,
            ErrorSource::Parse,
        ] {
            errors_cleared |= self.validation.errors.clear_target(&target_key, Some(src));
        }
        self.validation.collapse_form_sync_status();
        self.validation.cancel_async_where(
            |v| match &v.target {
                ValidationTarget::Form => true,
                ValidationTarget::Field(fid) => target.relates_same_boundary(fid),
            },
            &mut self.store,
            &mut effects,
        );

        let mut flags = FieldDirtyFlags::VALUE | FieldDirtyFlags::META;
        if errors_cleared {
            flags |= FieldDirtyFlags::ERRORS;
        }
        effects.dirty.mark_field(target.clone(), flags);
        effects.dirty.mark_ancestors(target, FieldDirtyFlags::VALUE);
        effects.dirty.mark_form_meta();

        // Cycle-safe BFS linked-field propagation.
        let targets = self
            .validation
            .resolve_linked_targets(target, ValidationEvent::Change);
        let attempts = self.submission.submission_attempts;

        for tid in &targets {
            self.validation.run_sync_field(
                tid,
                ValidationEvent::Change,
                attempts,
                &self.store,
                &mut effects.dirty,
            );
        }
        self.validation.run_sync_forms(
            ValidationEvent::Change,
            attempts,
            &self.store,
            &mut effects.dirty,
        );

        let target_set: BTreeSet<FieldIdentity> = targets.into_iter().collect();
        self.validation.schedule_async_matching(
            |t| match t {
                ValidationTarget::Form => true,
                ValidationTarget::Field(fid) => target_set.contains(fid),
            },
            ValidationEvent::Change,
            attempts,
            None,
            &mut self.store,
            &mut effects,
        );

        effects
    }

    fn commit_parse_error(
        &mut self,
        target: &FieldIdentity,
        draft: RawDraftValue,
        error: E,
    ) -> FormEffects
    where
        E: Clone,
    {
        let mut effects = FormEffects::new();
        self.store.bump_field_version(target);
        self.submission.cancel_awaiting_async();
        self.store.mark_touched(target);

        self.store
            .raw_drafts
            .insert(target.clone(), RawDraftEntry::blocked(draft, error.clone()));

        let target_key = ValidationTarget::Field(target.clone());
        // Clear non-manual typed errors on target so the parse blocker is authoritative,
        // while preserving ErrorSource::Manual.
        for src in [
            ErrorSource::FieldSync,
            ErrorSource::FieldAsync,
            ErrorSource::FormSync,
            ErrorSource::Submit,
            ErrorSource::Server,
            ErrorSource::Parse,
        ] {
            self.validation.errors.clear_target(&target_key, Some(src));
        }
        self.validation
            .errors
            .push_error(target_key, ErrorSource::Parse, error);
        self.validation.collapse_form_sync_status();

        // Cancel pending async validators on target & form (typed validators on target are skipped).
        self.validation.cancel_async_where(
            |v| match &v.target {
                ValidationTarget::Form => true,
                ValidationTarget::Field(fid) => target.relates_same_boundary(fid),
            },
            &mut self.store,
            &mut effects,
        );

        effects.dirty.mark_field(
            target.clone(),
            FieldDirtyFlags::DRAFT | FieldDirtyFlags::ERRORS | FieldDirtyFlags::META,
        );
        effects.dirty.mark_form_meta();
        effects
    }

    fn commit_collection_structural_change(
        &mut self,
        col_id: &FieldIdentity,
        removed_subtrees: &[FieldIdentity],
    ) -> FormEffects {
        let mut effects = FormEffects::new();
        self.store.bump_field_version(col_id);
        self.submission.cancel_awaiting_async();
        self.store.mark_touched(col_id);

        for removed in removed_subtrees {
            self.store.prune_subtree(removed);
            self.validation.errors.prune_subtree(removed);
            self.validation.cancel_async_where(
                |v| match &v.target {
                    ValidationTarget::Field(fid) => removed.contains(fid),
                    ValidationTarget::Form => false,
                },
                &mut self.store,
                &mut effects,
            );
            effects
                .dirty
                .mark_subtree(removed.clone(), FieldDirtyFlags::ALL);
        }

        let col_target = ValidationTarget::Field(col_id.clone());
        for src in [
            ErrorSource::FieldSync,
            ErrorSource::FormSync,
            ErrorSource::Submit,
            ErrorSource::Server,
        ] {
            self.validation.errors.clear_target(&col_target, Some(src));
        }
        self.validation.collapse_form_sync_status();
        self.validation.cancel_async_where(
            |v| match &v.target {
                ValidationTarget::Form => true,
                ValidationTarget::Field(fid) => fid == col_id,
            },
            &mut self.store,
            &mut effects,
        );

        // Append/insert/move/swap mark Exact(col) + Ancestors(col) ONLY (never Subtree(col)).
        effects.dirty.mark_field(
            col_id.clone(),
            FieldDirtyFlags::STRUCTURE | FieldDirtyFlags::VALUE | FieldDirtyFlags::META,
        );
        effects.dirty.mark_ancestors(col_id, FieldDirtyFlags::VALUE);
        effects.dirty.mark_form_meta();

        let attempts = self.submission.submission_attempts;
        self.validation.run_sync_field(
            col_id,
            ValidationEvent::Change,
            attempts,
            &self.store,
            &mut effects.dirty,
        );
        self.validation.run_sync_forms(
            ValidationEvent::Change,
            attempts,
            &self.store,
            &mut effects.dirty,
        );
        self.validation.schedule_async_matching(
            |t| match t {
                ValidationTarget::Form => true,
                ValidationTarget::Field(fid) => fid == col_id,
            },
            ValidationEvent::Change,
            attempts,
            None,
            &mut self.store,
            &mut effects,
        );

        effects
    }
}

#[cfg(feature = "serde")]
impl<M, E> FormCore<M, E> {
    /// Captures a serializable [`crate::FormStateSnapshot`] preserving [`CollectionItemId`]s.
    pub fn snapshot(&self) -> crate::snapshot::FormStateSnapshot<M, E>
    where
        M: Clone,
        E: Clone,
    {
        let text_raw_drafts = self
            .store
            .raw_drafts
            .iter()
            .filter_map(|(id, entry)| {
                entry
                    .as_text()
                    .map(|text| (id.clone(), (String::from(text), entry.parse_error.clone())))
            })
            .collect();

        crate::snapshot::FormStateSnapshot {
            values: self.store.values.clone(),
            initial_values: self.store.initial_values.clone(),
            next_item_id: self.store.collections.next_item_id(),
            collections: self.store.collections.entries().clone(),
            field_meta: self.store.field_meta.clone(),
            text_raw_drafts,
            submission_attempts: self.submission.submission_attempts,
            successful_submissions: self.submission.successful_submissions,
        }
    }

    /// Constructs a fresh [`FormCore`] from a deserialized [`crate::FormStateSnapshot`],
    /// preserving all [`CollectionItemId`]s and `next_item_id` intact.
    pub fn from_snapshot(snapshot: crate::snapshot::FormStateSnapshot<M, E>) -> Self
    where
        E: Clone,
    {
        let mut core = Self::from_parts(snapshot.values, snapshot.initial_values);
        let _ = core
            .store
            .collections
            .restore_from_snapshot(snapshot.next_item_id, snapshot.collections);
        core.store.field_meta = snapshot.field_meta;
        for (id, (text, parse_error)) in snapshot.text_raw_drafts {
            if let Some(err) = parse_error.clone() {
                core.validation.errors.push_error(
                    ValidationTarget::Field(id.clone()),
                    ErrorSource::Parse,
                    err,
                );
            }
            core.store.raw_drafts.insert(
                id,
                RawDraftEntry {
                    draft: RawDraftValue::Text(text),
                    parse_error,
                },
            );
        }
        core.submission.submission_attempts = snapshot.submission_attempts;
        core.submission.successful_submissions = snapshot.successful_submissions;
        core.form_touched_on_submit = snapshot.submission_attempts > 0;
        core
    }

    /// Restores form state from a [`crate::FormStateSnapshot`], monotonically advancing
    /// `next_item_id` and ensuring previously retired [`CollectionItemId`]s are never reused.
    pub fn restore(&mut self, snapshot: crate::snapshot::FormStateSnapshot<M, E>) -> FormEffects
    where
        E: Clone,
    {
        let mut effects = FormEffects::new();
        self.validation
            .cancel_async_where(|_| true, &mut self.store, &mut effects);
        self.validation.errors.clear_all();
        self.validation.collapse_form_sync_status();
        self.submission.clear_lifecycle();

        self.store.values = snapshot.values;
        self.store.initial_values = snapshot.initial_values;
        let remap = self
            .store
            .collections
            .restore_from_snapshot(snapshot.next_item_id, snapshot.collections);

        let remap_identity = |id: FieldIdentity| -> FieldIdentity {
            if remap.is_empty() {
                id
            } else {
                id.remap_item_ids(|item_id| remap.get(&item_id).copied().unwrap_or(item_id))
            }
        };

        self.store.field_meta = snapshot
            .field_meta
            .into_iter()
            .map(|(id, meta)| (remap_identity(id), meta))
            .collect();

        self.store.raw_drafts.clear();
        for (id, (text, parse_error)) in snapshot.text_raw_drafts {
            let mapped_id = remap_identity(id);
            if let Some(err) = parse_error.clone() {
                self.validation.errors.push_error(
                    ValidationTarget::Field(mapped_id.clone()),
                    ErrorSource::Parse,
                    err,
                );
            }
            self.store.raw_drafts.insert(
                mapped_id,
                RawDraftEntry {
                    draft: RawDraftValue::Text(text),
                    parse_error,
                },
            );
        }

        self.submission.submission_attempts = snapshot.submission_attempts;
        self.submission.successful_submissions = snapshot.successful_submissions;
        self.form_touched_on_submit = snapshot.submission_attempts > 0;
        self.store.bump_form_version();

        effects.dirty.mark_all_fields();
        effects.dirty.mark_form_meta();
        effects.dirty.mark_form_errors();
        effects
    }
}
