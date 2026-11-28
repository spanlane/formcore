//! Two-phase submission lifecycle, re-entry guards, snapshots, and outcome application.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::effects::FormEffects;
use crate::identity::FieldIdentity;
use crate::store::CapturedCollectionAddressing;
use crate::validation::{ErrorSource, ValidatorId};

/// Monotonic identifier for one active submission lifecycle.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SubmissionId(u64);

impl SubmissionId {
    /// Creates a [`SubmissionId`] from a raw `u64`.
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the raw numeric identifier.
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

/// Default submit intent enum (callers may also pass any custom intent type).
#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SubmitIntent {
    /// Standard form submission.
    #[default]
    Default,
    /// Custom application-defined submit action (e.g. `"save_draft"`, `"publish"`).
    Custom(String),
}

/// Reason why a submission attempt cannot proceed immediately.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubmitBlocker {
    /// A submission is already in flight (`is_submitting == true`).
    AlreadySubmitting,
    /// One or more fields have active raw draft parse blockers.
    ParseErrors {
        /// Field identities currently parse-blocked.
        fields: Vec<FieldIdentity>,
    },
    /// One or more validation or manual errors exist.
    ValidationErrors {
        /// Number of form-level errors.
        form_error_count: usize,
        /// Number of field-level errors.
        field_error_count: usize,
    },
    /// One or more async validators are still pending.
    PendingAsyncValidation {
        /// Pending async validator IDs.
        validator_ids: Vec<ValidatorId>,
    },
}

/// Structured errors returned by a rejected submit handler or server endpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(bound(
        serialize = "E: serde::Serialize",
        deserialize = "E: serde::Deserialize<'de>"
    ))
)]
pub struct SubmitErrors<E = String> {
    /// Form-level errors.
    #[cfg_attr(feature = "serde", serde(default))]
    pub form_errors: Vec<E>,
    /// Typed field-targeted errors keyed by [`FieldIdentity`].
    #[cfg_attr(feature = "serde", serde(default))]
    pub field_errors: Vec<(FieldIdentity, E)>,
    /// External path string errors (e.g., `"items[0].title"`) resolved against submission-start addressing.
    #[cfg_attr(feature = "serde", serde(default))]
    pub external_path_errors: Vec<(String, E)>,
}

impl<E> Default for SubmitErrors<E> {
    fn default() -> Self {
        Self {
            form_errors: Vec::new(),
            field_errors: Vec::new(),
            external_path_errors: Vec::new(),
        }
    }
}

impl<E> SubmitErrors<E> {
    /// Creates an empty [`SubmitErrors`] container.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a form-level error.
    pub fn with_form_error(mut self, error: E) -> Self {
        self.form_errors.push(error);
        self
    }

    /// Appends a typed field-level error.
    pub fn with_field_error(mut self, field: FieldIdentity, error: E) -> Self {
        self.field_errors.push((field, error));
        self
    }

    /// Appends an external path string error.
    pub fn with_external_path_error(mut self, path: impl Into<String>, error: E) -> Self {
        self.external_path_errors.push((path.into(), error));
        self
    }

    /// Returns `true` if no errors are present.
    pub fn is_empty(&self) -> bool {
        self.form_errors.is_empty()
            && self.field_errors.is_empty()
            && self.external_path_errors.is_empty()
    }
}

/// Immutable snapshot handed to the host submit handler when submission starts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubmissionSnapshot<M, Intent = SubmitIntent> {
    /// Unique identifier to pass back to `finish_submission`.
    pub submission_id: SubmissionId,
    /// Form version at submission start.
    pub form_version: u64,
    /// Caller-supplied submission intent.
    pub intent: Intent,
    /// Cloned validated model values.
    pub values: M,
    /// Run-start collection addressing snapshot for resolving server errors safely.
    pub addressing: CapturedCollectionAddressing,
    /// Per-field versions captured at submission start to ignore stale field rejections.
    pub submitted_field_versions: BTreeMap<FieldIdentity, u64>,
}

/// Outcome reported back to `finish_submission`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubmissionOutcome<E = String> {
    /// Submission succeeded.
    Accepted,
    /// Submission was rejected with client `Submit` or remote `Server` errors.
    Rejected {
        /// Error source (`ErrorSource::Submit` or `ErrorSource::Server`).
        source: ErrorSource,
        /// Structured rejection errors.
        errors: SubmitErrors<E>,
    },
    /// Submission was aborted/cancelled before completion.
    Cancelled,
}

impl<E> SubmissionOutcome<E> {
    /// Creates an accepted outcome.
    pub fn accepted() -> Self {
        Self::Accepted
    }

    /// Creates a client submit rejection (`ErrorSource::Submit`).
    pub fn rejected_submit(errors: SubmitErrors<E>) -> Self {
        Self::Rejected {
            source: ErrorSource::Submit,
            errors,
        }
    }

    /// Creates a server rejection (`ErrorSource::Server`).
    pub fn rejected_server(errors: SubmitErrors<E>) -> Self {
        Self::Rejected {
            source: ErrorSource::Server,
            errors,
        }
    }

    /// Creates a cancelled outcome.
    pub fn cancelled() -> Self {
        Self::Cancelled
    }
}

/// Result status inside a [`SubmitTransition`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubmitDecision<M, Intent = SubmitIntent> {
    /// Validation succeeded immediately and submission has started (`is_submitting == true`).
    Ready(SubmissionSnapshot<M, Intent>),
    /// Debounced/in-flight async validators were flushed; host should run scheduled effects
    /// and wait for [`crate::FormEffect::SubmitReady`].
    AwaitingAsyncValidation {
        /// Pending async validator IDs being awaited.
        pending_validators: Vec<ValidatorId>,
        /// Form version that must remain unchanged for `SubmitReady` to fire.
        form_version: u64,
    },
    /// Submission is blocked by parse or validation errors.
    Blocked(Vec<SubmitBlocker>),
}

/// Combined decision and host effects returned by `request_submit` / `begin_submission`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubmitTransition<M, Intent = SubmitIntent> {
    /// Whether submission is ready, awaiting async validation, or blocked.
    pub decision: SubmitDecision<M, Intent>,
    /// Dirty flags and host effects emitted during the submit request.
    pub effects: FormEffects,
}

#[derive(Clone, Debug)]
pub(crate) struct ActiveSubmission {
    pub id: SubmissionId,
    pub addressing: CapturedCollectionAddressing,
    pub submitted_field_versions: BTreeMap<FieldIdentity, u64>,
}

/// Internal submission state tracked inside [`crate::FormCore`].
#[derive(Clone, Debug)]
pub(crate) struct SubmissionState {
    next_submission_id: u64,
    pub submission_attempts: u64,
    pub successful_submissions: u64,
    pub active: Option<ActiveSubmission>,
    pub awaiting_async_version: Option<u64>,
}

impl Default for SubmissionState {
    fn default() -> Self {
        Self::new()
    }
}

impl SubmissionState {
    pub fn new() -> Self {
        Self {
            next_submission_id: 1,
            submission_attempts: 0,
            successful_submissions: 0,
            active: None,
            awaiting_async_version: None,
        }
    }

    pub fn is_submitting(&self) -> bool {
        self.active.is_some()
    }

    pub fn allocate_id(&mut self) -> SubmissionId {
        let id = SubmissionId::new(self.next_submission_id);
        self.next_submission_id = self.next_submission_id.saturating_add(1);
        id
    }

    /// Cancels any pending auto-submit waiting on async validation (e.g., on draft mutation).
    pub fn cancel_awaiting_async(&mut self) -> bool {
        self.awaiting_async_version.take().is_some()
    }

    /// Retires active submission state on `reset`/`reinitialize`/`restore`.
    pub fn clear_lifecycle(&mut self) {
        self.submission_attempts = 0;
        self.successful_submissions = 0;
        self.active = None;
        self.awaiting_async_version = None;
    }
}
