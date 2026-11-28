#![no_std]
#![forbid(unsafe_code)]

//! `formcore` — pure Rust, UI-, DOM-, Dioxus-, and async-runtime-agnostic headless form state
//! machine, arbitrary-depth typed field paths, raw draft parse blockers, and validation engine.
//!
//! `formcore` compiles in `#![no_std]` + `alloc` environments with zero mandatory dependencies.

extern crate alloc;

pub mod core;
pub mod debounce;
pub mod draft;
pub mod effects;
pub mod identity;
pub mod path;
pub mod resolver;
#[cfg(feature = "serde")]
pub mod snapshot;
pub mod store;
pub mod submission;
pub mod validation;

pub use crate::core::FormCore;
pub use crate::debounce::DebounceQueue;
pub use crate::draft::{AnyDraft, RawDraftEntry, RawDraftValue};
pub use crate::effects::{AsyncValidationToken, DirtySet, FieldDirtyFlags, FormEffect, FormEffects};
pub use crate::identity::{CollectionItemId, FieldIdentity, FieldKey, IdentitySegment};
pub use crate::path::{
    AccessorStepTag, CollectionPath, EnumerableStaticFields, ExternalPathSegment, FieldPath, Form,
    ItemPath, StaticFieldEntry,
};
pub use crate::resolver::{
    CollectionAddressing, DiagnosticRouteProvenance, ExternalPathSchema, OwnedExternalPathSegment,
    ResolvedDiagnosticTarget, TargetResolutionFailure, parse_external_path_string,
    resolve_external_path,
};
#[cfg(feature = "serde")]
pub use crate::snapshot::FormStateSnapshot;
pub use crate::store::{
    CapturedCollectionAddressing, CollectionRegistry, CollectionState, FieldMeta, FieldStore,
};
pub use crate::submission::{
    SubmissionId, SubmissionOutcome, SubmissionSnapshot, SubmitBlocker, SubmitDecision,
    SubmitErrors, SubmitIntent, SubmitTransition,
};
pub use crate::validation::{
    AsyncValidationStart, ErrorSource, FormError, FormValidatorContext, FormValidatorStatus,
    LinkPropagationLimits, RevalidateTrigger, SiblingLinkRule, ValidationEvent, ValidationLogic,
    ValidationTarget, ValidationTrigger, ValidatorId,
};

/// Internal support re-exports for `formcore-derive` to remain `#![no_std]`-compatible without
/// requiring consumer crates to declare `extern crate alloc`.
#[doc(hidden)]
pub mod __private {
    pub use alloc::vec;
    pub use alloc::vec::Vec;
    pub use ::core::fmt;
    pub use ::core::marker::PhantomData;
}
