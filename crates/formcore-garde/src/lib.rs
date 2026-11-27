#![forbid(unsafe_code)]

//! Renderer-agnostic `garde` `0.23` validation adapter for [`formcore`].
//!
//! Features:
//! - Sound `garde::Path` parsing verified strictly by rebuilding via public
//!   `garde::Path::empty().join(...)` and checking `rebuilt == *path` (rejecting `Key("0")`
//!   and `Key("[0]")` spoofing without touching `#[doc(hidden)] __iter`).
//! - Transparent `garde::error::NoKey` normalization for `Option<T>` under `#[garde(inner(...))]`
//!   as well as direct `#[garde(dive)]`.
//! - Arbitrary-depth nested collection resolution against both live [`formcore::CollectionRegistry`]
//!   (sync validation) and run-start [`formcore::CapturedCollectionAddressing`] (async validation).
//! - Fail-closed fallback to [`ValidationTarget::Form`] with [`DiagnosticRouteProvenance`].

use formcore::{
    CollectionAddressing, DiagnosticRouteProvenance, EnumerableStaticFields, ExternalPathSchema,
    FormCore, FormValidatorContext, OwnedExternalPathSegment, ResolvedDiagnosticTarget,
    TargetResolutionFailure, ValidationTarget, ValidationTrigger, ValidatorId,
    parse_external_path_string,
};

/// One segment in an explicit [`GardePathPattern`].
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum GardePatternSegment {
    /// Named string key joined via `garde::Path::join(&str)`.
    Key(String),
    /// Dynamic zero-based collection index slot joined via `garde::Path::join(usize)`.
    IndexSlot,
    /// `garde::error::NoKey` wrapper slot (e.g., `Option<T>` under `#[garde(inner(...))]`).
    NoKey,
}

/// Explicit structural `garde::Path` pattern supporting arbitrary nesting depth and `NoKey` slots.
///
/// Matching extracts candidate numeric indices from `path.to_string()`, rebuilds a candidate
/// [`garde::Path`] via public `Path::empty().join(...)`, and accepts strictly when
/// `rebuilt == *path`.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct GardePathPattern {
    segments: Vec<GardePatternSegment>,
}

impl GardePathPattern {
    /// Creates an empty pattern.
    pub fn new() -> Self {
        Self {
            segments: Vec::new(),
        }
    }

    /// Appends a named key segment.
    pub fn key(mut self, name: impl Into<String>) -> Self {
        self.segments.push(GardePatternSegment::Key(name.into()));
        self
    }

    /// Appends a dynamic collection index slot.
    pub fn index(mut self) -> Self {
        self.segments.push(GardePatternSegment::IndexSlot);
        self
    }

    /// Appends a `garde::error::NoKey` slot (used by `#[garde(inner(...))]` on `Option<T>`).
    pub fn no_key(mut self) -> Self {
        self.segments.push(GardePatternSegment::NoKey);
        self
    }

    /// Returns the pattern segments.
    pub fn segments(&self) -> &[GardePatternSegment] {
        &self.segments
    }

    /// Builds a concrete [`garde::Path`] by substituting `indices` into each [`GardePatternSegment::IndexSlot`].
    pub fn build_path(&self, indices: &[usize]) -> Option<garde::Path> {
        let mut path = garde::Path::empty();
        let mut idx_cursor = 0usize;
        for seg in &self.segments {
            match seg {
                GardePatternSegment::Key(k) => {
                    path = path.join(k.as_str());
                }
                GardePatternSegment::IndexSlot => {
                    let idx = *indices.get(idx_cursor)?;
                    idx_cursor += 1;
                    path = path.join(idx);
                }
                GardePatternSegment::NoKey => {
                    path = path.join(garde::error::NoKey::default());
                }
            }
        }
        if idx_cursor != indices.len() {
            return None;
        }
        Some(path)
    }

    /// Attempts to match `path` against this pattern, verifying structural [`garde::Path::eq`].
    ///
    /// On match, returns normalized [`OwnedExternalPathSegment`]s (with `NoKey` slots stripped).
    pub fn match_path(&self, path: &garde::Path) -> Option<Vec<OwnedExternalPathSegment>> {
        if path.len() != self.segments.len() {
            return None;
        }
        let slot_count = self
            .segments
            .iter()
            .filter(|s| matches!(s, GardePatternSegment::IndexSlot))
            .count();

        if slot_count == 0 {
            let rebuilt = self.build_path(&[])?;
            if rebuilt == *path {
                return Some(self.to_external_segments(&[]));
            }
            return None;
        }

        // Extract candidate numeric tokens from Display output; structural Path::eq is authoritative.
        let display = path.to_string();
        let candidates: Vec<usize> = display
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .filter_map(|digits| digits.parse::<usize>().ok())
            .collect();

        if candidates.len() < slot_count {
            return None;
        }

        // Ordered subsequence selection of `slot_count` numbers from `candidates`.
        let mut chosen = Vec::with_capacity(slot_count);
        if self.search_indices(&candidates, 0, slot_count, &mut chosen, path) {
            return Some(self.to_external_segments(&chosen));
        }
        None
    }

    fn search_indices(
        &self,
        candidates: &[usize],
        start: usize,
        remaining: usize,
        chosen: &mut Vec<usize>,
        target: &garde::Path,
    ) -> bool {
        if remaining == 0 {
            return self
                .build_path(chosen)
                .is_some_and(|rebuilt| rebuilt == *target);
        }
        if candidates.len().saturating_sub(start) < remaining {
            return false;
        }
        for i in start..=(candidates.len() - remaining) {
            chosen.push(candidates[i]);
            if self.search_indices(candidates, i + 1, remaining - 1, chosen, target) {
                return true;
            }
            chosen.pop();
        }
        false
    }

    fn to_external_segments(&self, indices: &[usize]) -> Vec<OwnedExternalPathSegment> {
        let mut out = Vec::new();
        let mut idx_cursor = 0usize;
        for seg in &self.segments {
            match seg {
                GardePatternSegment::Key(k) => {
                    out.push(OwnedExternalPathSegment::Field(k.clone()));
                }
                GardePatternSegment::IndexSlot => {
                    out.push(OwnedExternalPathSegment::Index(indices[idx_cursor]));
                    idx_cursor += 1;
                }
                GardePatternSegment::NoKey => {}
            }
        }
        out
    }
}

impl Default for GardePathPattern {
    fn default() -> Self {
        Self::new()
    }
}

/// Extracts verified [`OwnedExternalPathSegment`]s from an arbitrary `garde::Path` using ONLY
/// public `garde::Path` constructors and structural `PartialEq` (`rebuilt == *path`).
///
/// - Handles arbitrary nesting depth (`items[0].sub[1].tags[2].label`).
/// - Transparently normalizes `garde::error::NoKey` slots produced by `Option<T>` under
///   `#[garde(inner(...))]` (verified via `rebuilt == *path`).
/// - Rejects `Key("0")` or `Key("[0]")` spoofing as indices because `Path::join("0") != Path::join(0usize)`.
pub fn extract_verified_garde_segments(path: &garde::Path) -> Option<Vec<OwnedExternalPathSegment>> {
    if path.is_empty() {
        return Some(Vec::new());
    }

    let display = path.to_string();

    // Fast path: check if the entire display string is a single Key component (catches e.g. Key("[0]") or Key("a.b")).
    if path.len() == 1 && garde::Path::empty().join(display.as_str()) == *path {
        return Some(vec![OwnedExternalPathSegment::Field(display)]);
    }

    let parsed = parse_external_path_string(&display)?;
    if parsed.is_empty() {
        return None;
    }

    if path.len() == parsed.len() {
        if rebuild_path_without_no_key(&parsed) == *path {
            return Some(parsed);
        }
        // Fallback: if some bracketed token was actually a Key, try treating digits after dots as keys.
        return None;
    }

    // Handle `garde::error::NoKey` slots (e.g., `Option<Vec<Item>>` under `#[garde(inner(dive))]`).
    if path.len() > parsed.len() {
        let extra_no_keys = path.len() - parsed.len();
        // Bound combinatorial search defensively against pathological inputs.
        if extra_no_keys <= 6 && parsed.len() <= 32 {
            let mut no_key_positions = Vec::with_capacity(extra_no_keys);
            if search_no_key_insertions(
                &parsed,
                0,
                extra_no_keys,
                &mut no_key_positions,
                path,
            ) {
                return Some(parsed);
            }
        }
    }

    None
}

fn rebuild_path_without_no_key(segments: &[OwnedExternalPathSegment]) -> garde::Path {
    let mut path = garde::Path::empty();
    for seg in segments {
        path = match seg {
            OwnedExternalPathSegment::Field(name) => path.join(name.as_str()),
            OwnedExternalPathSegment::Index(idx) => path.join(*idx),
        };
    }
    path
}

fn rebuild_path_with_no_keys(
    segments: &[OwnedExternalPathSegment],
    no_key_positions: &[usize],
) -> garde::Path {
    let mut path = garde::Path::empty();
    let mut nk_cursor = 0usize;
    for (pos, seg) in segments.iter().enumerate() {
        while nk_cursor < no_key_positions.len() && no_key_positions[nk_cursor] == pos {
            path = path.join(garde::error::NoKey::default());
            nk_cursor += 1;
        }
        path = match seg {
            OwnedExternalPathSegment::Field(name) => path.join(name.as_str()),
            OwnedExternalPathSegment::Index(idx) => path.join(*idx),
        };
    }
    while nk_cursor < no_key_positions.len() {
        path = path.join(garde::error::NoKey::default());
        nk_cursor += 1;
    }
    path
}

fn search_no_key_insertions(
    segments: &[OwnedExternalPathSegment],
    min_pos: usize,
    remaining: usize,
    chosen: &mut Vec<usize>,
    target: &garde::Path,
) -> bool {
    if remaining == 0 {
        return rebuild_path_with_no_keys(segments, chosen) == *target;
    }
    for pos in min_pos..=segments.len() {
        chosen.push(pos);
        if search_no_key_insertions(segments, pos, remaining - 1, chosen, target) {
            return true;
        }
        chosen.pop();
    }
    false
}

/// Borrowed `garde` diagnostic paired with its resolved [`formcore`] target and provenance.
#[derive(Clone, Debug)]
pub struct GardeDiagnostic<'a> {
    path: &'a garde::Path,
    error: &'a garde::Error,
    resolved: ResolvedDiagnosticTarget,
}

impl<'a> GardeDiagnostic<'a> {
    /// Original `garde::Path` emitted by `garde::Report`.
    pub fn path(&self) -> &'a garde::Path {
        self.path
    }

    /// Original `garde::Error` emitted by `garde::Report`.
    pub fn error(&self) -> &'a garde::Error {
        self.error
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

/// Resolves a single `garde::Path` against `schema`, optional explicit `patterns`, and
/// `addressing` (either live [`formcore::CollectionRegistry`] or run-start
/// [`formcore::CapturedCollectionAddressing`]).
pub fn resolve_garde_path<A: CollectionAddressing>(
    path: &garde::Path,
    schema: &ExternalPathSchema,
    patterns: &[GardePathPattern],
    addressing: &A,
) -> ResolvedDiagnosticTarget {
    if path.is_empty() {
        return ResolvedDiagnosticTarget::form_root();
    }

    if !patterns.is_empty() {
        let mut matched: Vec<Vec<OwnedExternalPathSegment>> = Vec::new();
        for pattern in patterns {
            if let Some(segs) = pattern.match_path(path) {
                matched.push(segs);
            }
        }
        if matched.len() > 1 {
            return ResolvedDiagnosticTarget::ambiguous();
        }
        if let Some(segs) = matched.into_iter().next() {
            let borrowed: Vec<_> = segs.iter().map(OwnedExternalPathSegment::as_borrowed).collect();
            return schema.resolve(&borrowed, addressing);
        }
    }

    let Some(verified_segs) = extract_verified_garde_segments(path) else {
        return ResolvedDiagnosticTarget::unmapped();
    };
    let borrowed: Vec<_> = verified_segs
        .iter()
        .map(OwnedExternalPathSegment::as_borrowed)
        .collect();
    schema.resolve(&borrowed, addressing)
}

/// Maps an entire `garde::Report` into `formcore` `(ValidationTarget, E)` diagnostics using any
/// [`CollectionAddressing`] (live registry for sync, or [`formcore::CapturedCollectionAddressing`]
/// captured at run-start for async validation).
pub fn map_garde_report<A, E, Mapper>(
    report: &garde::Report,
    schema: &ExternalPathSchema,
    patterns: &[GardePathPattern],
    addressing: &A,
    mut mapper: Mapper,
) -> Vec<(ValidationTarget, E)>
where
    A: CollectionAddressing,
    Mapper: for<'d> FnMut(GardeDiagnostic<'d>) -> E,
{
    report
        .iter()
        .map(|(path, error)| {
            let resolved = resolve_garde_path(path, schema, patterns, addressing);
            let target = resolved.target.clone();
            let diag = GardeDiagnostic {
                path,
                error,
                resolved,
            };
            (target, mapper(diag))
        })
        .collect()
}

type UnmappedReporter = dyn Fn(&garde::Path) + 'static;
type FailureReporter = dyn Fn(&garde::Path, &TargetResolutionFailure) + 'static;

/// Extension methods registering `garde` form validators on [`FormCore`].
pub trait GardeValidationExt<M, E> {
    /// Starts configuring a synchronous `garde` form validator.
    fn garde_validation(&mut self) -> GardeValidationBuilder<'_, M, E>;
}

impl<M, E> GardeValidationExt<M, E> for FormCore<M, E> {
    fn garde_validation(&mut self) -> GardeValidationBuilder<'_, M, E> {
        GardeValidationBuilder {
            form: self,
            triggers: ValidationTrigger::ALL,
            schema: ExternalPathSchema::new(),
            patterns: Vec::new(),
            unmapped_reporter: None,
            failure_reporter: None,
        }
    }
}

/// Builder for registering one `garde` form validator on [`FormCore`].
pub struct GardeValidationBuilder<'form, M, E> {
    form: &'form mut FormCore<M, E>,
    triggers: ValidationTrigger,
    schema: ExternalPathSchema,
    patterns: Vec<GardePathPattern>,
    unmapped_reporter: Option<Box<UnmappedReporter>>,
    failure_reporter: Option<Box<FailureReporter>>,
}

impl<M, E> GardeValidationBuilder<'_, M, E> {
    /// Sets the [`ValidationTrigger`] bitflags (defaults to [`ValidationTrigger::ALL`]).
    pub fn triggers(mut self, triggers: ValidationTrigger) -> Self {
        self.triggers = triggers;
        self
    }

    /// Sets the [`ExternalPathSchema`] used to route `garde` diagnostics.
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

    /// Adds an explicit [`GardePathPattern`] for matching custom or `NoKey`-wrapped paths.
    pub fn with_pattern(mut self, pattern: GardePathPattern) -> Self {
        self.patterns.push(pattern);
        self
    }

    /// Registers a reporter invoked whenever an external `garde::Path` fails closed as unmapped.
    pub fn on_unmapped_path(mut self, reporter: impl Fn(&garde::Path) + 'static) -> Self {
        self.unmapped_reporter = Some(Box::new(reporter));
        self
    }

    /// Registers a reporter invoked whenever collection target resolution fails closed.
    pub fn on_resolution_failure(
        mut self,
        reporter: impl Fn(&garde::Path, &TargetResolutionFailure) + 'static,
    ) -> Self {
        self.failure_reporter = Some(Box::new(reporter));
        self
    }

    /// Registers the synchronous `garde` validator for models with `garde::Validate<Context = ()>`.
    pub fn register<Mapper>(self, mapper: Mapper) -> ValidatorId
    where
        M: garde::Validate<Context = ()> + 'static,
        E: 'static,
        Mapper: for<'d> Fn(GardeDiagnostic<'d>) -> E + 'static,
    {
        let Self {
            form,
            triggers,
            schema,
            patterns,
            unmapped_reporter,
            failure_reporter,
        } = self;

        form.register_sync_form_validator(triggers, move |ctx| {
            let Err(report) = garde::Validate::validate(ctx.form()) else {
                return Vec::new();
            };
            map_garde_report(
                &report,
                &schema,
                &patterns,
                ctx.collections(),
                |diag| {
                    report_provenance(
                        &diag,
                        unmapped_reporter.as_deref(),
                        failure_reporter.as_deref(),
                    );
                    mapper(diag)
                },
            )
        })
    }

    /// Registers a context-aware synchronous `garde` validator.
    pub fn register_with_context<ContextProvider, Mapper>(
        self,
        context_provider: ContextProvider,
        mapper: Mapper,
    ) -> ValidatorId
    where
        M: garde::Validate + 'static,
        E: 'static,
        ContextProvider: for<'c> Fn(&FormValidatorContext<'c, M>) -> M::Context + 'static,
        Mapper: for<'d> Fn(GardeDiagnostic<'d>) -> E + 'static,
    {
        let Self {
            form,
            triggers,
            schema,
            patterns,
            unmapped_reporter,
            failure_reporter,
        } = self;

        form.register_sync_form_validator(triggers, move |ctx| {
            let garde_ctx = context_provider(ctx);
            let Err(report) = garde::Validate::validate_with(ctx.form(), &garde_ctx) else {
                return Vec::new();
            };
            map_garde_report(
                &report,
                &schema,
                &patterns,
                ctx.collections(),
                |diag| {
                    report_provenance(
                        &diag,
                        unmapped_reporter.as_deref(),
                        failure_reporter.as_deref(),
                    );
                    mapper(diag)
                },
            )
        })
    }
}

impl<M> GardeValidationBuilder<'_, M, String> {
    /// Registers a `garde` validator mapping each diagnostic to `diagnostic.error().to_string()`.
    pub fn register_string_errors(self) -> ValidatorId
    where
        M: garde::Validate<Context = ()> + 'static,
    {
        self.register(|diag| diag.error().to_string())
    }

    /// Registers a context-aware `garde` validator mapping each diagnostic to `String`.
    pub fn register_string_errors_with_context<ContextProvider>(
        self,
        context_provider: ContextProvider,
    ) -> ValidatorId
    where
        M: garde::Validate + 'static,
        ContextProvider: for<'c> Fn(&FormValidatorContext<'c, M>) -> M::Context + 'static,
    {
        self.register_with_context(context_provider, |diag| diag.error().to_string())
    }
}

fn report_provenance(
    diag: &GardeDiagnostic<'_>,
    unmapped: Option<&UnmappedReporter>,
    failure: Option<&FailureReporter>,
) {
    match diag.provenance() {
        DiagnosticRouteProvenance::UnmappedDiagnostic => {
            if let Some(cb) = unmapped {
                cb(diag.path());
            }
        }
        DiagnosticRouteProvenance::UnresolvedTarget(reason) => {
            if let Some(cb) = failure {
                cb(diag.path(), reason);
            }
        }
        _ => {}
    }
}
