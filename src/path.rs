//! Typed total (`FieldPath`) and fallible nested (`ItemPath`) field accessors.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use crate::identity::{CollectionItemId, FieldIdentity, FieldKey};
use crate::store::CollectionRegistry;

/// One segment of an external validation or server error path.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ExternalPathSegment<'a> {
    /// Named field or key segment.
    Field(&'a str),
    /// Zero-based collection element index.
    Index(usize),
}

/// Structural step tag enabling `PartialEq` across composed [`FieldPath`] instances
/// without `unsafe` code.
#[derive(Clone, Debug)]
pub enum AccessorStepTag {
    /// Function pointer addresses `(get, get_mut)` for a direct field accessor.
    Direct(usize, usize),
    /// Address of a static fallback value passed to [`FieldPath::or`].
    Fallback(usize),
    /// Unique pointer-identity tag for custom closure accessors.
    Opaque(Arc<()>),
}

impl PartialEq for AccessorStepTag {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Direct(a1, a2), Self::Direct(b1, b2)) => a1 == b1 && a2 == b2,
            (Self::Fallback(a), Self::Fallback(b)) => a == b,
            (Self::Opaque(a), Self::Opaque(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Eq for AccessorStepTag {}

type SharedGet<M, V> = Arc<dyn for<'a> Fn(&'a M) -> &'a V + Send + Sync + 'static>;
type SharedGetMut<M, V> = Arc<dyn for<'a> Fn(&'a mut M) -> &'a mut V + Send + Sync + 'static>;

enum FieldPathRepr<M, V> {
    Direct {
        get: fn(&M) -> &V,
        get_mut: fn(&mut M) -> &mut V,
    },
    Composed {
        get: SharedGet<M, V>,
        get_mut: SharedGetMut<M, V>,
        steps: Arc<[AccessorStepTag]>,
    },
}

/// Total, typed lens from root model `M` to field value `V`.
///
/// Direct paths created via [`FieldPath::direct`] (and `#[derive(Form)]`) require zero heap
/// allocations and no `'static` bounds on `M` or `V`. Composed paths created via `.join(...)`
/// and `.or(&STATIC)` carry structural [`AccessorStepTag`]s so repeated constructions compare
/// equal (`PartialEq`).
pub struct FieldPath<M, V> {
    identity: FieldIdentity,
    field_name: FieldKey,
    repr: FieldPathRepr<M, V>,
}

impl<M, V> FieldPath<M, V> {
    /// Constructs a zero-allocation direct field path using non-capturing function pointers.
    pub const fn direct(
        identity_key: &'static str,
        field_name: &'static str,
        get: fn(&M) -> &V,
        get_mut: fn(&mut M) -> &mut V,
    ) -> Self {
        Self {
            identity: FieldIdentity::field(identity_key),
            field_name: FieldKey::Static(field_name),
            repr: FieldPathRepr::Direct { get, get_mut },
        }
    }

    /// Constructs a custom composed field path with opaque closure equality (equal only to clones).
    pub fn custom<Get, GetMut>(
        identity: FieldIdentity,
        field_name: impl Into<FieldKey>,
        get: Get,
        get_mut: GetMut,
    ) -> Self
    where
        M: 'static,
        V: 'static,
        Get: for<'a> Fn(&'a M) -> &'a V + Send + Sync + 'static,
        GetMut: for<'a> Fn(&'a mut M) -> &'a mut V + Send + Sync + 'static,
    {
        Self {
            identity,
            field_name: field_name.into(),
            repr: FieldPathRepr::Composed {
                get: Arc::new(get),
                get_mut: Arc::new(get_mut),
                steps: Arc::from([AccessorStepTag::Opaque(Arc::new(()))]),
            },
        }
    }

    /// Returns the hierarchical [`FieldIdentity`] for this path.
    pub fn identity(&self) -> &FieldIdentity {
        &self.identity
    }

    /// Returns the rendered field name (e.g., after `rename_all` or `#[form(name = "...")]`).
    pub fn field_name(&self) -> &str {
        self.field_name.as_str()
    }

    /// Returns the rendered [`FieldKey`].
    pub fn field_key(&self) -> &FieldKey {
        &self.field_name
    }

    /// Borrows the field value from `model`.
    pub fn get<'a>(&self, model: &'a M) -> &'a V {
        match &self.repr {
            FieldPathRepr::Direct { get, .. } => get(model),
            FieldPathRepr::Composed { get, .. } => get(model),
        }
    }

    /// Mutably borrows the field value from `model`.
    pub fn get_mut<'a>(&self, model: &'a mut M) -> &'a mut V {
        match &self.repr {
            FieldPathRepr::Direct { get_mut, .. } => get_mut(model),
            FieldPathRepr::Composed { get_mut, .. } => get_mut(model),
        }
    }

    fn step_tags(&self) -> Vec<AccessorStepTag> {
        match &self.repr {
            FieldPathRepr::Direct { get, get_mut } => {
                alloc::vec![AccessorStepTag::Direct(*get as usize, *get_mut as usize)]
            }
            FieldPathRepr::Composed { steps, .. } => steps.to_vec(),
        }
    }

    /// Composes this path with a child [`FieldPath<V, Child>`].
    ///
    /// Repeated invocations with structurally equal parents and children compare equal.
    pub fn join<Child>(&self, child: FieldPath<V, Child>) -> FieldPath<M, Child>
    where
        M: 'static,
        V: 'static,
        Child: 'static,
    {
        let identity = self.identity.join(&child.identity);
        let field_name = FieldKey::Shared(Arc::from(format!(
            "{}.{}",
            self.field_name.as_str(),
            child.field_name.as_str()
        )));
        let mut steps = self.step_tags();
        steps.extend(child.step_tags());

        let parent = self.clone();
        let child_for_get = child.clone();
        let parent_for_mut = self.clone();
        let child_for_mut = child;

        FieldPath {
            identity,
            field_name,
            repr: FieldPathRepr::Composed {
                get: Arc::new(move |m| child_for_get.get(parent.get(m))),
                get_mut: Arc::new(move |m| child_for_mut.get_mut(parent_for_mut.get_mut(m))),
                steps: Arc::from(steps),
            },
        }
    }
}

impl<M, T> FieldPath<M, Option<T>> {
    /// Projects through an `Option<T>` using a static fallback reference.
    ///
    /// Reading returns `fallback` when the field is `None`; writing materializes
    /// `Some(fallback.clone())` first.
    ///
    /// Structural equality tracks the static address of `fallback`, so `p.or(&A) == p.or(&A)`
    /// and `p.or(&A) != p.or(&B)`.
    pub fn or(&self, fallback: &'static T) -> FieldPath<M, T>
    where
        M: 'static,
        T: Clone + Sync + 'static,
    {
        let mut steps = self.step_tags();
        steps.push(AccessorStepTag::Fallback(
            core::ptr::from_ref(fallback) as usize
        ));

        let parent_get = self.clone();
        let parent_mut = self.clone();

        FieldPath {
            identity: self.identity.clone(),
            field_name: self.field_name.clone(),
            repr: FieldPathRepr::Composed {
                get: Arc::new(move |m| parent_get.get(m).as_ref().unwrap_or(fallback)),
                get_mut: Arc::new(move |m| {
                    parent_mut
                        .get_mut(m)
                        .get_or_insert_with(|| fallback.clone())
                }),
                steps: Arc::from(steps),
            },
        }
    }

    /// Projects non-materializingly into `Option<T>`, returning `None` whenever the field is `None`.
    pub fn some(&self) -> ItemPath<M, T>
    where
        M: 'static,
        T: 'static,
    {
        let parent_get = self.clone();
        let parent_mut = self.clone();
        let mut steps: Vec<ItemStepTag> = self
            .step_tags()
            .into_iter()
            .map(ItemStepTag::Field)
            .collect();
        steps.push(ItemStepTag::Some);

        ItemPath {
            identity: self.identity.clone(),
            resolve: Arc::new(move |m, _| parent_get.get(m).as_ref()),
            resolve_mut: Arc::new(move |m, _| parent_mut.get_mut(m).as_mut()),
            name_segments: Arc::from([ItemNameSegment::Field(self.field_name.clone())]),
            steps: Arc::from(steps),
        }
    }
}

impl<M, Item> FieldPath<M, Vec<Item>> {
    /// Addresses one dynamic collection item by its stable [`CollectionItemId`].
    ///
    /// Resolution is fallible and returns `None` if `item_id` was removed without panicking.
    pub fn item(&self, item_id: CollectionItemId) -> ItemPath<M, Item>
    where
        M: 'static,
        Item: 'static,
    {
        let col_identity = self.identity.clone();
        let item_identity = col_identity.join_item(item_id);

        let parent_get = self.clone();
        let col_get = col_identity.clone();
        let parent_mut = self.clone();
        let col_mut = col_identity.clone();

        let mut steps: Vec<ItemStepTag> = self
            .step_tags()
            .into_iter()
            .map(ItemStepTag::Field)
            .collect();
        steps.push(ItemStepTag::Item(item_id));

        ItemPath {
            identity: item_identity,
            resolve: Arc::new(move |m, collections| {
                let idx = collections.index_of(&col_get, item_id)?;
                parent_get.get(m).get(idx)
            }),
            resolve_mut: Arc::new(move |m, collections| {
                let idx = collections.index_of(&col_mut, item_id)?;
                parent_mut.get_mut(m).get_mut(idx)
            }),
            name_segments: Arc::from([
                ItemNameSegment::Field(self.field_name.clone()),
                ItemNameSegment::Item {
                    collection: col_identity,
                    item_id,
                },
            ]),
            steps: Arc::from(steps),
        }
    }
}

impl<M, V> Clone for FieldPath<M, V> {
    fn clone(&self) -> Self {
        Self {
            identity: self.identity.clone(),
            field_name: self.field_name.clone(),
            repr: match &self.repr {
                FieldPathRepr::Direct { get, get_mut } => FieldPathRepr::Direct {
                    get: *get,
                    get_mut: *get_mut,
                },
                FieldPathRepr::Composed {
                    get,
                    get_mut,
                    steps,
                } => FieldPathRepr::Composed {
                    get: Arc::clone(get),
                    get_mut: Arc::clone(get_mut),
                    steps: Arc::clone(steps),
                },
            },
        }
    }
}

impl<M, V> PartialEq for FieldPath<M, V> {
    fn eq(&self, other: &Self) -> bool {
        if self.identity != other.identity || self.field_name != other.field_name {
            return false;
        }
        match (&self.repr, &other.repr) {
            (
                FieldPathRepr::Direct {
                    get: a1,
                    get_mut: a2,
                },
                FieldPathRepr::Direct {
                    get: b1,
                    get_mut: b2,
                },
            ) => (*a1 as usize) == (*b1 as usize) && (*a2 as usize) == (*b2 as usize),
            (
                FieldPathRepr::Composed { steps: a, .. },
                FieldPathRepr::Composed { steps: b, .. },
            ) => a.as_ref() == b.as_ref(),
            _ => self.step_tags() == other.step_tags(),
        }
    }
}

impl<M, V> Eq for FieldPath<M, V> {}

impl<M, V> fmt::Debug for FieldPath<M, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FieldPath")
            .field("identity", &self.identity)
            .field("field_name", &self.field_name)
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ItemNameSegment {
    Field(FieldKey),
    Item {
        collection: FieldIdentity,
        item_id: CollectionItemId,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ItemStepTag {
    Field(AccessorStepTag),
    Item(CollectionItemId),
    Some,
}

type SharedItemGet<M, V> =
    Arc<dyn for<'a> Fn(&'a M, &CollectionRegistry) -> Option<&'a V> + Send + Sync + 'static>;
type SharedItemGetMut<M, V> = Arc<
    dyn for<'a> Fn(&'a mut M, &CollectionRegistry) -> Option<&'a mut V> + Send + Sync + 'static,
>;

/// Fallible typed path traversing one or more dynamic collection items or non-materializing
/// `Option<T>` projections at arbitrary nesting depth.
pub struct ItemPath<M, V> {
    identity: FieldIdentity,
    resolve: SharedItemGet<M, V>,
    resolve_mut: SharedItemGetMut<M, V>,
    name_segments: Arc<[ItemNameSegment]>,
    steps: Arc<[ItemStepTag]>,
}

impl<M, V> ItemPath<M, V> {
    /// Returns the hierarchical [`FieldIdentity`] for this item path.
    pub fn identity(&self) -> &FieldIdentity {
        &self.identity
    }

    /// Resolves this path immutably against `(model, collections)`, returning `None` if any
    /// ancestor collection item was removed or any `.some()` projection is `None`.
    pub fn get<'a>(&self, model: &'a M, collections: &CollectionRegistry) -> Option<&'a V> {
        (self.resolve)(model, collections)
    }

    /// Resolves this path mutably against `(model, collections)`.
    pub fn get_mut<'a>(
        &self,
        model: &'a mut M,
        collections: &CollectionRegistry,
    ) -> Option<&'a mut V> {
        (self.resolve_mut)(model, collections)
    }

    /// Computes the live index-rendered field name (e.g. `"items[0].sub[1].label"`) from
    /// `collections`, returning `None` if any addressed collection item is no longer live.
    pub fn live_field_name(&self, collections: &CollectionRegistry) -> Option<String> {
        let mut out = String::new();
        for (i, seg) in self.name_segments.iter().enumerate() {
            match seg {
                ItemNameSegment::Field(key) => {
                    if i > 0 {
                        out.push('.');
                    }
                    out.push_str(key.as_str());
                }
                ItemNameSegment::Item {
                    collection,
                    item_id,
                } => {
                    let idx = collections.index_of(collection, *item_id)?;
                    out.push_str(&format!("[{idx}]"));
                }
            }
        }
        Some(out)
    }

    /// Composes this fallible item path with a child [`FieldPath<V, Child>`].
    pub fn join<Child>(&self, child: FieldPath<V, Child>) -> ItemPath<M, Child>
    where
        M: 'static,
        V: 'static,
        Child: 'static,
    {
        let identity = self.identity.join(&child.identity);
        let parent_get = Arc::clone(&self.resolve);
        let parent_mut = Arc::clone(&self.resolve_mut);
        let child_get = child.clone();
        let child_mut = child.clone();

        let mut name_segments = self.name_segments.to_vec();
        name_segments.push(ItemNameSegment::Field(child.field_name.clone()));

        let mut steps = self.steps.to_vec();
        steps.extend(child.step_tags().into_iter().map(ItemStepTag::Field));

        ItemPath {
            identity,
            resolve: Arc::new(move |m, cols| parent_get(m, cols).map(|v| child_get.get(v))),
            resolve_mut: Arc::new(move |m, cols| {
                parent_mut(m, cols).map(|v| child_mut.get_mut(v))
            }),
            name_segments: Arc::from(name_segments),
            steps: Arc::from(steps),
        }
    }
}

impl<M, Item> ItemPath<M, Vec<Item>> {
    /// Addresses a nested dynamic collection item at arbitrary depth.
    pub fn item(&self, item_id: CollectionItemId) -> ItemPath<M, Item>
    where
        M: 'static,
        Item: 'static,
    {
        let col_identity = self.identity.clone();
        let item_identity = col_identity.join_item(item_id);

        let parent_get = Arc::clone(&self.resolve);
        let col_get = col_identity.clone();
        let parent_mut = Arc::clone(&self.resolve_mut);
        let col_mut = col_identity.clone();

        let mut name_segments = self.name_segments.to_vec();
        name_segments.push(ItemNameSegment::Item {
            collection: col_identity,
            item_id,
        });

        let mut steps = self.steps.to_vec();
        steps.push(ItemStepTag::Item(item_id));

        ItemPath {
            identity: item_identity,
            resolve: Arc::new(move |m, cols| {
                let idx = cols.index_of(&col_get, item_id)?;
                parent_get(m, cols)?.get(idx)
            }),
            resolve_mut: Arc::new(move |m, cols| {
                let idx = cols.index_of(&col_mut, item_id)?;
                parent_mut(m, cols)?.get_mut(idx)
            }),
            name_segments: Arc::from(name_segments),
            steps: Arc::from(steps),
        }
    }
}

impl<M, T> ItemPath<M, Option<T>> {
    /// Projects non-materializingly through a nested `Option<T>`.
    pub fn some(&self) -> ItemPath<M, T>
    where
        M: 'static,
        T: 'static,
    {
        let parent_get = Arc::clone(&self.resolve);
        let parent_mut = Arc::clone(&self.resolve_mut);
        let mut steps = self.steps.to_vec();
        steps.push(ItemStepTag::Some);

        ItemPath {
            identity: self.identity.clone(),
            resolve: Arc::new(move |m, cols| parent_get(m, cols)?.as_ref()),
            resolve_mut: Arc::new(move |m, cols| parent_mut(m, cols)?.as_mut()),
            name_segments: Arc::clone(&self.name_segments),
            steps: Arc::from(steps),
        }
    }
}

impl<M, V> Clone for ItemPath<M, V> {
    fn clone(&self) -> Self {
        Self {
            identity: self.identity.clone(),
            resolve: Arc::clone(&self.resolve),
            resolve_mut: Arc::clone(&self.resolve_mut),
            name_segments: Arc::clone(&self.name_segments),
            steps: Arc::clone(&self.steps),
        }
    }
}

impl<M, V> PartialEq for ItemPath<M, V> {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity && self.steps.as_ref() == other.steps.as_ref()
    }
}

impl<M, V> Eq for ItemPath<M, V> {}

impl<M, V> fmt::Debug for ItemPath<M, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ItemPath")
            .field("identity", &self.identity)
            .finish()
    }
}

/// Unified trait allowing [`crate::FormCore`] collection operations to target both top-level
/// [`FieldPath<M, Vec<I>>`] and arbitrarily nested [`ItemPath<M, Vec<I>>`] collections.
pub trait CollectionPath<M, Item> {
    /// Returns the collection container's [`FieldIdentity`].
    fn collection_identity(&self) -> &FieldIdentity;

    /// Resolves the live `Vec<Item>` immutably.
    fn resolve<'a>(&self, model: &'a M, collections: &CollectionRegistry) -> Option<&'a Vec<Item>>;

    /// Resolves the live `Vec<Item>` mutably.
    fn resolve_mut<'a>(
        &self,
        model: &'a mut M,
        collections: &CollectionRegistry,
    ) -> Option<&'a mut Vec<Item>>;

    /// Resolves the baseline `Vec<Item>` in `initial_values`, if this collection exists in baseline.
    fn resolve_initial<'a>(
        &self,
        initial: &'a M,
        collections: &CollectionRegistry,
    ) -> Option<&'a Vec<Item>>;
}

impl<M, Item> CollectionPath<M, Item> for FieldPath<M, Vec<Item>> {
    fn collection_identity(&self) -> &FieldIdentity {
        self.identity()
    }

    fn resolve<'a>(&self, model: &'a M, _collections: &CollectionRegistry) -> Option<&'a Vec<Item>> {
        Some(self.get(model))
    }

    fn resolve_mut<'a>(
        &self,
        model: &'a mut M,
        _collections: &CollectionRegistry,
    ) -> Option<&'a mut Vec<Item>> {
        Some(self.get_mut(model))
    }

    fn resolve_initial<'a>(
        &self,
        initial: &'a M,
        _collections: &CollectionRegistry,
    ) -> Option<&'a Vec<Item>> {
        Some(self.get(initial))
    }
}

impl<M, Item> CollectionPath<M, Item> for ItemPath<M, Vec<Item>> {
    fn collection_identity(&self) -> &FieldIdentity {
        self.identity()
    }

    fn resolve<'a>(&self, model: &'a M, collections: &CollectionRegistry) -> Option<&'a Vec<Item>> {
        self.get(model, collections)
    }

    fn resolve_mut<'a>(
        &self,
        model: &'a mut M,
        collections: &CollectionRegistry,
    ) -> Option<&'a mut Vec<Item>> {
        self.get_mut(model, collections)
    }

    fn resolve_initial<'a>(
        &self,
        initial: &'a M,
        collections: &CollectionRegistry,
    ) -> Option<&'a Vec<Item>> {
        // Resolve against baseline addressing if all ancestor items are surviving baseline items.
        let mut baseline_registry = CollectionRegistry::new();
        for (col_key, state) in collections.entries() {
            if state.is_baseline {
                let ids: Vec<CollectionItemId> = state
                    .baseline_ids
                    .iter()
                    .map(|slot| slot.unwrap_or(CollectionItemId::new(0)))
                    .collect();
                // Populate matching indices in temporary lookup view if baseline item survived.
                baseline_registry.restore_from_snapshot(
                    collections.next_item_id(),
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
        self.get(initial, &baseline_registry)
    }
}

/// Static field descriptor produced by `#[derive(Form)]`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StaticFieldEntry {
    /// Rust field identifier (with any `r#` prefix stripped).
    pub rust_ident: &'static str,
    /// Rendered field name after `#[form(rename_all = "...")]` or `#[form(name = "...")]`.
    pub field_name: &'static str,
    /// Static [`FieldIdentity`] for this field.
    pub identity: FieldIdentity,
}

impl StaticFieldEntry {
    /// Creates a new [`StaticFieldEntry`].
    pub const fn new(rust_ident: &'static str, field_name: &'static str) -> Self {
        Self {
            rust_ident,
            field_name,
            identity: FieldIdentity::field(rust_ident),
        }
    }
}

/// Trait implemented by form model structs (typically via `#[derive(Form)]`).
pub trait Form: Sized {
    /// Zero-sized handle exposing typed [`FieldPath`] accessors for each struct field.
    type Fields;

    /// Returns the typed field accessor handle for this form model.
    fn fields() -> Self::Fields;
}

/// Trait implemented alongside [`Form`] enumerating direct static fields for external path mapping.
pub trait EnumerableStaticFields: Form {
    /// Returns the direct static field entries for this struct.
    fn static_field_entries() -> Vec<StaticFieldEntry>;
}
