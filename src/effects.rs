//! Host-neutral effects and fine-grained dirty tracking emitted by [`crate::FormCore`].

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::ops::{BitAnd, BitOr, BitOrAssign};

use crate::identity::FieldIdentity;
use crate::validation::{ValidationTarget, ValidatorId};

/// Monotonic token uniquely identifying one scheduled async validation run.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AsyncValidationToken {
    /// The registered async validator ID.
    pub validator_id: ValidatorId,
    /// Monotonic run identifier scoped to this validator/form.
    pub run_id: u64,
    /// Form version captured when the async run was scheduled.
    pub form_version: u64,
}

/// Host-neutral side effect emitted by mutating [`crate::FormCore`] operations.
///
/// `formcore` never spawns tasks or sleeps; hosts (e.g., `formoxus` or `triui`) interpret
/// these effects using their own scheduling mechanism.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FormEffect {
    /// Schedule (or reschedule) an async validation run after `debounce_ms`.
    ScheduleAsyncValidation {
        /// Unique token for starting and completing the run.
        token: AsyncValidationToken,
        /// The target validated by this run.
        target: ValidationTarget,
        /// Debounce delay in milliseconds (`0` for immediate execution / submit flush).
        debounce_ms: u32,
    },
    /// Cancel a previously scheduled or in-flight async validation run.
    CancelAsyncValidation {
        /// Token of the run to cancel.
        token: AsyncValidationToken,
    },
    /// All pending async validations awaited by `request_submit` finished cleanly and the form
    /// is now ready to begin submission for `form_version`.
    SubmitReady {
        /// Form version that became ready to submit.
        form_version: u64,
    },
}

/// Bitflags describing which aspects of a field changed.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FieldDirtyFlags(u8);

impl FieldDirtyFlags {
    /// No aspects changed.
    pub const NONE: Self = Self(0);
    /// The typed field value changed.
    pub const VALUE: Self = Self(1 << 0);
    /// The raw input draft changed.
    pub const DRAFT: Self = Self(1 << 1);
    /// The field's error list changed.
    pub const ERRORS: Self = Self(1 << 2);
    /// Field metadata (`is_touched`, `is_blurred`, `is_validating`, `version`) changed.
    pub const META: Self = Self(1 << 3);
    /// Collection structure (length, item order, membership) changed.
    pub const STRUCTURE: Self = Self(1 << 4);
    /// All flags combined.
    pub const ALL: Self = Self(
        Self::VALUE.0 | Self::DRAFT.0 | Self::ERRORS.0 | Self::META.0 | Self::STRUCTURE.0,
    );

    /// Returns `true` when no flags are set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if all bits in `other` are set in `self`.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns `true` if any bit in `other` is set in `self`.
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    /// Inserts all bits from `other` into `self`.
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Returns the raw bitmask.
    pub const fn bits(self) -> u8 {
        self.0
    }
}

impl BitOr for FieldDirtyFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for FieldDirtyFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for FieldDirtyFlags {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

/// Fine-grained invalidation summary describing exactly which subscribers must update.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DirtySet {
    /// Form-level metadata (`is_dirty`, `is_touched`, `is_submitting`, `submission_attempts`,
    /// `can_submit`, `is_validating`) changed.
    pub form_meta: bool,
    /// Form-level errors changed.
    pub form_errors: bool,
    /// Broad invalidation (e.g., `reset`, `reinitialize`, `restore`) affecting all fields.
    pub all_fields: bool,
    /// Exact field identities invalidated with their changed aspect flags.
    pub fields: BTreeMap<FieldIdentity, FieldDirtyFlags>,
    /// Container subtrees invalidated (e.g., removed collection item subtrees).
    pub subtrees: Vec<(FieldIdentity, FieldDirtyFlags)>,
}

impl DirtySet {
    /// Creates an empty [`DirtySet`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if nothing was invalidated.
    pub fn is_empty(&self) -> bool {
        !self.form_meta
            && !self.form_errors
            && !self.all_fields
            && self.fields.is_empty()
            && self.subtrees.is_empty()
    }

    /// Marks form-level metadata dirty.
    pub fn mark_form_meta(&mut self) {
        self.form_meta = true;
    }

    /// Marks form-level errors dirty.
    pub fn mark_form_errors(&mut self) {
        self.form_errors = true;
    }

    /// Marks all fields dirty.
    pub fn mark_all_fields(&mut self) {
        self.all_fields = true;
    }

    /// Marks an exact [`FieldIdentity`] dirty with `flags`.
    pub fn mark_field(&mut self, id: FieldIdentity, flags: FieldDirtyFlags) {
        if flags.is_empty() {
            return;
        }
        self.fields
            .entry(id)
            .and_modify(|existing| existing.insert(flags))
            .or_insert(flags);
    }

    /// Marks all strict ancestor prefixes of `id` dirty with `flags`.
    pub fn mark_ancestors(&mut self, id: &FieldIdentity, flags: FieldDirtyFlags) {
        if flags.is_empty() {
            return;
        }
        for ancestor in id.strict_ancestors() {
            self.mark_field(ancestor, flags);
        }
    }

    /// Marks an entire subtree rooted at `container` dirty with `flags`.
    pub fn mark_subtree(&mut self, container: FieldIdentity, flags: FieldDirtyFlags) {
        if flags.is_empty() || container.is_empty() {
            return;
        }
        if let Some((_, existing)) = self.subtrees.iter_mut().find(|(c, _)| c == &container) {
            existing.insert(flags);
        } else {
            self.subtrees.push((container, flags));
        }
    }

    /// Merges another [`DirtySet`] into `self`.
    pub fn merge(&mut self, other: DirtySet) {
        self.form_meta |= other.form_meta;
        self.form_errors |= other.form_errors;
        self.all_fields |= other.all_fields;
        for (id, flags) in other.fields {
            self.mark_field(id, flags);
        }
        for (container, flags) in other.subtrees {
            self.mark_subtree(container, flags);
        }
    }

    /// Returns the combined [`FieldDirtyFlags`] applicable to `id`.
    pub fn flags_for(&self, id: &FieldIdentity) -> FieldDirtyFlags {
        if self.all_fields {
            return FieldDirtyFlags::ALL;
        }
        let mut flags = self.fields.get(id).copied().unwrap_or(FieldDirtyFlags::NONE);
        for (container, sub_flags) in &self.subtrees {
            if container.contains(id) {
                flags |= *sub_flags;
            }
        }
        flags
    }

    /// Returns `true` if `id` is invalidated in any aspect.
    pub fn affects_field(&self, id: &FieldIdentity) -> bool {
        !self.flags_for(id).is_empty()
    }
}

/// Combined invalidation set and host side effects returned by mutating [`crate::FormCore`] calls.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FormEffects {
    /// Fine-grained dirty flags for host UI reactivity.
    pub dirty: DirtySet,
    /// Ordered host-neutral side effects to execute.
    pub effects: Vec<FormEffect>,
}

impl FormEffects {
    /// Creates an empty [`FormEffects`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if both `dirty` and `effects` are empty.
    pub fn is_empty(&self) -> bool {
        self.dirty.is_empty() && self.effects.is_empty()
    }

    /// Appends a [`FormEffect`].
    pub fn push_effect(&mut self, effect: FormEffect) {
        self.effects.push(effect);
    }

    /// Merges another [`FormEffects`] into `self`.
    pub fn merge(&mut self, other: FormEffects) {
        self.dirty.merge(other.dirty);
        self.effects.extend(other.effects);
    }
}
