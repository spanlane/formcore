//! Hierarchical, arbitrary-depth field and collection item identities.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt;
use core::hash::{Hash, Hasher};

/// Monotonic, form-wide identity for one item inside a dynamic collection.
///
/// IDs are allocated from a single form-wide monotonic counter and are never reused
/// across `reset`, `reinitialize`, or `restore`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CollectionItemId(u64);

impl CollectionItemId {
    /// Creates a [`CollectionItemId`] from its raw numeric representation.
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the raw numeric identifier.
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl fmt::Display for CollectionItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// Static or shared field name key.
///
/// Equality, ordering, and hashing delegate strictly to [`Self::as_str`], so
/// `FieldKey::Static("x")` and `FieldKey::Shared(Arc::from("x"))` are completely equivalent.
#[derive(Clone, Debug)]
pub enum FieldKey {
    /// Zero-allocation compile-time static string key.
    Static(&'static str),
    /// Heap-allocated, cheaply cloneable thread-safe string key.
    Shared(Arc<str>),
}

impl FieldKey {
    /// Creates a static [`FieldKey`].
    pub const fn static_key(key: &'static str) -> Self {
        Self::Static(key)
    }

    /// Creates a shared [`FieldKey`].
    pub fn shared(key: impl Into<Arc<str>>) -> Self {
        Self::Shared(key.into())
    }

    /// Returns the string slice for this key.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Static(s) => s,
            Self::Shared(s) => s.as_ref(),
        }
    }
}

impl PartialEq for FieldKey {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for FieldKey {}

impl PartialOrd for FieldKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FieldKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl Hash for FieldKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl AsRef<str> for FieldKey {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl From<&'static str> for FieldKey {
    fn from(value: &'static str) -> Self {
        Self::Static(value)
    }
}

impl From<alloc::string::String> for FieldKey {
    fn from(value: alloc::string::String) -> Self {
        Self::Shared(Arc::from(value))
    }
}

impl From<Arc<str>> for FieldKey {
    fn from(value: Arc<str>) -> Self {
        Self::Shared(value)
    }
}

impl fmt::Display for FieldKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for FieldKey {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for FieldKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = alloc::string::String::deserialize(deserializer)?;
        Ok(Self::Shared(Arc::from(s)))
    }
}

/// One segment in a hierarchical [`FieldIdentity`].
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum IdentitySegment {
    /// Named struct field or sub-field segment.
    Field(FieldKey),
    /// Dynamic collection item segment identified by its stable [`CollectionItemId`].
    Item(CollectionItemId),
}

impl fmt::Display for IdentitySegment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(key) => f.write_str(key.as_str()),
            Self::Item(id) => write!(f, "[{id}]"),
        }
    }
}

#[derive(Clone, Debug)]
enum IdentityRepr {
    Empty,
    Single(IdentitySegment),
    Multi(Arc<[IdentitySegment]>),
}

/// Arbitrary-depth, thread-safe (`Send + Sync`) hierarchical field identity.
///
/// Top-level static fields use `Single` with zero heap allocations. Nested paths and
/// collection item paths store `Arc<[IdentitySegment]>` for `O(1)` cloning.
///
/// Lexicographical slice ordering guarantees that all descendants of any non-empty
/// container form one contiguous range in [`BTreeMap<FieldIdentity, V>`].
#[derive(Clone, Debug)]
pub struct FieldIdentity(IdentityRepr);

impl FieldIdentity {
    /// Returns the empty root identity.
    pub const fn root() -> Self {
        Self(IdentityRepr::Empty)
    }

    /// Creates a zero-allocation top-level static field identity.
    pub const fn field(name: &'static str) -> Self {
        Self(IdentityRepr::Single(IdentitySegment::Field(
            FieldKey::Static(name),
        )))
    }

    /// Creates a top-level field identity from a [`FieldKey`].
    pub fn field_key(key: impl Into<FieldKey>) -> Self {
        Self(IdentityRepr::Single(IdentitySegment::Field(key.into())))
    }

    /// Creates a [`FieldIdentity`] from a sequence of segments.
    pub fn from_segments(segments: impl Into<Vec<IdentitySegment>>) -> Self {
        let mut segments = segments.into();
        match segments.len() {
            0 => Self(IdentityRepr::Empty),
            1 => Self(IdentityRepr::Single(segments.pop().expect("len == 1"))),
            _ => Self(IdentityRepr::Multi(Arc::from(segments))),
        }
    }

    /// Returns the identity segments as a slice.
    pub fn as_segments(&self) -> &[IdentitySegment] {
        match &self.0 {
            IdentityRepr::Empty => &[],
            IdentityRepr::Single(segment) => core::slice::from_ref(segment),
            IdentityRepr::Multi(segments) => segments.as_ref(),
        }
    }

    /// Returns `true` if this identity has zero segments.
    pub fn is_empty(&self) -> bool {
        self.as_segments().is_empty()
    }

    /// Returns the segment depth of this identity.
    pub fn len(&self) -> usize {
        self.as_segments().len()
    }

    /// Appends one segment and returns the resulting child identity.
    pub fn join_segment(&self, segment: IdentitySegment) -> Self {
        let existing = self.as_segments();
        if existing.is_empty() {
            return Self(IdentityRepr::Single(segment));
        }
        let mut combined = Vec::with_capacity(existing.len() + 1);
        combined.extend_from_slice(existing);
        combined.push(segment);
        Self(IdentityRepr::Multi(Arc::from(combined)))
    }

    /// Appends a named field segment.
    pub fn join_field(&self, key: impl Into<FieldKey>) -> Self {
        self.join_segment(IdentitySegment::Field(key.into()))
    }

    /// Appends a collection item segment.
    pub fn join_item(&self, item_id: CollectionItemId) -> Self {
        self.join_segment(IdentitySegment::Item(item_id))
    }

    /// Concatenates another identity onto this identity.
    pub fn join(&self, child: &FieldIdentity) -> Self {
        let a = self.as_segments();
        let b = child.as_segments();
        if a.is_empty() {
            return child.clone();
        }
        if b.is_empty() {
            return self.clone();
        }
        let mut combined = Vec::with_capacity(a.len() + b.len());
        combined.extend_from_slice(a);
        combined.extend_from_slice(b);
        Self(IdentityRepr::Multi(Arc::from(combined)))
    }

    /// Returns the immediate parent identity, or `None` if empty or top-level.
    pub fn parent(&self) -> Option<Self> {
        let segs = self.as_segments();
        if segs.len() <= 1 {
            return None;
        }
        Some(Self::from_segments(segs[..segs.len() - 1].to_vec()))
    }

    /// Returns all non-empty strict ancestor prefixes from shallowest to deepest.
    pub fn strict_ancestors(&self) -> Vec<Self> {
        let segs = self.as_segments();
        if segs.len() <= 1 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(segs.len() - 1);
        for end in 1..segs.len() {
            out.push(Self::from_segments(segs[..end].to_vec()));
        }
        out
    }

    /// Finds the deepest `IdentitySegment::Item(_)` boundary in this identity.
    ///
    /// Returns `(prefix_including_item, relative_suffix_start_index)` where
    /// `self.as_segments()[idx..]` is the relative path inside that collection item.
    pub fn last_item_boundary(&self) -> Option<(Self, usize)> {
        let segs = self.as_segments();
        let pos = segs
            .iter()
            .rposition(|seg| matches!(seg, IdentitySegment::Item(_)))?;
        let boundary_end = pos + 1;
        Some((Self::from_segments(segs[..boundary_end].to_vec()), boundary_end))
    }

    /// Returns `true` if `self` is a non-empty prefix of (or equal to) `target`.
    ///
    /// Runs in `O(depth)` time without string prefix ambiguity (`"counterparty"` never
    /// contains `"counterparty_account"`).
    pub fn contains(&self, target: &FieldIdentity) -> bool {
        let prefix = self.as_segments();
        !prefix.is_empty() && target.as_segments().starts_with(prefix)
    }

    /// Returns `true` iff `self == other` or one is a strict prefix of the other
    /// without crossing an [`IdentitySegment::Item`] boundary.
    pub fn relates_same_boundary(&self, other: &FieldIdentity) -> bool {
        let a = self.as_segments();
        let b = other.as_segments();
        if a == b {
            return true;
        }
        if !a.is_empty() && b.starts_with(a) {
            return !b[a.len()..]
                .iter()
                .any(|seg| matches!(seg, IdentitySegment::Item(_)));
        }
        if !b.is_empty() && a.starts_with(b) {
            return !a[b.len()..]
                .iter()
                .any(|seg| matches!(seg, IdentitySegment::Item(_)));
        }
        false
    }

    /// Iterates over all entries in `map` whose keys are contained within `self`
    /// in a single contiguous `BTreeMap::range` scan.
    pub fn subtree_range<'a, V>(
        &self,
        map: &'a BTreeMap<FieldIdentity, V>,
    ) -> impl Iterator<Item = (&'a FieldIdentity, &'a V)> {
        let container = self.clone();
        map.range(container.clone()..)
            .take_while(move |(key, _)| container.contains(key))
    }

    /// Collects all keys in `map` contained within `self`.
    pub fn subtree_keys<V>(&self, map: &BTreeMap<FieldIdentity, V>) -> Vec<FieldIdentity> {
        self.subtree_range(map).map(|(k, _)| k.clone()).collect()
    }

    /// Remaps any [`CollectionItemId`] segments using `remap`.
    pub fn remap_item_ids(&self, mut remap: impl FnMut(CollectionItemId) -> CollectionItemId) -> Self {
        let segs = self.as_segments();
        let mapped: Vec<IdentitySegment> = segs
            .iter()
            .map(|seg| match seg {
                IdentitySegment::Field(k) => IdentitySegment::Field(k.clone()),
                IdentitySegment::Item(id) => IdentitySegment::Item(remap(*id)),
            })
            .collect();
        Self::from_segments(mapped)
    }
}

impl PartialEq for FieldIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.as_segments() == other.as_segments()
    }
}

impl Eq for FieldIdentity {}

impl PartialOrd for FieldIdentity {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FieldIdentity {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_segments().cmp(other.as_segments())
    }
}

impl Hash for FieldIdentity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_segments().hash(state);
    }
}

impl fmt::Display for FieldIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, seg) in self.as_segments().iter().enumerate() {
            match seg {
                IdentitySegment::Field(key) => {
                    if i > 0 {
                        f.write_str(".")?;
                    }
                    f.write_str(key.as_str())?;
                }
                IdentitySegment::Item(id) => {
                    write!(f, "[{id}]")?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for FieldIdentity {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.as_segments().serialize(serializer)
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for FieldIdentity {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let segments = Vec::<IdentitySegment>::deserialize(deserializer)?;
        Ok(Self::from_segments(segments))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::format;

    #[test]
    fn field_key_static_and_shared_are_identical() {
        let a = FieldKey::Static("email");
        let b = FieldKey::Shared(Arc::from("email"));
        assert_eq!(a, b);
        assert_eq!(a.cmp(&b), Ordering::Equal);

        let mut map = BTreeMap::new();
        map.insert(a.clone(), 1);
        assert_eq!(map.get(&b), Some(&1));
    }

    #[test]
    fn contains_prevents_string_prefix_collisions() {
        let a = FieldIdentity::field("counterparty");
        let b = FieldIdentity::field("counterparty_account");
        assert!(!a.contains(&b));
        assert!(!b.contains(&a));
        assert!(a.contains(&a));
        assert!(a.contains(&a.join_field("name")));
    }

    #[test]
    fn relates_same_boundary_stops_at_item_segments() {
        let items = FieldIdentity::field("items");
        let item1 = items.join_item(CollectionItemId::new(1));
        let item1_name = item1.join_field("name");
        let item1_addr = item1.join_field("addr");
        let item1_addr_city = item1_addr.join_field("city");

        assert!(!items.relates_same_boundary(&item1));
        assert!(!items.relates_same_boundary(&item1_name));
        assert!(item1.relates_same_boundary(&item1_name));
        assert!(item1_addr.relates_same_boundary(&item1_addr_city));
        assert!(!item1_name.relates_same_boundary(&item1_addr));
    }

    #[test]
    fn btreemap_subtree_range_is_exact() {
        let mut map = BTreeMap::new();
        let id1 = CollectionItemId::new(1);
        let id2 = CollectionItemId::new(2);
        let items = FieldIdentity::field("items");
        let item1 = items.join_item(id1);
        let item1_sub = item1.join_field("sub");
        let item1_sub_leaf = item1_sub.join_item(id2).join_field("label");
        let item2 = items.join_item(id2);
        let sibling = FieldIdentity::field("items_extra");

        map.insert(items.clone(), 0);
        map.insert(item1.clone(), 1);
        map.insert(item1_sub.clone(), 2);
        map.insert(item1_sub_leaf.clone(), 3);
        map.insert(item2.clone(), 4);
        map.insert(sibling.clone(), 5);

        let keys = item1.subtree_keys(&map);
        assert_eq!(keys, alloc::vec![item1, item1_sub, item1_sub_leaf]);
        assert_eq!(format!("{}", keys[2]), "items[#1].sub[#2].label");
    }
}
