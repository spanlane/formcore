#![forbid(unsafe_code)]

//! Renderer-agnostic `validator` `0.21` validation adapter for [`formcore`].
//!
//! Features:
//! - Deterministic recursive tree walk over [`validator::ValidationErrors`] sorting `HashMap`
//!   keys lexicographically and preserving per-field slice order and `BTreeMap` ascending list
//!   index order.
//! - Deterministic default string conversion (`message.or(code)`, never `ValidationError::Display`,
//!   which prints `HashMap` `Debug` non-deterministically) plus an optional deterministic verbose
//!   formatter with sorted `params` keys.
//! - Explicit `"__all__"` schema-level routing: root `["__all__"]` resolves as
//!   [`DiagnosticRouteProvenance::FormRoot`] (never triggering `on_unmapped_path`), and nested
//!   `[prefix..., "__all__"]` targets the enclosing struct or collection item.
//! - Transparent stripping of `validator`'s internal `"_tmp_validator"` key when nested inside a
//!   `ValidationErrorsKind::List`, enabling `Vec<Vec<T>>` resolution against
//!   [`ExternalPathSchema::with_element_collection`].
//! - Full support for both [`validator::Validate`] and [`validator::ValidateArgs`] (immutable and
//!   mutable contexts), plus standalone [`map_validator_errors`] generic over
//!   [`CollectionAddressing`] for both sync (`CollectionRegistry`) and async
//!   (`CapturedCollectionAddressing`) validation.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;

use formcore::{
    CollectionAddressing, DiagnosticRouteProvenance, EnumerableStaticFields, ExternalPathSchema,
    ExternalPathSegment, FormCore, ResolvedDiagnosticTarget, TargetResolutionFailure,
    ValidationTarget, ValidationTrigger, ValidatorId,
};
use validator::ValidationErrorsKind;

/// Special key emitted by `validator` for struct-level `#[validate(schema(...))]` errors.
pub const SCHEMA_ERROR_KEY: &str = "__all__";

/// Internal key emitted by `validator` when nesting `Vec<Vec<T>>` list errors.
const INTERNAL_NESTED_LIST_KEY: &str = "_tmp_validator";

/// Formats a slice of [`ExternalPathSegment`]s into canonical dot/bracket notation
/// (e.g. `items[0].tags[1].label`).
pub fn format_external_path_segments(segments: &[ExternalPathSegment<'_>]) -> String {
    let mut output = String::new();
    for segment in segments {
        match segment {
            ExternalPathSegment::Field(name) => {
                if !output.is_empty() {
                    output.push('.');
                }
                output.push_str(name);
            }
            ExternalPathSegment::Index(idx) => {
                output.push('[');
                output.push_str(&idx.to_string());
                output.push(']');
            }
        }
    }
    output
}

/// Borrowed `validator` diagnostic paired with its walked [`ExternalPathSegment`]s,
/// resolved [`ValidationTarget`], and [`DiagnosticRouteProvenance`].
#[derive(Clone, Debug)]
pub struct ValidatorDiagnostic<'a> {
    error: &'a validator::ValidationError,
    segments: Vec<ExternalPathSegment<'a>>,
    resolved: ResolvedDiagnosticTarget,
}

impl<'a> ValidatorDiagnostic<'a> {
    /// Original [`validator::ValidationError`] emitted by `validator`.
    pub fn error(&self) -> &'a validator::ValidationError {
        self.error
    }

    /// Machine-readable validation error code.
    pub fn code(&self) -> &str {
        self.error.code.as_ref()
    }

    /// Optional human-readable error message.
    pub fn message(&self) -> Option<&str> {
        self.error.message.as_deref()
    }

    /// Validation error parameters map.
    pub fn params(&self) -> &HashMap<Cow<'static, str>, serde_json::Value> {
        &self.error.params
    }

    /// Structural external path segments walked from `validator::ValidationErrors`
    /// (with internal `"_tmp_validator"` list wrappers stripped).
    pub fn segments(&self) -> &[ExternalPathSegment<'a>] {
        &self.segments
    }

    /// Canonical dot/bracket formatting of [`Self::segments`].
    pub fn formatted_path(&self) -> String {
        format_external_path_segments(&self.segments)
    }

    /// Resolved [`ValidationTarget`] (fails closed to [`ValidationTarget::Form`]).
    pub fn target(&self) -> &ValidationTarget {
        &self.resolved.target
    }

    /// Routing provenance describing how the target was selected.
    pub fn provenance(&self) -> &DiagnosticRouteProvenance {
        &self.resolved.provenance
    }

    /// Deterministic default string representation: `message` when present, otherwise `code`.
    ///
    /// Never uses `validator::ValidationError::Display`, whose `HashMap` debug formatting is
    /// non-deterministic across runs.
    pub fn default_string_error(&self) -> String {
        self.message().unwrap_or_else(|| self.code()).to_owned()
    }

    /// Deterministic verbose string representation including lexicographically sorted `params`.
    pub fn deterministic_verbose_error(&self) -> String {
        let base = self.default_string_error();
        if self.error.params.is_empty() {
            return base;
        }
        let mut keys: Vec<&str> = self.error.params.keys().map(AsRef::as_ref).collect();
        keys.sort_unstable();

        let mut out = String::with_capacity(base.len() + keys.len() * 16);
        out.push_str(&base);
        out.push_str(" (");
        for (i, key) in keys.into_iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(key);
            out.push('=');
            if let Some(val) = self.error.params.get(key) {
                out.push_str(&val.to_string());
            }
        }
        out.push(')');
        out
    }
}

/// Resolves walked `validator` [`ExternalPathSegment`]s against `schema` and `addressing`,
/// applying explicit `"__all__"` schema-level routing:
///
/// - `[]` or `["__all__"]` -> [`ResolvedDiagnosticTarget::form_root`]
///   (`DiagnosticRouteProvenance::FormRoot`, never triggering `on_unmapped_path`).
/// - `[prefix..., "__all__"]` -> strips trailing `"__all__"` and resolves `prefix` against
///   `schema` to target the enclosing struct or collection item.
/// - All other paths -> resolved directly via `schema.resolve(segments, addressing)`.
pub fn resolve_validator_segments<A: CollectionAddressing>(
    segments: &[ExternalPathSegment<'_>],
    schema: &ExternalPathSchema,
    addressing: &A,
) -> ResolvedDiagnosticTarget {
    if segments.is_empty() {
        return ResolvedDiagnosticTarget::form_root();
    }
    if let Some((ExternalPathSegment::Field(SCHEMA_ERROR_KEY), prefix)) = segments.split_last() {
        if prefix.is_empty() {
            return ResolvedDiagnosticTarget::form_root();
        }
        return schema.resolve(prefix, addressing);
    }
    schema.resolve(segments, addressing)
}

/// Hook invoked when a `validator` diagnostic path fails closed as unmapped.
pub type UnmappedPathHook = dyn for<'s> Fn(&[ExternalPathSegment<'s>]) + 'static;

/// Hook invoked when collection target resolution fails closed for a `validator` diagnostic.
pub type ResolutionFailureHook =
    dyn for<'s> Fn(&[ExternalPathSegment<'s>], &TargetResolutionFailure) + 'static;

/// Maps an entire [`validator::ValidationErrors`] tree into `formcore` `(ValidationTarget, E)`
/// diagnostics in deterministic lexicographical order.
///
/// Generic over any [`CollectionAddressing`] (live [`formcore::CollectionRegistry`] for sync
/// validation, or run-start [`formcore::CapturedCollectionAddressing`] for async validation).
pub fn map_validator_errors<A, E, Mapper>(
    errors: &validator::ValidationErrors,
    schema: &ExternalPathSchema,
    addressing: &A,
    mapper: Mapper,
) -> Vec<(ValidationTarget, E)>
where
    A: CollectionAddressing,
    Mapper: for<'d> FnMut(ValidatorDiagnostic<'d>) -> E,
{
    map_validator_errors_with_hooks(errors, schema, addressing, None, None, mapper)
}

/// Maps an entire [`validator::ValidationErrors`] tree into `formcore` `(ValidationTarget, E)`
/// diagnostics, invoking optional fail-closed observability hooks for unmapped paths and
/// collection resolution failures.
pub fn map_validator_errors_with_hooks<A, E, Mapper>(
    errors: &validator::ValidationErrors,
    schema: &ExternalPathSchema,
    addressing: &A,
    on_unmapped_path: Option<&UnmappedPathHook>,
    on_resolution_failure: Option<&ResolutionFailureHook>,
    mut mapper: Mapper,
) -> Vec<(ValidationTarget, E)>
where
    A: CollectionAddressing,
    Mapper: for<'d> FnMut(ValidatorDiagnostic<'d>) -> E,
{
    let mut path = Vec::new();
    let mut output = Vec::new();
    walk_validation_errors(
        errors,
        false,
        &mut path,
        schema,
        addressing,
        on_unmapped_path,
        on_resolution_failure,
        &mut mapper,
        &mut output,
    );
    output
}

#[allow(clippy::too_many_arguments)]
fn walk_validation_errors<'e, A, E, Mapper>(
    errors: &'e validator::ValidationErrors,
    in_list: bool,
    path: &mut Vec<ExternalPathSegment<'e>>,
    schema: &ExternalPathSchema,
    addressing: &A,
    on_unmapped_path: Option<&UnmappedPathHook>,
    on_resolution_failure: Option<&ResolutionFailureHook>,
    mapper: &mut Mapper,
    output: &mut Vec<(ValidationTarget, E)>,
) where
    A: CollectionAddressing,
    Mapper: for<'d> FnMut(ValidatorDiagnostic<'d>) -> E,
{
    // `validator::ValidationErrors` stores entries in a `HashMap`; sort keys lexicographically
    // so emitted diagnostics have deterministic order across runs.
    let mut entries: Vec<(&'e str, &'e ValidationErrorsKind)> = errors
        .errors()
        .iter()
        .map(|(k, kind)| (k.as_ref(), kind))
        .collect();
    entries.sort_unstable_by(|left, right| left.0.cmp(right.0));

    for (key, kind) in entries {
        match kind {
            ValidationErrorsKind::Field(field_errors) => {
                path.push(ExternalPathSegment::Field(key));
                let resolved = resolve_validator_segments(path, schema, addressing);
                for error in field_errors {
                    report_provenance(&resolved.provenance, path, on_unmapped_path, on_resolution_failure);
                    let target = resolved.target.clone();
                    let diag = ValidatorDiagnostic {
                        error,
                        segments: path.clone(),
                        resolved: resolved.clone(),
                    };
                    output.push((target, mapper(diag)));
                }
                path.pop();
            }
            ValidationErrorsKind::Struct(nested) => {
                path.push(ExternalPathSegment::Field(key));
                walk_validation_errors(
                    nested,
                    false,
                    path,
                    schema,
                    addressing,
                    on_unmapped_path,
                    on_resolution_failure,
                    mapper,
                    output,
                );
                path.pop();
            }
            ValidationErrorsKind::List(items) => {
                // Inside an enclosing `List`, `validator` wraps nested `Vec<Vec<T>>` errors under
                // the synthetic key `"_tmp_validator"`. Strip it so consecutive `Index` segments
                // align directly with `ExternalPathSchema::with_element_collection(...)`.
                let strip_synthetic_key = in_list && key == INTERNAL_NESTED_LIST_KEY;
                if !strip_synthetic_key {
                    path.push(ExternalPathSegment::Field(key));
                }
                // `BTreeMap<usize, Box<ValidationErrors>>` iterates in ascending `usize` order.
                for (idx, nested) in items {
                    path.push(ExternalPathSegment::Index(*idx));
                    walk_validation_errors(
                        nested,
                        true,
                        path,
                        schema,
                        addressing,
                        on_unmapped_path,
                        on_resolution_failure,
                        mapper,
                        output,
                    );
                    path.pop();
                }
                if !strip_synthetic_key {
                    path.pop();
                }
            }
        }
    }
}

fn report_provenance(
    provenance: &DiagnosticRouteProvenance,
    segments: &[ExternalPathSegment<'_>],
    on_unmapped_path: Option<&UnmappedPathHook>,
    on_resolution_failure: Option<&ResolutionFailureHook>,
) {
    match provenance {
        DiagnosticRouteProvenance::UnmappedDiagnostic => {
            if let Some(cb) = on_unmapped_path {
                cb(segments);
            }
        }
        DiagnosticRouteProvenance::UnresolvedTarget(reason) => {
            if let Some(cb) = on_resolution_failure {
                cb(segments, reason);
            }
        }
        _ => {}
    }
}

/// Extension methods registering `validator` form validators on [`FormCore`].
pub trait ValidatorValidationExt<M, E> {
    /// Starts configuring a synchronous `validator` form validator.
    fn validator_validation(&mut self) -> ValidatorRegistrationBuilder<'_, M, E>;
}

impl<M, E> ValidatorValidationExt<M, E> for FormCore<M, E> {
    fn validator_validation(&mut self) -> ValidatorRegistrationBuilder<'_, M, E> {
        ValidatorRegistrationBuilder {
            form: self,
            triggers: ValidationTrigger::ALL,
            schema: ExternalPathSchema::new(),
            unmapped_reporter: None,
            failure_reporter: None,
        }
    }
}

/// Builder for registering one `validator` form validator on [`FormCore`].
pub struct ValidatorRegistrationBuilder<'form, M, E> {
    form: &'form mut FormCore<M, E>,
    triggers: ValidationTrigger,
    schema: ExternalPathSchema,
    unmapped_reporter: Option<Box<UnmappedPathHook>>,
    failure_reporter: Option<Box<ResolutionFailureHook>>,
}

impl<M, E> ValidatorRegistrationBuilder<'_, M, E> {
    /// Sets the [`ValidationTrigger`] bitflags (defaults to [`ValidationTrigger::ALL`]).
    pub fn triggers(mut self, triggers: ValidationTrigger) -> Self {
        self.triggers = triggers;
        self
    }

    /// Sets the [`ExternalPathSchema`] used to route `validator` diagnostics.
    pub fn schema(mut self, schema: ExternalPathSchema) -> Self {
        self.schema = schema;
        self
    }

    /// Uses `ExternalPathSchema::derived::<M>()` for direct static fields.
    pub fn derived_schema(mut self) -> Self
    where
        M: EnumerableStaticFields,
    {
        self.schema = ExternalPathSchema::derived::<M>();
        self
    }

    /// Registers a reporter invoked whenever an external `validator` path fails closed as unmapped.
    pub fn on_unmapped_path(
        mut self,
        reporter: impl for<'s> Fn(&[ExternalPathSegment<'s>]) + 'static,
    ) -> Self {
        self.unmapped_reporter = Some(Box::new(reporter));
        self
    }

    /// Registers a reporter invoked whenever collection target resolution fails closed.
    pub fn on_resolution_failure(
        mut self,
        reporter: impl for<'s> Fn(&[ExternalPathSegment<'s>], &TargetResolutionFailure) + 'static,
    ) -> Self {
        self.failure_reporter = Some(Box::new(reporter));
        self
    }

    /// Registers a synchronous `validator::Validate` form validator.
    pub fn register<Mapper>(self, mapper: Mapper) -> ValidatorId
    where
        M: validator::Validate + 'static,
        E: 'static,
        Mapper: for<'d> Fn(ValidatorDiagnostic<'d>) -> E + 'static,
    {
        let Self {
            form,
            triggers,
            schema,
            unmapped_reporter,
            failure_reporter,
        } = self;

        form.register_sync_form_validator(triggers, move |ctx| {
            let Err(errors) = validator::Validate::validate(ctx.form()) else {
                return Vec::new();
            };
            map_validator_errors_with_hooks(
                &errors,
                &schema,
                ctx.collections(),
                unmapped_reporter.as_deref(),
                failure_reporter.as_deref(),
                &mapper,
            )
        })
    }

    /// Registers a synchronous `validator::ValidateArgs` form validator with an immutable context.
    pub fn register_with_context<C, Mapper>(self, context: C, mapper: Mapper) -> ValidatorId
    where
        M: for<'v> validator::ValidateArgs<'v, Args = &'v C> + 'static,
        C: 'static,
        E: 'static,
        Mapper: for<'d> Fn(ValidatorDiagnostic<'d>) -> E + 'static,
    {
        let Self {
            form,
            triggers,
            schema,
            unmapped_reporter,
            failure_reporter,
        } = self;

        form.register_sync_form_validator(triggers, move |ctx| {
            let Err(errors) = validator::ValidateArgs::validate_with_args(ctx.form(), &context)
            else {
                return Vec::new();
            };
            map_validator_errors_with_hooks(
                &errors,
                &schema,
                ctx.collections(),
                unmapped_reporter.as_deref(),
                failure_reporter.as_deref(),
                &mapper,
            )
        })
    }

    /// Registers a synchronous `validator::ValidateArgs` form validator with a mutable context
    /// stored inside a [`RefCell`].
    pub fn register_with_mut_context<C, Mapper>(self, context: C, mapper: Mapper) -> ValidatorId
    where
        M: for<'v> validator::ValidateArgs<'v, Args = &'v mut C> + 'static,
        C: 'static,
        E: 'static,
        Mapper: for<'d> Fn(ValidatorDiagnostic<'d>) -> E + 'static,
    {
        let Self {
            form,
            triggers,
            schema,
            unmapped_reporter,
            failure_reporter,
        } = self;
        let context = RefCell::new(context);

        form.register_sync_form_validator(triggers, move |ctx| {
            let result = {
                let mut guard = context.borrow_mut();
                validator::ValidateArgs::validate_with_args(ctx.form(), &mut *guard)
            };
            let Err(errors) = result else {
                return Vec::new();
            };
            map_validator_errors_with_hooks(
                &errors,
                &schema,
                ctx.collections(),
                unmapped_reporter.as_deref(),
                failure_reporter.as_deref(),
                &mapper,
            )
        })
    }
}

impl<M> ValidatorRegistrationBuilder<'_, M, String> {
    /// Registers a `validator::Validate` validator mapping each diagnostic with
    /// [`ValidatorDiagnostic::default_string_error`].
    pub fn register_string_errors(self) -> ValidatorId
    where
        M: validator::Validate + 'static,
    {
        self.register(|diag| diag.default_string_error())
    }

    /// Registers a `validator::ValidateArgs` validator with an immutable context, mapping each
    /// diagnostic with [`ValidatorDiagnostic::default_string_error`].
    pub fn register_string_errors_with_context<C>(self, context: C) -> ValidatorId
    where
        M: for<'v> validator::ValidateArgs<'v, Args = &'v C> + 'static,
        C: 'static,
    {
        self.register_with_context(context, |diag| diag.default_string_error())
    }

    /// Registers a `validator::ValidateArgs` validator with a mutable context, mapping each
    /// diagnostic with [`ValidatorDiagnostic::default_string_error`].
    pub fn register_string_errors_with_mut_context<C>(self, context: C) -> ValidatorId
    where
        M: for<'v> validator::ValidateArgs<'v, Args = &'v mut C> + 'static,
        C: 'static,
    {
        self.register_with_mut_context(context, |diag| diag.default_string_error())
    }
}
