//! Unified arbitrary-depth external path resolver failing closed to [`ValidationTarget::Form`].

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::identity::{CollectionItemId, FieldIdentity, FieldKey, IdentitySegment};
use crate::path::{EnumerableStaticFields, ExternalPathSegment, FieldPath};
use crate::store::{CapturedCollectionAddressing, CollectionRegistry};
use crate::validation::ValidationTarget;

/// Failure detail explaining why a collection path could not resolve to a live or captured item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TargetResolutionFailure {
    /// The addressed collection container is not currently tracked.
    UntrackedCollection {
        /// The collection container identity that was missing.
        collection: FieldIdentity,
    },
    /// The external index was out of bounds for the tracked collection.
    IndexOutOfBounds {
        /// The collection container identity.
        collection: FieldIdentity,
        /// The external index from the diagnostic.
        index: usize,
        /// The tracked length of the collection.
        len: usize,
    },
    /// An index segment appeared where no collection schema was registered.
    UnexpectedIndex {
        /// The path accumulated before the unexpected index.
        at: FieldIdentity,
        /// The unexpected index.
        index: usize,
    },
}

/// Provenance explaining how an external diagnostic path was routed to its [`ValidationTarget`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DiagnosticRouteProvenance {
    /// Empty external path targeting the form root directly.
    FormRoot,
    /// Resolved to a registered static field path.
    ResolvedStaticField,
    /// Resolved through one or more collection indices to a live or captured [`CollectionItemId`].
    ResolvedCollectionTarget,
    /// No registered field/schema matched the external path; failed closed to form root.
    UnmappedDiagnostic,
    /// Multiple conflicting rules matched the external path; failed closed to form root.
    AmbiguousMatchingRules,
    /// Collection schema matched, but live/captured addressing failed; failed closed to form root.
    UnresolvedTarget(TargetResolutionFailure),
}

/// Result of resolving an external diagnostic path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedDiagnosticTarget {
    /// Final target (`ValidationTarget::Form` on any failure).
    pub target: ValidationTarget,
    /// Routing provenance for auditing, telemetry, or custom error mappers.
    pub provenance: DiagnosticRouteProvenance,
}

impl ResolvedDiagnosticTarget {
    /// Creates a form-root resolution.
    pub fn form_root() -> Self {
        Self {
            target: ValidationTarget::Form,
            provenance: DiagnosticRouteProvenance::FormRoot,
        }
    }

    /// Creates a fail-closed unmapped resolution targeting [`ValidationTarget::Form`].
    pub fn unmapped() -> Self {
        Self {
            target: ValidationTarget::Form,
            provenance: DiagnosticRouteProvenance::UnmappedDiagnostic,
        }
    }

    /// Creates a fail-closed ambiguous resolution targeting [`ValidationTarget::Form`].
    pub fn ambiguous() -> Self {
        Self {
            target: ValidationTarget::Form,
            provenance: DiagnosticRouteProvenance::AmbiguousMatchingRules,
        }
    }

    /// Creates a fail-closed unresolved collection target targeting [`ValidationTarget::Form`].
    pub fn unresolved(failure: TargetResolutionFailure) -> Self {
        Self {
            target: ValidationTarget::Form,
            provenance: DiagnosticRouteProvenance::UnresolvedTarget(failure),
        }
    }
}

/// Read-only view of collection item addressing (implemented by both live [`CollectionRegistry`]
/// and run-start [`CapturedCollectionAddressing`]).
pub trait CollectionAddressing {
    /// Returns `true` if `collection` is tracked.
    fn contains_collection(&self, collection: &FieldIdentity) -> bool;

    /// Returns the number of items in `collection`, if tracked.
    fn collection_len(&self, collection: &FieldIdentity) -> Option<usize>;

    /// Returns the [`CollectionItemId`] at `index` inside `collection`, if tracked and in bounds.
    fn item_id_at(&self, collection: &FieldIdentity, index: usize) -> Option<CollectionItemId>;
}

impl CollectionAddressing for CollectionRegistry {
    fn contains_collection(&self, collection: &FieldIdentity) -> bool {
        self.contains_collection(collection)
    }

    fn collection_len(&self, collection: &FieldIdentity) -> Option<usize> {
        self.live_ids(collection).map(<[CollectionItemId]>::len)
    }

    fn item_id_at(&self, collection: &FieldIdentity, index: usize) -> Option<CollectionItemId> {
        self.item_id_at(collection, index)
    }
}

impl CollectionAddressing for CapturedCollectionAddressing {
    fn contains_collection(&self, collection: &FieldIdentity) -> bool {
        self.contains_collection(collection)
    }

    fn collection_len(&self, collection: &FieldIdentity) -> Option<usize> {
        self.len(collection)
    }

    fn item_id_at(&self, collection: &FieldIdentity, index: usize) -> Option<CollectionItemId> {
        self.item_id_at(collection, index)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FieldSchemaNode {
    internal_key: FieldKey,
    nested_struct: Option<ExternalPathSchema>,
    collection_item: Option<ExternalPathSchema>,
}

/// Declarative, arbitrary-depth schema mapping external diagnostic field/index segments
/// onto typed internal [`FieldIdentity`] paths.
///
/// Any segment not registered in the schema fails closed to [`ValidationTarget::Form`] with
/// [`DiagnosticRouteProvenance::UnmappedDiagnostic`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExternalPathSchema {
    fields: BTreeMap<String, FieldSchemaNode>,
    exact_overrides: BTreeMap<Vec<String>, FieldIdentity>,
}

impl ExternalPathSchema {
    /// Creates an empty strict schema.
    pub fn new() -> Self {
        Self::default()
    }

    /// Populates direct fields from `M::static_field_entries()`, mapping both `rust_ident` and
    /// rendered `field_name` (when distinct) to each field's static [`FieldIdentity`].
    pub fn derived<M: EnumerableStaticFields>() -> Self {
        let mut schema = Self::new();
        for entry in M::static_field_entries() {
            let key = FieldKey::Static(entry.rust_ident);
            schema.fields.insert(
                entry.rust_ident.to_string(),
                FieldSchemaNode {
                    internal_key: key.clone(),
                    nested_struct: None,
                    collection_item: None,
                },
            );
            if entry.field_name != entry.rust_ident {
                schema.fields.insert(
                    entry.field_name.to_string(),
                    FieldSchemaNode {
                        internal_key: key,
                        nested_struct: None,
                        collection_item: None,
                    },
                );
            }
        }
        schema
    }

    /// Registers a leaf field mapping `external_name -> internal_key`.
    pub fn with_field(
        mut self,
        external_name: impl Into<String>,
        internal_key: impl Into<FieldKey>,
    ) -> Self {
        let ext = external_name.into();
        let entry = self
            .fields
            .entry(ext)
            .or_insert_with(|| FieldSchemaNode {
                internal_key: internal_key.into(),
                nested_struct: None,
                collection_item: None,
            });
        let _ = entry;
        self
    }

    /// Registers an exact non-collection static path override from a typed [`FieldPath`].
    pub fn with_exact_field<M, V>(
        mut self,
        external_segments: impl IntoIterator<Item = impl Into<String>>,
        path: &FieldPath<M, V>,
    ) -> Self {
        let key: Vec<String> = external_segments.into_iter().map(Into::into).collect();
        self.exact_overrides.insert(key, path.identity().clone());
        self
    }

    /// Registers a nested struct field whose children follow `nested_schema`.
    pub fn with_nested(
        mut self,
        external_name: impl Into<String>,
        nested_schema: ExternalPathSchema,
    ) -> Self {
        let ext = external_name.into();
        let internal_key = self
            .fields
            .get(&ext)
            .map(|n| n.internal_key.clone())
            .unwrap_or_else(|| FieldKey::from(ext.clone()));
        let node = self.fields.entry(ext).or_insert_with(|| FieldSchemaNode {
            internal_key,
            nested_struct: None,
            collection_item: None,
        });
        node.nested_struct = Some(nested_schema);
        self
    }

    /// Registers a collection field whose items follow `item_schema` (supporting arbitrary nesting).
    pub fn with_collection(
        mut self,
        external_name: impl Into<String>,
        item_schema: ExternalPathSchema,
    ) -> Self {
        let ext = external_name.into();
        let internal_key = self
            .fields
            .get(&ext)
            .map(|n| n.internal_key.clone())
            .unwrap_or_else(|| FieldKey::from(ext.clone()));
        let node = self.fields.entry(ext).or_insert_with(|| FieldSchemaNode {
            internal_key,
            nested_struct: None,
            collection_item: None,
        });
        node.collection_item = Some(item_schema);
        self
    }

    /// Registers a collection field with an explicit external -> internal key rename.
    pub fn with_renamed_collection(
        mut self,
        external_name: impl Into<String>,
        internal_key: impl Into<FieldKey>,
        item_schema: ExternalPathSchema,
    ) -> Self {
        self.fields.insert(
            external_name.into(),
            FieldSchemaNode {
                internal_key: internal_key.into(),
                nested_struct: None,
                collection_item: Some(item_schema),
            },
        );
        self
    }

    /// Resolves `segments` step-by-step against `addressing`, failing closed to
    /// [`ValidationTarget::Form`] on any unmapped or out-of-bounds segment.
    pub fn resolve<A: CollectionAddressing>(
        &self,
        segments: &[ExternalPathSegment<'_>],
        addressing: &A,
    ) -> ResolvedDiagnosticTarget {
        resolve_external_path(self, segments, addressing)
    }
}

/// Resolves arbitrary-depth [`ExternalPathSegment`]s against `schema` and `addressing`.
///
/// Always fails closed to [`ValidationTarget::Form`] with detailed [`DiagnosticRouteProvenance`].
pub fn resolve_external_path<A: CollectionAddressing>(
    schema: &ExternalPathSchema,
    segments: &[ExternalPathSegment<'_>],
    addressing: &A,
) -> ResolvedDiagnosticTarget {
    if segments.is_empty() {
        return ResolvedDiagnosticTarget::form_root();
    }

    // Check exact static overrides if every segment is a `Field`.
    if segments
        .iter()
        .all(|s| matches!(s, ExternalPathSegment::Field(_)))
    {
        let exact_key: Vec<String> = segments
            .iter()
            .filter_map(|s| match s {
                ExternalPathSegment::Field(name) => Some((*name).to_string()),
                ExternalPathSegment::Index(_) => None,
            })
            .collect();
        if let Some(identity) = schema.exact_overrides.get(&exact_key) {
            return ResolvedDiagnosticTarget {
                target: ValidationTarget::Field(identity.clone()),
                provenance: DiagnosticRouteProvenance::ResolvedStaticField,
            };
        }
    }

    let mut current_schema: Option<&ExternalPathSchema> = Some(schema);
    let mut active_node: Option<&FieldSchemaNode> = None;
    let mut resolved_segments: Vec<IdentitySegment> = Vec::with_capacity(segments.len());
    let mut traversed_collection = false;

    for segment in segments {
        match segment {
            ExternalPathSegment::Field(name) => {
                let Some(obj_schema) = current_schema else {
                    return ResolvedDiagnosticTarget::unmapped();
                };
                let Some(node) = obj_schema.fields.get(*name) else {
                    return ResolvedDiagnosticTarget::unmapped();
                };
                resolved_segments.push(IdentitySegment::Field(node.internal_key.clone()));
                active_node = Some(node);
                current_schema = node.nested_struct.as_ref();
            }
            ExternalPathSegment::Index(idx) => {
                let Some(node) = active_node else {
                    return ResolvedDiagnosticTarget::unresolved(
                        TargetResolutionFailure::UnexpectedIndex {
                            at: FieldIdentity::from_segments(resolved_segments),
                            index: *idx,
                        },
                    );
                };
                let Some(item_schema) = node.collection_item.as_ref() else {
                    return ResolvedDiagnosticTarget::unmapped();
                };
                let collection_id = FieldIdentity::from_segments(resolved_segments.clone());
                let Some(len) = addressing.collection_len(&collection_id) else {
                    return ResolvedDiagnosticTarget::unresolved(
                        TargetResolutionFailure::UntrackedCollection {
                            collection: collection_id,
                        },
                    );
                };
                let Some(item_id) = addressing.item_id_at(&collection_id, *idx) else {
                    return ResolvedDiagnosticTarget::unresolved(
                        TargetResolutionFailure::IndexOutOfBounds {
                            collection: collection_id,
                            index: *idx,
                            len,
                        },
                    );
                };
                resolved_segments.push(IdentitySegment::Item(item_id));
                traversed_collection = true;
                active_node = None;
                current_schema = Some(item_schema);
            }
        }
    }

    ResolvedDiagnosticTarget {
        target: ValidationTarget::Field(FieldIdentity::from_segments(resolved_segments)),
        provenance: if traversed_collection {
            DiagnosticRouteProvenance::ResolvedCollectionTarget
        } else {
            DiagnosticRouteProvenance::ResolvedStaticField
        },
    }
}

/// Owned external path segment for server/submit error transport.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum OwnedExternalPathSegment {
    /// Named field segment.
    Field(String),
    /// Zero-based collection index.
    Index(usize),
}

impl OwnedExternalPathSegment {
    /// Borrows this segment as an [`ExternalPathSegment`].
    pub fn as_borrowed(&self) -> ExternalPathSegment<'_> {
        match self {
            Self::Field(s) => ExternalPathSegment::Field(s.as_str()),
            Self::Index(i) => ExternalPathSegment::Index(*i),
        }
    }
}

/// Parses a conventional dot/bracket external path string (e.g. `"items[0].sub[1].label"`)
/// into [`OwnedExternalPathSegment`]s. Returns `None` on malformed bracket syntax.
pub fn parse_external_path_string(raw: &str) -> Option<Vec<OwnedExternalPathSegment>> {
    if raw.is_empty() {
        return Some(Vec::new());
    }
    let bytes = raw.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();

    while i < bytes.len() {
        match bytes[i] {
            b'.' => {
                if i == 0 || i + 1 == bytes.len() {
                    return None;
                }
                i += 1;
            }
            b'[' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != b']' {
                    i += 1;
                }
                if i >= bytes.len() || i == start {
                    return None;
                }
                let digits = &raw[start..i];
                let idx = digits.parse::<usize>().ok()?;
                out.push(OwnedExternalPathSegment::Index(idx));
                i += 1; // consume ']'
            }
            _ => {
                let start = i;
                while i < bytes.len() && bytes[i] != b'.' && bytes[i] != b'[' {
                    if bytes[i] == b']' {
                        return None;
                    }
                    i += 1;
                }
                if i == start {
                    return None;
                }
                out.push(OwnedExternalPathSegment::Field(raw[start..i].to_string()));
            }
        }
    }

    Some(out)
}
