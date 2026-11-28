#![forbid(unsafe_code)]

//! Renderer-agnostic, WASM-compatible `vld` `0.9` validation adapter for [`formcore`].
//!
//! Features:
//! - Direct 1-to-1 structural path conversion from [`vld::error::PathSegment`] to
//!   [`formcore::ExternalPathSegment`] with zero string parsing.
//! - Supports both runtime [`vld::schema::VldSchema`] and macro/derive [`vld::schema::VldParse`]
//!   (`vld::schema!`, `#[derive(vld::Validate)]`) validation entrypoints.
//! - Serialization errors on the form model synthesize a root `IssueCode::SerializeError`
//!   targeting [`ValidationTarget::Form`] (never swallowed as valid).
//! - Rich [`VldDiagnostic`] exposing `IssueCode`, `message`, `path`, `received`, and
//!   `formatted_path()`.
//! - Lossless [`map_vld_error`] / [`vld_error_to_submit_errors`] plus [`vld::form::VldServerError`]
//!   bridges ([`vld_server_error_to_submit_errors`], [`map_vld_server_error`]) for server-side
//!   rejection routing.

use formcore::{
    CollectionAddressing, DiagnosticRouteProvenance, EnumerableStaticFields, ExternalPathSchema,
    ExternalPathSegment, FormCore, OwnedExternalPathSegment, ResolvedDiagnosticTarget,
    SubmitErrors, TargetResolutionFailure, ValidationTarget, ValidationTrigger, ValidatorId,
    parse_external_path_string,
};

/// Borrowed `vld` validation issue paired with its resolved [`formcore`] target and provenance.
#[derive(Clone, Debug)]
pub struct VldDiagnostic<'a> {
    issue: &'a vld::error::ValidationIssue,
    resolved: ResolvedDiagnosticTarget,
}

impl<'a> VldDiagnostic<'a> {
    /// Original [`vld::error::ValidationIssue`] emitted by `vld`.
    pub fn issue(&self) -> &'a vld::error::ValidationIssue {
        self.issue
    }

    /// Machine-readable [`vld::error::IssueCode`] for this issue.
    pub fn code(&self) -> &'a vld::error::IssueCode {
        &self.issue.code
    }

    /// Human-readable message for this issue.
    pub fn message(&self) -> &'a str {
        &self.issue.message
    }

    /// Structural [`vld::error::PathSegment`] slice locating this issue.
    pub fn path(&self) -> &'a [vld::error::PathSegment] {
        &self.issue.path
    }

    /// The received JSON value captured by `vld`, if available.
    pub fn received(&self) -> Option<&'a serde_json::Value> {
        self.issue.received.as_ref()
    }

    /// Clean dotted/bracketed path string (`vld::error::format_path(&issue.path)`).
    pub fn formatted_path(&self) -> String {
        vld::error::format_path(&self.issue.path)
    }

    /// Resolved [`ValidationTarget`] (fails closed to [`ValidationTarget::Form`]).
    pub fn target(&self) -> &ValidationTarget {
        &self.resolved.target
    }

    /// Routing provenance describing how the target was selected.
    pub fn provenance(&self) -> &DiagnosticRouteProvenance {
        &self.resolved.provenance
    }
}

/// Borrowed [`vld::form::VldServerError`] entry paired with its resolved [`formcore`] target
/// and provenance.
#[derive(Clone, Debug)]
pub struct VldServerDiagnostic<'a> {
    field: &'a str,
    message: &'a str,
    resolved: ResolvedDiagnosticTarget,
}

impl<'a> VldServerDiagnostic<'a> {
    /// Raw external path string from `FieldError::field` (empty for form-root errors).
    pub fn field(&self) -> &'a str {
        self.field
    }

    /// Human-readable message from `FieldError::message` or `VldServerError::message`.
    pub fn message(&self) -> &'a str {
        self.message
    }

    /// Resolved [`ValidationTarget`] (fails closed to [`ValidationTarget::Form`]).
    pub fn target(&self) -> &ValidationTarget {
        &self.resolved.target
    }

    /// Routing provenance describing how the target was selected.
    pub fn provenance(&self) -> &DiagnosticRouteProvenance {
        &self.resolved.provenance
    }
}

/// Direct 1-to-1 structural conversion from [`vld::error::PathSegment`] to
/// [`ExternalPathSegment`] without any string parsing.
pub fn vld_segment_to_external(segment: &vld::error::PathSegment) -> ExternalPathSegment<'_> {
    match segment {
        vld::error::PathSegment::Field(name) => ExternalPathSegment::Field(name.as_str()),
        vld::error::PathSegment::Index(idx) => ExternalPathSegment::Index(*idx),
    }
}

/// Resolves a `vld` structural path slice against `schema` and `addressing` (either live
/// [`formcore::CollectionRegistry`] or run-start [`formcore::CapturedCollectionAddressing`]).
///
/// Empty paths resolve directly to [`ValidationTarget::Form`] with
/// [`DiagnosticRouteProvenance::FormRoot`].
pub fn resolve_vld_path<A: CollectionAddressing>(
    path: &[vld::error::PathSegment],
    schema: &ExternalPathSchema,
    addressing: &A,
) -> ResolvedDiagnosticTarget {
    if path.is_empty() {
        return ResolvedDiagnosticTarget::form_root();
    }
    let segments: Vec<ExternalPathSegment<'_>> =
        path.iter().map(vld_segment_to_external).collect();
    schema.resolve(&segments, addressing)
}

/// Maps an entire [`vld::error::VldError`] into `formcore` `(ValidationTarget, E)` diagnostics
/// using any [`CollectionAddressing`] (live registry for sync, or
/// [`formcore::CapturedCollectionAddressing`] captured at run-start for async validation).
pub fn map_vld_error<A, E, Mapper>(
    error: &vld::error::VldError,
    schema: &ExternalPathSchema,
    addressing: &A,
    mapper: Mapper,
) -> Vec<(ValidationTarget, E)>
where
    A: CollectionAddressing,
    Mapper: for<'d> FnMut(VldDiagnostic<'d>) -> E,
{
    map_vld_error_with_hooks(error, schema, addressing, |_| {}, |_, _| {}, mapper)
}

/// Maps an entire [`vld::error::VldError`] into `formcore` `(ValidationTarget, E)` diagnostics,
/// invoking `on_unmapped_path` and `on_resolution_failure` when diagnostics fail closed.
pub fn map_vld_error_with_hooks<A, E, Mapper, Unmapped, Failure>(
    error: &vld::error::VldError,
    schema: &ExternalPathSchema,
    addressing: &A,
    mut on_unmapped_path: Unmapped,
    mut on_resolution_failure: Failure,
    mut mapper: Mapper,
) -> Vec<(ValidationTarget, E)>
where
    A: CollectionAddressing,
    Mapper: for<'d> FnMut(VldDiagnostic<'d>) -> E,
    Unmapped: FnMut(&[vld::error::PathSegment]),
    Failure: FnMut(&[vld::error::PathSegment], &TargetResolutionFailure),
{
    error
        .issues
        .iter()
        .map(|issue| {
            let resolved = resolve_vld_path(&issue.path, schema, addressing);
            match &resolved.provenance {
                DiagnosticRouteProvenance::UnmappedDiagnostic => {
                    on_unmapped_path(&issue.path);
                }
                DiagnosticRouteProvenance::UnresolvedTarget(reason) => {
                    on_resolution_failure(&issue.path, reason);
                }
                _ => {}
            }
            let target = resolved.target.clone();
            let diag = VldDiagnostic { issue, resolved };
            (target, mapper(diag))
        })
        .collect()
}

/// Maps a lossless [`vld::error::VldError`] into [`SubmitErrors<E>`], routing
/// [`ValidationTarget::Form`] into `form_errors` and [`ValidationTarget::Field`] into
/// `field_errors`.
pub fn vld_error_to_submit_errors<A, E, Mapper>(
    error: &vld::error::VldError,
    schema: &ExternalPathSchema,
    addressing: &A,
    mapper: Mapper,
) -> SubmitErrors<E>
where
    A: CollectionAddressing,
    Mapper: for<'d> FnMut(VldDiagnostic<'d>) -> E,
{
    let mut out = SubmitErrors::new();
    for (target, err) in map_vld_error(error, schema, addressing, mapper) {
        match target {
            ValidationTarget::Form => out.form_errors.push(err),
            ValidationTarget::Field(id) => out.field_errors.push((id, err)),
        }
    }
    out
}

/// Converts a [`vld::form::VldServerError`] into [`SubmitErrors<String>`] for server-side
/// rejection transport.
///
/// - When `err.fields.is_empty()` (e.g., `VldServerError::internal("db down")`), pushes
///   `err.message` to `form_errors` (never returning an empty `SubmitErrors` for a non-empty
///   `err.message`).
/// - For each `field_err` in `err.fields`: empty `field` routes to `form_errors`, and
///   non-empty `field` routes to `external_path_errors`.
pub fn vld_server_error_to_submit_errors(err: &vld::form::VldServerError) -> SubmitErrors<String> {
    let mut out = SubmitErrors::new();
    if err.fields.is_empty() {
        if !err.message.is_empty() {
            out.form_errors.push(err.message.clone());
        }
        return out;
    }
    for field_err in &err.fields {
        if field_err.field.is_empty() {
            out.form_errors.push(field_err.message.clone());
        } else {
            out.external_path_errors
                .push((field_err.field.clone(), field_err.message.clone()));
        }
    }
    out
}

/// Resolves a [`vld::form::VldServerError`] directly against `schema` and `addressing`.
///
/// - When `err.fields.is_empty()` and `!err.message.is_empty()`, emits one root
///   [`DiagnosticRouteProvenance::FormRoot`] diagnostic carrying `err.message`.
/// - Each `field_err` with an empty `field` resolves to [`DiagnosticRouteProvenance::FormRoot`].
/// - Non-empty `field` strings are parsed via [`parse_external_path_string`] and resolved
///   against `schema` and `addressing`, failing closed to [`ValidationTarget::Form`].
pub fn map_vld_server_error<A, E, Mapper>(
    err: &vld::form::VldServerError,
    schema: &ExternalPathSchema,
    addressing: &A,
    mut mapper: Mapper,
) -> Vec<(ValidationTarget, E)>
where
    A: CollectionAddressing,
    Mapper: for<'d> FnMut(VldServerDiagnostic<'d>) -> E,
{
    if err.fields.is_empty() {
        if err.message.is_empty() {
            return Vec::new();
        }
        let resolved = ResolvedDiagnosticTarget::form_root();
        let target = resolved.target.clone();
        let diag = VldServerDiagnostic {
            field: "",
            message: err.message.as_str(),
            resolved,
        };
        return vec![(target, mapper(diag))];
    }

    err.fields
        .iter()
        .map(|field_err| {
            let resolved = if field_err.field.is_empty() {
                ResolvedDiagnosticTarget::form_root()
            } else if let Some(owned) = parse_external_path_string(&field_err.field) {
                let borrowed: Vec<_> = owned
                    .iter()
                    .map(OwnedExternalPathSegment::as_borrowed)
                    .collect();
                schema.resolve(&borrowed, addressing)
            } else {
                ResolvedDiagnosticTarget::unmapped()
            };
            let target = resolved.target.clone();
            let diag = VldServerDiagnostic {
                field: field_err.field.as_str(),
                message: field_err.message.as_str(),
                resolved,
            };
            (target, mapper(diag))
        })
        .collect()
}

type UnmappedReporter = dyn Fn(&[vld::error::PathSegment]) + 'static;
type FailureReporter = dyn Fn(&[vld::error::PathSegment], &TargetResolutionFailure) + 'static;

/// Extension methods registering `vld` form validators on [`FormCore`].
pub trait VldValidationExt<M, E> {
    /// Starts configuring a synchronous `vld` form validator.
    fn vld_validation(&mut self) -> VldRegistrationBuilder<'_, M, E>;
}

impl<M, E> VldValidationExt<M, E> for FormCore<M, E> {
    fn vld_validation(&mut self) -> VldRegistrationBuilder<'_, M, E> {
        VldRegistrationBuilder {
            form: self,
            triggers: ValidationTrigger::ALL,
            schema: ExternalPathSchema::new(),
            unmapped_reporter: None,
            failure_reporter: None,
        }
    }
}

/// Builder for registering one `vld` form validator on [`FormCore`].
pub struct VldRegistrationBuilder<'form, M, E> {
    form: &'form mut FormCore<M, E>,
    triggers: ValidationTrigger,
    schema: ExternalPathSchema,
    unmapped_reporter: Option<Box<UnmappedReporter>>,
    failure_reporter: Option<Box<FailureReporter>>,
}

impl<M, E> VldRegistrationBuilder<'_, M, E> {
    /// Sets the [`ValidationTrigger`] bitflags (defaults to [`ValidationTrigger::ALL`]).
    pub fn triggers(mut self, triggers: ValidationTrigger) -> Self {
        self.triggers = triggers;
        self
    }

    /// Sets the [`ExternalPathSchema`] used to route `vld` diagnostics.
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

    /// Registers a reporter invoked whenever an external `vld` path fails closed as unmapped.
    pub fn on_unmapped_path(
        mut self,
        reporter: impl Fn(&[vld::error::PathSegment]) + 'static,
    ) -> Self {
        self.unmapped_reporter = Some(Box::new(reporter));
        self
    }

    /// Registers a reporter invoked whenever collection target resolution fails closed.
    pub fn on_resolution_failure(
        mut self,
        reporter: impl Fn(&[vld::error::PathSegment], &TargetResolutionFailure) + 'static,
    ) -> Self {
        self.failure_reporter = Some(Box::new(reporter));
        self
    }

    /// Registers a runtime [`vld::schema::VldSchema`] validator (e.g., `vld::object(...)`).
    ///
    /// Serializes the form model via `serde_json::to_value` and validates via
    /// `vld_schema.parse_value(&val)`. Any serialization error synthesizes a root
    /// `IssueCode::SerializeError` targeting [`ValidationTarget::Form`].
    pub fn register_schema<S, Mapper>(self, vld_schema: S, mapper: Mapper) -> ValidatorId
    where
        S: vld::schema::VldSchema + 'static,
        M: serde::Serialize + 'static,
        E: 'static,
        Mapper: for<'d> Fn(VldDiagnostic<'d>) -> E + 'static,
    {
        let Self {
            form,
            triggers,
            schema,
            unmapped_reporter,
            failure_reporter,
        } = self;

        form.register_sync_form_validator(triggers, move |ctx| {
            let vld_err = match serde_json::to_value(ctx.form()) {
                Ok(val) => match vld_schema.parse_value(&val) {
                    Ok(_) => return Vec::new(),
                    Err(err) => err,
                },
                Err(ser_err) => serialize_error_to_vld_error(ser_err),
            };

            map_vld_error_with_hooks(
                &vld_err,
                &schema,
                ctx.collections(),
                |path| {
                    if let Some(cb) = unmapped_reporter.as_deref() {
                        cb(path);
                    }
                },
                |path, reason| {
                    if let Some(cb) = failure_reporter.as_deref() {
                        cb(path, reason);
                    }
                },
                &mapper,
            )
        })
    }

    /// Registers a macro/derive [`vld::schema::VldParse`] validator (`vld::schema!` or
    /// `#[derive(vld::Validate)]`).
    ///
    /// Serializes the form model via `serde_json::to_value` and validates via
    /// `S::vld_parse_value(&val)`. Any serialization error synthesizes a root
    /// `IssueCode::SerializeError` targeting [`ValidationTarget::Form`].
    pub fn register_parse<S, Mapper>(self, mapper: Mapper) -> ValidatorId
    where
        S: vld::schema::VldParse + 'static,
        M: serde::Serialize + 'static,
        E: 'static,
        Mapper: for<'d> Fn(VldDiagnostic<'d>) -> E + 'static,
    {
        let Self {
            form,
            triggers,
            schema,
            unmapped_reporter,
            failure_reporter,
        } = self;

        form.register_sync_form_validator(triggers, move |ctx| {
            let vld_err = match serde_json::to_value(ctx.form()) {
                Ok(val) => match S::vld_parse_value(&val) {
                    Ok(_) => return Vec::new(),
                    Err(err) => err,
                },
                Err(ser_err) => serialize_error_to_vld_error(ser_err),
            };

            map_vld_error_with_hooks(
                &vld_err,
                &schema,
                ctx.collections(),
                |path| {
                    if let Some(cb) = unmapped_reporter.as_deref() {
                        cb(path);
                    }
                },
                |path, reason| {
                    if let Some(cb) = failure_reporter.as_deref() {
                        cb(path, reason);
                    }
                },
                &mapper,
            )
        })
    }
}

impl<M> VldRegistrationBuilder<'_, M, String> {
    /// Registers a runtime [`vld::schema::VldSchema`] validator mapping each diagnostic to
    /// `diagnostic.message().to_string()`.
    pub fn register_schema_string_errors<S>(self, vld_schema: S) -> ValidatorId
    where
        S: vld::schema::VldSchema + 'static,
        M: serde::Serialize + 'static,
    {
        self.register_schema(vld_schema, |diag| diag.message().to_string())
    }

    /// Registers a macro/derive [`vld::schema::VldParse`] validator mapping each diagnostic to
    /// `diagnostic.message().to_string()`.
    pub fn register_parse_string_errors<S>(self) -> ValidatorId
    where
        S: vld::schema::VldParse + 'static,
        M: serde::Serialize + 'static,
    {
        self.register_parse::<S, _>(|diag| diag.message().to_string())
    }
}

fn serialize_error_to_vld_error(err: serde_json::Error) -> vld::error::VldError {
    vld::error::VldError::from_code(vld::error::IssueCode::SerializeError {
        detail: err.to_string(),
    })
}
