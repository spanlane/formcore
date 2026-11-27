//! Validation triggers, `ValidationLogic`, cycle-safe linked fields, error sources, and async runs.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec::Vec;
use core::ops::{BitAnd, BitOr, BitOrAssign};

use crate::effects::{AsyncValidationToken, DirtySet, FieldDirtyFlags, FormEffect, FormEffects};
use crate::identity::FieldIdentity;
use crate::store::{CapturedCollectionAddressing, CollectionRegistry, FieldStore};

/// Opaque monotonic identifier for a registered validator.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ValidatorId(u64);

impl ValidatorId {
    /// Creates a [`ValidatorId`] from a raw `u64`.
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the raw numeric identifier.
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

/// Target of a validation diagnostic or async validation run.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ValidationTarget {
    /// Form-level diagnostic (root or fail-closed external diagnostic).
    Form,
    /// Field- or collection-item-level diagnostic.
    Field(FieldIdentity),
}

impl ValidationTarget {
    /// Returns `true` if this target is [`ValidationTarget::Form`].
    pub fn is_form(&self) -> bool {
        matches!(self, Self::Form)
    }

    /// Returns the inner [`FieldIdentity`] if this target is [`ValidationTarget::Field`].
    pub fn field_identity(&self) -> Option<&FieldIdentity> {
        match self {
            Self::Form => None,
            Self::Field(id) => Some(id),
        }
    }
}

/// Bitflags specifying which lifecycle events activate a validator.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ValidationTrigger(u8);

impl ValidationTrigger {
    /// Never runs automatically.
    pub const NONE: Self = Self(0);
    /// Runs during `validate_initialization`.
    pub const MOUNT: Self = Self(1 << 0);
    /// Runs on value changes.
    pub const CHANGE: Self = Self(1 << 1);
    /// Runs on field blur.
    pub const BLUR: Self = Self(1 << 2);
    /// Runs on form submit.
    pub const SUBMIT: Self = Self(1 << 3);
    /// Dynamic interactive triggers (`CHANGE | BLUR | SUBMIT`).
    pub const DYNAMIC: Self = Self(Self::CHANGE.0 | Self::BLUR.0 | Self::SUBMIT.0);
    /// All triggers (`MOUNT | CHANGE | BLUR | SUBMIT`).
    pub const ALL: Self = Self(Self::MOUNT.0 | Self::CHANGE.0 | Self::BLUR.0 | Self::SUBMIT.0);

    /// Returns `true` if no trigger bits are set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if all bits in `other` are set.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns `true` if any bit in `other` is set.
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

impl BitOr for ValidationTrigger {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for ValidationTrigger {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for ValidationTrigger {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

/// Concrete validation lifecycle event.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ValidationEvent {
    /// Initial mount / `validate_initialization`.
    Mount,
    /// Field or collection value change.
    Change,
    /// Field blur.
    Blur,
    /// Form submit attempt.
    Submit,
}

/// Revalidation policy trigger used by [`ValidationLogic::Revalidate`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RevalidateTrigger {
    /// Revalidate on every change (and blur/submit).
    Change,
    /// Revalidate on blur (and submit).
    Blur,
    /// Remain silent until submit.
    Submit,
}

/// Policy determining when registered validators run relative to submission attempts.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ValidationLogic {
    /// Dispatch per-validator [`ValidationTrigger`] bitflags (`Submit` runs `CHANGE | BLUR | SUBMIT`).
    #[default]
    Default,
    /// Gate `DYNAMIC` validators on `before_submit` while `submission_attempts == 0` and
    /// `after_submit` once `submission_attempts > 0` (always running on `Submit`).
    Revalidate {
        /// Trigger mode before the first submission attempt.
        before_submit: RevalidateTrigger,
        /// Trigger mode after the first submission attempt.
        after_submit: RevalidateTrigger,
    },
}

impl ValidationLogic {
    /// Evaluates whether a validator with `validator_triggers` should execute for `event`.
    pub fn should_run(
        self,
        validator_triggers: ValidationTrigger,
        event: ValidationEvent,
        submission_attempts: u64,
    ) -> bool {
        match self {
            Self::Default => match event {
                ValidationEvent::Mount => validator_triggers.contains(ValidationTrigger::MOUNT),
                ValidationEvent::Change => validator_triggers.contains(ValidationTrigger::CHANGE),
                ValidationEvent::Blur => validator_triggers.contains(ValidationTrigger::BLUR),
                ValidationEvent::Submit => validator_triggers.intersects(ValidationTrigger::DYNAMIC),
            },
            Self::Revalidate {
                before_submit,
                after_submit,
            } => match event {
                ValidationEvent::Mount => validator_triggers.contains(ValidationTrigger::MOUNT),
                ValidationEvent::Submit => validator_triggers.intersects(ValidationTrigger::DYNAMIC),
                ValidationEvent::Change | ValidationEvent::Blur => {
                    if !validator_triggers.intersects(ValidationTrigger::DYNAMIC) {
                        return false;
                    }
                    let mode = if submission_attempts == 0 {
                        before_submit
                    } else {
                        after_submit
                    };
                    match (mode, event) {
                        (RevalidateTrigger::Submit, _) => false,
                        (RevalidateTrigger::Blur, ValidationEvent::Blur) => true,
                        (RevalidateTrigger::Blur, ValidationEvent::Change) => false,
                        (RevalidateTrigger::Change, ValidationEvent::Change) => true,
                        (RevalidateTrigger::Change, ValidationEvent::Blur) => {
                            validator_triggers.contains(ValidationTrigger::BLUR)
                        }
                        (_, ValidationEvent::Mount | ValidationEvent::Submit) => unreachable!(),
                    }
                }
            },
        }
    }
}

/// Bounds for cycle-safe BFS linked-field propagation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LinkPropagationLimits {
    /// Maximum BFS hop depth from the originating field.
    pub max_hops: usize,
    /// Maximum number of distinct visited field identities per event.
    pub max_visited: usize,
}

impl Default for LinkPropagationLimits {
    fn default() -> Self {
        Self {
            max_hops: 16,
            max_visited: 128,
        }
    }
}

/// Sibling-relative link rule inside a collection item boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SiblingLinkRule {
    /// Optional collection prefix before the enclosing `IdentitySegment::Item(_)`.
    pub scope_prefix: Option<FieldIdentity>,
    /// Relative path inside the item that triggers revalidation when changed/blurred.
    pub listen_to_rel: FieldIdentity,
    /// Relative path inside the same item to revalidate.
    pub dependent_rel: FieldIdentity,
}

/// Provenance of every validation, parse, submit, server, or manual error.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ErrorSource {
    /// Synchronous field validator error.
    FieldSync,
    /// Asynchronous field validator error.
    FieldAsync,
    /// Synchronous form-level validator error (e.g., cross-field or `garde`).
    FormSync,
    /// Asynchronous form-level validator error.
    FormAsync,
    /// Raw input draft parse blocker error.
    Parse,
    /// Client-side submission handler rejection.
    Submit,
    /// Server-side validation rejection.
    Server,
    /// Imperative error set via `set_error` (preserved across automatic clears).
    Manual,
}

/// One error entry paired with its target and [`ErrorSource`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormError<E> {
    /// Where the error is attached.
    pub target: ValidationTarget,
    /// Which subsystem produced the error.
    pub source: ErrorSource,
    /// The error payload.
    pub error: E,
}

/// Storage for errors segmented by `(ValidationTarget, ErrorSource, Option<ValidatorId>)`.
#[derive(Clone, Debug)]
pub struct ErrorMap<E> {
    entries: BTreeMap<(ValidationTarget, ErrorSource, Option<ValidatorId>), Vec<E>>,
}

impl<E> Default for ErrorMap<E> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }
}

impl<E> ErrorMap<E> {
    /// Creates an empty [`ErrorMap`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces errors for `(target, source, validator_id)`, returning `true` if storage changed.
    pub fn set_slot(
        &mut self,
        target: ValidationTarget,
        source: ErrorSource,
        validator_id: Option<ValidatorId>,
        errors: Vec<E>,
    ) -> bool {
        let key = (target, source, validator_id);
        if errors.is_empty() {
            self.entries.remove(&key).is_some()
        } else {
            self.entries.insert(key, errors);
            true
        }
    }

    /// Appends one error to `(target, source, None)`.
    pub fn push_error(&mut self, target: ValidationTarget, source: ErrorSource, error: E) {
        self.entries
            .entry((target, source, None))
            .or_default()
            .push(error);
    }

    /// Clears all errors for `target` matching `source` (or all sources if `source.is_none()`).
    /// Returns `true` if any error was removed.
    pub fn clear_target(&mut self, target: &ValidationTarget, source: Option<ErrorSource>) -> bool {
        let keys: Vec<_> = self
            .entries
            .keys()
            .filter(|(t, s, _)| t == target && source.is_none_or(|wanted| *s == wanted))
            .cloned()
            .collect();
        let removed = !keys.is_empty();
        for key in keys {
            self.entries.remove(&key);
        }
        removed
    }

    /// Clears all errors produced by a specific `validator_id`, returning affected targets.
    pub fn clear_validator(&mut self, validator_id: ValidatorId) -> Vec<ValidationTarget> {
        let keys: Vec<_> = self
            .entries
            .keys()
            .filter(|(_, _, vid)| *vid == Some(validator_id))
            .cloned()
            .collect();
        let mut affected = Vec::new();
        for key in keys {
            self.entries.remove(&key);
            if !affected.contains(&key.0) {
                affected.push(key.0);
            }
        }
        affected
    }

    /// Clears all errors matching `source` across all targets, returning affected targets.
    pub fn clear_source_all(&mut self, source: ErrorSource) -> Vec<ValidationTarget> {
        let keys: Vec<_> = self
            .entries
            .keys()
            .filter(|(_, s, _)| *s == source)
            .cloned()
            .collect();
        let mut affected = Vec::new();
        for key in keys {
            self.entries.remove(&key);
            if !affected.contains(&key.0) {
                affected.push(key.0);
            }
        }
        affected
    }

    /// Clears errors for all field targets inside `container`'s subtree (including `Manual` on
    /// removed collection items), returning removed field identities.
    pub fn prune_subtree(&mut self, container: &FieldIdentity) -> Vec<FieldIdentity> {
        let keys: Vec<_> = self
            .entries
            .keys()
            .filter(|(t, _, _)| match t {
                ValidationTarget::Field(id) => container.contains(id),
                ValidationTarget::Form => false,
            })
            .cloned()
            .collect();
        let mut removed = Vec::new();
        for key in keys {
            self.entries.remove(&key);
            if let ValidationTarget::Field(id) = key.0
                && !removed.contains(&id)
            {
                removed.push(id);
            }
        }
        removed
    }

    /// Clears all errors (e.g., on `reset` or `reinitialize`).
    pub fn clear_all(&mut self) {
        self.entries.clear();
    }

    /// Returns `true` if `target` has any error from `source`.
    pub fn has_error_from(&self, target: &ValidationTarget, source: ErrorSource) -> bool {
        self.entries
            .iter()
            .any(|((t, s, _), errs)| t == target && *s == source && !errs.is_empty())
    }

    /// Returns `true` if `target` has any synchronous validation error (`FieldSync` or `FormSync`).
    pub fn has_sync_error(&self, target: &ValidationTarget) -> bool {
        self.entries.iter().any(|((t, s, _), errs)| {
            t == target
                && matches!(s, ErrorSource::FieldSync | ErrorSource::FormSync)
                && !errs.is_empty()
        })
    }

    /// Returns `true` if any target (form or field) has a synchronous validation error
    /// (`FieldSync` or `FormSync`).
    pub fn has_any_sync_error(&self) -> bool {
        self.entries.iter().any(|((_, s, _), errs)| {
            matches!(s, ErrorSource::FieldSync | ErrorSource::FormSync) && !errs.is_empty()
        })
    }

    /// Returns `true` if any error exists anywhere in the form.
    pub fn has_any_errors(&self) -> bool {
        self.entries.values().any(|errs| !errs.is_empty())
    }

    /// Counts `(form_error_count, field_error_count)` excluding `ErrorSource::Parse`.
    pub fn non_parse_error_counts(&self) -> (usize, usize) {
        let mut form_count = 0usize;
        let mut field_count = 0usize;
        for ((target, source, _), errs) in &self.entries {
            if *source == ErrorSource::Parse {
                continue;
            }
            match target {
                ValidationTarget::Form => form_count += errs.len(),
                ValidationTarget::Field(_) => field_count += errs.len(),
            }
        }
        (form_count, field_count)
    }

    /// Returns all errors attached to `target`.
    pub fn errors_for(&self, target: &ValidationTarget) -> Vec<&E> {
        let mut out = Vec::new();
        for ((t, _, _), errs) in &self.entries {
            if t == target {
                out.extend(errs.iter());
            }
        }
        out
    }

    /// Returns all errors attached to `target` from a specific `source`.
    pub fn errors_for_source(&self, target: &ValidationTarget, source: ErrorSource) -> Vec<&E> {
        let mut out = Vec::new();
        for ((t, s, _), errs) in &self.entries {
            if t == target && *s == source {
                out.extend(errs.iter());
            }
        }
        out
    }

    /// Returns all errors across the entire form in deterministic target/source order.
    pub fn all_errors(&self) -> Vec<FormError<&E>> {
        let mut out = Vec::new();
        for ((target, source, _), errs) in &self.entries {
            for err in errs {
                out.push(FormError {
                    target: target.clone(),
                    source: *source,
                    error: err,
                });
            }
        }
        out
    }
}

/// Read-only context passed to synchronous form-level validators.
pub struct FormValidatorContext<'a, M> {
    form: &'a M,
    collections: &'a CollectionRegistry,
    event: ValidationEvent,
    submission_attempts: u64,
}

impl<'a, M> FormValidatorContext<'a, M> {
    pub(crate) fn new(
        form: &'a M,
        collections: &'a CollectionRegistry,
        event: ValidationEvent,
        submission_attempts: u64,
    ) -> Self {
        Self {
            form,
            collections,
            event,
            submission_attempts,
        }
    }

    /// Returns the current model snapshot being validated.
    pub fn form(&self) -> &'a M {
        self.form
    }

    /// Returns the live [`CollectionRegistry`] for resolving collection item IDs.
    pub fn collections(&self) -> &'a CollectionRegistry {
        self.collections
    }

    /// Returns the [`ValidationEvent`] that triggered this validation run.
    pub fn event(&self) -> ValidationEvent {
        self.event
    }

    /// Returns the current submission attempt counter.
    pub fn submission_attempts(&self) -> u64 {
        self.submission_attempts
    }
}

/// Information returned to the host when [`crate::FormCore::begin_async_validation`] accepts a token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AsyncValidationStart {
    /// The accepted token (pass back to `complete_async_validation`).
    pub token: AsyncValidationToken,
    /// Target validated by this async run.
    pub target: ValidationTarget,
    /// Run-start snapshot of all collection item IDs across all nesting depths.
    pub addressing: CapturedCollectionAddressing,
}

/// Status of one registered synchronous form validator (used for `ADR-0036` collapse to `Unknown`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormValidatorStatus {
    /// Not yet evaluated or invalidated by a subsequent field mutation.
    Unknown,
    /// Last evaluation produced zero diagnostics.
    Valid,
    /// Last evaluation produced one or more diagnostics.
    Invalid,
}

pub(crate) struct SyncFieldValidator<M, E> {
    pub id: ValidatorId,
    pub target: FieldIdentity,
    pub triggers: ValidationTrigger,
    pub run: Box<dyn Fn(&M, &CollectionRegistry) -> Vec<E>>,
}

pub(crate) struct SyncFormValidator<M, E> {
    pub id: ValidatorId,
    pub triggers: ValidationTrigger,
    pub status: FormValidatorStatus,
    pub run: Box<dyn Fn(&FormValidatorContext<'_, M>) -> Vec<(ValidationTarget, E)>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AsyncRunState {
    Idle,
    Scheduled {
        token: AsyncValidationToken,
        debounce_ms: u32,
    },
    Running {
        token: AsyncValidationToken,
    },
}

pub(crate) struct AsyncValidatorEntry {
    pub id: ValidatorId,
    pub target: ValidationTarget,
    pub triggers: ValidationTrigger,
    pub debounce_ms: u32,
    pub async_always: bool,
    pub state: AsyncRunState,
    pub captured_addressing: Option<CapturedCollectionAddressing>,
}

impl AsyncValidatorEntry {
    pub fn active_token(&self) -> Option<AsyncValidationToken> {
        match self.state {
            AsyncRunState::Idle => None,
            AsyncRunState::Scheduled { token, .. } | AsyncRunState::Running { token } => {
                Some(token)
            }
        }
    }

    pub fn is_pending(&self) -> bool {
        !matches!(self.state, AsyncRunState::Idle)
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state, AsyncRunState::Running { .. })
    }
}

/// Internal validation engine holding validators, link graphs, errors, and async run states.
pub(crate) struct ValidationEngine<M, E> {
    pub logic: ValidationLogic,
    pub link_limits: LinkPropagationLimits,
    next_validator_id: u64,
    next_async_run_id: u64,
    pub sync_field_validators: Vec<SyncFieldValidator<M, E>>,
    pub sync_form_validators: Vec<SyncFormValidator<M, E>>,
    pub async_validators: Vec<AsyncValidatorEntry>,
    pub change_links: BTreeMap<FieldIdentity, Vec<FieldIdentity>>,
    pub blur_links: BTreeMap<FieldIdentity, Vec<FieldIdentity>>,
    pub change_sibling_links: Vec<SiblingLinkRule>,
    pub blur_sibling_links: Vec<SiblingLinkRule>,
    pub errors: ErrorMap<E>,
}

impl<M, E> Default for ValidationEngine<M, E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M, E> ValidationEngine<M, E> {
    pub fn new() -> Self {
        Self {
            logic: ValidationLogic::Default,
            link_limits: LinkPropagationLimits::default(),
            next_validator_id: 1,
            next_async_run_id: 1,
            sync_field_validators: Vec::new(),
            sync_form_validators: Vec::new(),
            async_validators: Vec::new(),
            change_links: BTreeMap::new(),
            blur_links: BTreeMap::new(),
            change_sibling_links: Vec::new(),
            blur_sibling_links: Vec::new(),
            errors: ErrorMap::new(),
        }
    }

    pub fn allocate_validator_id(&mut self) -> ValidatorId {
        let id = ValidatorId::new(self.next_validator_id);
        self.next_validator_id = self.next_validator_id.saturating_add(1);
        id
    }

    pub fn allocate_run_id(&mut self) -> u64 {
        let id = self.next_async_run_id;
        self.next_async_run_id = self.next_async_run_id.saturating_add(1);
        id
    }

    pub fn add_change_link(&mut self, dependent: FieldIdentity, listen_to: FieldIdentity) {
        let list = self.change_links.entry(listen_to).or_default();
        if !list.contains(&dependent) {
            list.push(dependent);
        }
    }

    pub fn add_blur_link(&mut self, dependent: FieldIdentity, listen_to: FieldIdentity) {
        let list = self.blur_links.entry(listen_to).or_default();
        if !list.contains(&dependent) {
            list.push(dependent);
        }
    }

    pub fn add_change_sibling_link(&mut self, rule: SiblingLinkRule) {
        if !self.change_sibling_links.contains(&rule) {
            self.change_sibling_links.push(rule);
        }
    }

    pub fn add_blur_sibling_link(&mut self, rule: SiblingLinkRule) {
        if !self.blur_sibling_links.contains(&rule) {
            self.blur_sibling_links.push(rule);
        }
    }

    /// Computes the cycle-safe BFS propagation closure starting from `origin` (inclusive).
    ///
    /// Returns targets in deterministic BFS order; each [`FieldIdentity`] appears at most once.
    pub fn resolve_linked_targets(
        &self,
        origin: &FieldIdentity,
        event: ValidationEvent,
    ) -> Vec<FieldIdentity> {
        let (abs_map, sibling_rules) = match event {
            ValidationEvent::Change => (&self.change_links, &self.change_sibling_links),
            ValidationEvent::Blur => (&self.blur_links, &self.blur_sibling_links),
            ValidationEvent::Mount | ValidationEvent::Submit => {
                return alloc::vec![origin.clone()];
            }
        };

        let mut visited = BTreeSet::new();
        let mut order = Vec::new();
        let mut queue = VecDeque::new();

        visited.insert(origin.clone());
        order.push(origin.clone());
        queue.push_back((origin.clone(), 0usize));

        while let Some((current, hop)) = queue.pop_front() {
            if hop >= self.link_limits.max_hops || visited.len() >= self.link_limits.max_visited {
                continue;
            }

            let mut neighbors = Vec::new();
            if let Some(deps) = abs_map.get(&current) {
                neighbors.extend(deps.iter().cloned());
            }

            if let Some((item_prefix, suffix_start)) = current.last_item_boundary() {
                let suffix = &current.as_segments()[suffix_start..];
                let container_prefix = item_prefix.parent();
                for rule in sibling_rules {
                    if rule.listen_to_rel.as_segments() != suffix {
                        continue;
                    }
                    if let Some(required_scope) = &rule.scope_prefix {
                        let matches_scope = container_prefix
                            .as_ref()
                            .is_some_and(|c| c == required_scope || required_scope.contains(c));
                        if !matches_scope {
                            continue;
                        }
                    }
                    neighbors.push(item_prefix.join(&rule.dependent_rel));
                }
            }

            for dep in neighbors {
                if visited.len() >= self.link_limits.max_visited {
                    break;
                }
                if visited.insert(dep.clone()) {
                    order.push(dep.clone());
                    queue.push_back((dep, hop + 1));
                }
            }
        }

        order
    }

    /// Cancels any active async validator matching `predicate`, emitting `CancelAsyncValidation`.
    pub fn cancel_async_where(
        &mut self,
        mut predicate: impl FnMut(&AsyncValidatorEntry) -> bool,
        store: &mut FieldStore<M, E>,
        out: &mut FormEffects,
    ) {
        let mut refresh_targets = Vec::new();
        for entry in &mut self.async_validators {
            if !predicate(entry) {
                continue;
            }
            if let Some(token) = entry.active_token() {
                let was_running = entry.is_running();
                entry.state = AsyncRunState::Idle;
                entry.captured_addressing = None;
                out.push_effect(FormEffect::CancelAsyncValidation { token });
                if was_running {
                    refresh_targets.push(entry.target.clone());
                }
            }
        }
        for target in &refresh_targets {
            self.refresh_validating_flag(target, store, &mut out.dirty);
        }
    }

    /// Recomputes `FieldMeta::is_validating` (or `form_meta`) for `target`.
    pub fn refresh_validating_flag(
        &self,
        target: &ValidationTarget,
        store: &mut FieldStore<M, E>,
        dirty: &mut DirtySet,
    ) {
        match target {
            ValidationTarget::Form => {
                dirty.mark_form_meta();
            }
            ValidationTarget::Field(id) => {
                let running = self
                    .async_validators
                    .iter()
                    .any(|v| v.target == ValidationTarget::Field(id.clone()) && v.is_running());
                let meta = store.field_meta.entry(id.clone()).or_default();
                if meta.is_validating != running {
                    meta.is_validating = running;
                    dirty.mark_field(id.clone(), FieldDirtyFlags::META);
                    dirty.mark_form_meta();
                }
            }
        }
    }

    /// Returns `true` if any async validator is currently scheduled or running.
    pub fn has_pending_async(&self) -> bool {
        self.async_validators
            .iter()
            .any(AsyncValidatorEntry::is_pending)
    }

    /// Returns `true` if any async validator is actively running (past debounce).
    pub fn is_any_validating(&self) -> bool {
        self.async_validators
            .iter()
            .any(AsyncValidatorEntry::is_running)
    }

    /// Returns IDs of all currently pending (scheduled or running) async validators.
    pub fn pending_async_validator_ids(&self) -> Vec<ValidatorId> {
        self.async_validators
            .iter()
            .filter(|v| v.is_pending())
            .map(|v| v.id)
            .collect()
    }

    /// Collapses all registered sync form validators' status to `Unknown`.
    pub fn collapse_form_sync_status(&mut self) {
        for v in &mut self.sync_form_validators {
            v.status = FormValidatorStatus::Unknown;
        }
    }

    /// Returns `true` if any registered sync field or form validator has errors on `target`.
    pub fn target_has_sync_error(&self, target: &ValidationTarget) -> bool {
        self.errors.has_sync_error(target)
    }

    /// Executes sync validators for `field_id` if allowed by `ValidationLogic` and not parse-blocked.
    pub fn run_sync_field(
        &mut self,
        field_id: &FieldIdentity,
        event: ValidationEvent,
        submission_attempts: u64,
        store: &FieldStore<M, E>,
        dirty: &mut DirtySet,
    ) {
        if store.has_parse_blocker(field_id) {
            return;
        }
        let target = ValidationTarget::Field(field_id.clone());
        let logic = self.logic;
        for validator in &self.sync_field_validators {
            if &validator.target != field_id {
                continue;
            }
            if !logic.should_run(validator.triggers, event, submission_attempts) {
                continue;
            }
            let errs = (validator.run)(&store.values, &store.collections);
            let changed = self.errors.set_slot(
                target.clone(),
                ErrorSource::FieldSync,
                Some(validator.id),
                errs,
            );
            if changed {
                dirty.mark_field(field_id.clone(), FieldDirtyFlags::ERRORS);
                dirty.mark_form_meta();
            }
        }
    }

    /// Executes matching sync form validators and updates their diagnostics under `ErrorSource::FormSync`.
    pub fn run_sync_forms(
        &mut self,
        event: ValidationEvent,
        submission_attempts: u64,
        store: &FieldStore<M, E>,
        dirty: &mut DirtySet,
    ) {
        let logic = self.logic;
        let ctx = FormValidatorContext::new(
            &store.values,
            &store.collections,
            event,
            submission_attempts,
        );
        for validator in &mut self.sync_form_validators {
            if !logic.should_run(validator.triggers, event, submission_attempts) {
                continue;
            }
            let prev_targets = self.errors.clear_validator(validator.id);
            for prev in prev_targets {
                match prev {
                    ValidationTarget::Form => dirty.mark_form_errors(),
                    ValidationTarget::Field(id) => dirty.mark_field(id, FieldDirtyFlags::ERRORS),
                }
            }

            let raw_diagnostics = (validator.run)(&ctx);
            let mut grouped: BTreeMap<ValidationTarget, Vec<E>> = BTreeMap::new();
            let mut count = 0usize;
            for (target, err) in raw_diagnostics {
                // Skip field-targeted diagnostics on parse-blocked fields so typed validation
                // does not pile onto an unparseable raw draft.
                if let ValidationTarget::Field(ref fid) = target
                    && store.has_parse_blocker(fid)
                {
                    continue;
                }
                count += 1;
                grouped.entry(target).or_default().push(err);
            }
            validator.status = if count == 0 {
                FormValidatorStatus::Valid
            } else {
                FormValidatorStatus::Invalid
            };
            for (target, errs) in grouped {
                let changed = self.errors.set_slot(
                    target.clone(),
                    ErrorSource::FormSync,
                    Some(validator.id),
                    errs,
                );
                if changed {
                    match target {
                        ValidationTarget::Form => dirty.mark_form_errors(),
                        ValidationTarget::Field(id) => {
                            dirty.mark_field(id, FieldDirtyFlags::ERRORS)
                        }
                    }
                }
            }
            dirty.mark_form_meta();
        }
    }

    /// Schedules or short-circuits async validators matching `target_filter` and `event`.
    ///
    /// If `override_debounce` is `Some(ms)` (e.g., `Some(0)` during submit flush), that delay is used.
    pub fn schedule_async_matching(
        &mut self,
        mut target_filter: impl FnMut(&ValidationTarget) -> bool,
        event: ValidationEvent,
        submission_attempts: u64,
        override_debounce: Option<u32>,
        store: &mut FieldStore<M, E>,
        out: &mut FormEffects,
    ) {
        let logic = self.logic;
        let form_version = store.form_version;

        // Collect indices first to avoid overlapping borrows when allocating run IDs.
        let mut indices = Vec::new();
        for (idx, entry) in self.async_validators.iter().enumerate() {
            if !target_filter(&entry.target) {
                continue;
            }
            if !logic.should_run(entry.triggers, event, submission_attempts) {
                continue;
            }
            indices.push(idx);
        }

        for idx in indices {
            let target = self.async_validators[idx].target.clone();
            let async_always = self.async_validators[idx].async_always;
            let is_parse_blocked = match &target {
                ValidationTarget::Field(fid) => store.has_parse_blocker(fid),
                ValidationTarget::Form => store.has_parse_blockers(),
            };
            let has_sync_failure = match &target {
                ValidationTarget::Field(_) => self.target_has_sync_error(&target),
                ValidationTarget::Form => self.errors.has_any_sync_error(),
            };

            if is_parse_blocked || (has_sync_failure && !async_always) {
                // Short-circuit: cancel any active run and skip scheduling.
                if let Some(old_token) = self.async_validators[idx].active_token() {
                    let was_running = self.async_validators[idx].is_running();
                    self.async_validators[idx].state = AsyncRunState::Idle;
                    self.async_validators[idx].captured_addressing = None;
                    out.push_effect(FormEffect::CancelAsyncValidation { token: old_token });
                    if was_running {
                        self.refresh_validating_flag(&target, store, &mut out.dirty);
                    }
                }
                continue;
            }

            // If flushing on submit and the validator is already running for the current form
            // version, keep awaiting that in-flight run rather than cancelling it.
            if override_debounce == Some(0)
                && let AsyncRunState::Running { token } = self.async_validators[idx].state
                && token.form_version == form_version
            {
                continue;
            }

            // Cancel previous scheduled/in-flight run for this validator.
            if let Some(old_token) = self.async_validators[idx].active_token() {
                let was_running = self.async_validators[idx].is_running();
                self.async_validators[idx].state = AsyncRunState::Idle;
                self.async_validators[idx].captured_addressing = None;
                out.push_effect(FormEffect::CancelAsyncValidation { token: old_token });
                if was_running {
                    self.refresh_validating_flag(&target, store, &mut out.dirty);
                }
            }

            let run_id = self.allocate_run_id();
            let entry = &mut self.async_validators[idx];
            let token = AsyncValidationToken {
                validator_id: entry.id,
                run_id,
                form_version,
            };
            let debounce_ms = override_debounce.unwrap_or(entry.debounce_ms);
            entry.state = AsyncRunState::Scheduled { token, debounce_ms };
            entry.captured_addressing = None;
            out.push_effect(FormEffect::ScheduleAsyncValidation {
                token,
                target,
                debounce_ms,
            });
            out.dirty.mark_form_meta();
        }
    }

    /// Transitions a scheduled async run to `Running` and captures run-start collection addressing.
    pub fn begin_async(
        &mut self,
        token: AsyncValidationToken,
        store: &mut FieldStore<M, E>,
    ) -> Option<(AsyncValidationStart, FormEffects)> {
        let idx = self
            .async_validators
            .iter()
            .position(|v| v.id == token.validator_id)?;
        let matches = matches!(
            self.async_validators[idx].state,
            AsyncRunState::Scheduled { token: t, .. } if t == token
        );
        if !matches {
            return None;
        }
        let addressing = store.collections.capture_addressing();
        let target = self.async_validators[idx].target.clone();
        self.async_validators[idx].state = AsyncRunState::Running { token };
        self.async_validators[idx].captured_addressing = Some(addressing.clone());

        let mut effects = FormEffects::new();
        self.refresh_validating_flag(&target, store, &mut effects.dirty);
        effects.dirty.mark_form_meta();

        Some((
            AsyncValidationStart {
                token,
                target,
                addressing,
            },
            effects,
        ))
    }

    /// Completes an active async run, applying its diagnostics if `token` is still current.
    ///
    /// Returns `Some(FormEffects)` if the token was current and accepted, or `None` if stale.
    pub fn complete_async(
        &mut self,
        token: AsyncValidationToken,
        diagnostics: Vec<(ValidationTarget, E)>,
        store: &mut FieldStore<M, E>,
    ) -> Option<FormEffects> {
        let idx = self
            .async_validators
            .iter()
            .position(|v| v.id == token.validator_id)?;
        let active = self.async_validators[idx].active_token()?;
        if active != token {
            return None;
        }

        let validator_id = self.async_validators[idx].id;
        let validator_target = self.async_validators[idx].target.clone();
        let source = match validator_target {
            ValidationTarget::Form => ErrorSource::FormAsync,
            ValidationTarget::Field(_) => ErrorSource::FieldAsync,
        };

        self.async_validators[idx].state = AsyncRunState::Idle;
        self.async_validators[idx].captured_addressing = None;

        let mut effects = FormEffects::new();

        // Clear prior errors from this validator.
        let prev_targets = self.errors.clear_validator(validator_id);
        for prev in prev_targets {
            match prev {
                ValidationTarget::Form => effects.dirty.mark_form_errors(),
                ValidationTarget::Field(id) => {
                    effects.dirty.mark_field(id, FieldDirtyFlags::ERRORS)
                }
            }
        }

        // Apply new errors grouped by target.
        let mut grouped: BTreeMap<ValidationTarget, Vec<E>> = BTreeMap::new();
        for (target, err) in diagnostics {
            grouped.entry(target).or_default().push(err);
        }
        for (target, errs) in grouped {
            let changed = self
                .errors
                .set_slot(target.clone(), source, Some(validator_id), errs);
            if changed {
                match target {
                    ValidationTarget::Form => effects.dirty.mark_form_errors(),
                    ValidationTarget::Field(id) => {
                        effects.dirty.mark_field(id, FieldDirtyFlags::ERRORS)
                    }
                }
            }
        }

        self.refresh_validating_flag(&validator_target, store, &mut effects.dirty);
        effects.dirty.mark_form_meta();
        Some(effects)
    }
}
