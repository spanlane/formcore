//! Model storage, nested collection addressing, raw drafts, metadata, and versions.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use crate::draft::RawDraftEntry;
use crate::identity::{CollectionItemId, FieldIdentity};

/// Per-field interaction and lifecycle metadata.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FieldMeta {
    /// Sticky flag indicating the user has interacted with or attempted to submit this field.
    pub is_touched: bool,
    /// Sticky flag indicating this field has received a blur event.
    pub is_blurred: bool,
    /// `true` while at least one async validation run targeting this field is actively running.
    pub is_validating: bool,
    /// Monotonic field-level mutation version.
    pub version: u64,
}

/// Addressing state for one collection container at any nesting depth.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CollectionState {
    /// Current ordered live item identities.
    pub live_ids: Vec<CollectionItemId>,
    /// Baseline item identities corresponding to `initial_values`.
    ///
    /// Surviving baseline items keep `Some(id)` so reordering + `reset()` preserves stable item
    /// keys. Once a baseline item is removed (retired), its slot becomes `None` so `reset()`
    /// allocates a fresh monotonic [`CollectionItemId`] rather than reusing a retired ID.
    pub baseline_ids: Vec<Option<CollectionItemId>>,
    /// `true` if this collection exists under `initial_values`.
    pub is_baseline: bool,
}

/// Immutable run-start snapshot of all live collection item IDs across all nesting depths.
///
/// Captured when an async validation run begins or a submission starts so mid-flight reorders,
/// inserts, or removals cannot misroute external index-based diagnostics.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CapturedCollectionAddressing {
    collections: BTreeMap<FieldIdentity, Vec<CollectionItemId>>,
}

impl CapturedCollectionAddressing {
    /// Captures all currently tracked live collections from `registry`.
    pub fn from_live(registry: &CollectionRegistry) -> Self {
        let collections = registry
            .collections
            .iter()
            .map(|(k, v)| (k.clone(), v.live_ids.clone()))
            .collect();
        Self { collections }
    }

    /// Creates a captured addressing snapshot from an explicit map (useful in tests/adapters).
    pub fn from_map(collections: BTreeMap<FieldIdentity, Vec<CollectionItemId>>) -> Self {
        Self { collections }
    }

    /// Returns the item ID at `index` for `collection`, if tracked and in bounds.
    pub fn item_id_at(&self, collection: &FieldIdentity, index: usize) -> Option<CollectionItemId> {
        self.collections
            .get(collection)
            .and_then(|ids| ids.get(index).copied())
    }

    /// Returns the captured length of `collection`, if tracked.
    pub fn len(&self, collection: &FieldIdentity) -> Option<usize> {
        self.collections.get(collection).map(Vec::len)
    }

    /// Returns `true` if `collection` is present in this snapshot.
    pub fn contains_collection(&self, collection: &FieldIdentity) -> bool {
        self.collections.contains_key(collection)
    }

    /// Returns the captured item IDs slice for `collection`, if tracked.
    pub fn live_ids(&self, collection: &FieldIdentity) -> Option<&[CollectionItemId]> {
        self.collections.get(collection).map(Vec::as_slice)
    }
}

/// Form-wide registry tracking arbitrary-depth collection item identities using a single
/// monotonic `next_item_id: u64` counter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollectionRegistry {
    next_item_id: u64,
    collections: BTreeMap<FieldIdentity, CollectionState>,
    retired_ids: BTreeSet<CollectionItemId>,
}

impl Default for CollectionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl CollectionRegistry {
    /// Creates an empty registry with `next_item_id = 1`.
    pub fn new() -> Self {
        Self {
            next_item_id: 1,
            collections: BTreeMap::new(),
            retired_ids: BTreeSet::new(),
        }
    }

    /// Allocates the next monotonic [`CollectionItemId`].
    pub fn allocate_id(&mut self) -> CollectionItemId {
        let id = CollectionItemId::new(self.next_item_id);
        self.next_item_id = self
            .next_item_id
            .checked_add(1)
            .expect("CollectionItemId counter overflow");
        id
    }

    /// Returns the next ID that will be allocated.
    pub fn next_item_id(&self) -> u64 {
        self.next_item_id
    }

    /// Ensures `next_item_id` is at least `min_next` (monotonic; never rewinds).
    pub fn advance_next_item_id_at_least(&mut self, min_next: u64) {
        if min_next > self.next_item_id {
            self.next_item_id = min_next;
        }
    }

    /// Returns `true` if `item_id` was ever retired on this form instance.
    pub fn is_retired(&self, item_id: CollectionItemId) -> bool {
        self.retired_ids.contains(&item_id)
    }

    /// Returns the tracked state for `collection`, if any.
    pub fn get(&self, collection: &FieldIdentity) -> Option<&CollectionState> {
        self.collections.get(collection)
    }

    /// Returns all tracked collections (read-only).
    pub fn entries(&self) -> &BTreeMap<FieldIdentity, CollectionState> {
        &self.collections
    }

    /// Returns `true` if `collection` is currently tracked.
    pub fn contains_collection(&self, collection: &FieldIdentity) -> bool {
        self.collections.contains_key(collection)
    }

    /// Returns the live ordered IDs for `collection`, if tracked.
    pub fn live_ids(&self, collection: &FieldIdentity) -> Option<&[CollectionItemId]> {
        self.collections
            .get(collection)
            .map(|state| state.live_ids.as_slice())
    }

    /// Returns the current index of `item_id` inside `collection`, if live.
    pub fn index_of(
        &self,
        collection: &FieldIdentity,
        item_id: CollectionItemId,
    ) -> Option<usize> {
        self.collections
            .get(collection)
            .and_then(|state| state.live_ids.iter().position(|id| *id == item_id))
    }

    /// Returns the live [`CollectionItemId`] at `index` inside `collection`, if tracked and in bounds.
    pub fn item_id_at(&self, collection: &FieldIdentity, index: usize) -> Option<CollectionItemId> {
        self.collections
            .get(collection)
            .and_then(|state| state.live_ids.get(index).copied())
    }

    /// Returns the baseline index of `item_id` inside `collection`, if it is a surviving baseline item.
    pub fn baseline_index_of(
        &self,
        collection: &FieldIdentity,
        item_id: CollectionItemId,
    ) -> Option<usize> {
        self.collections.get(collection).and_then(|state| {
            state
                .baseline_ids
                .iter()
                .position(|slot| *slot == Some(item_id))
        })
    }

    /// Ensures `collection` is tracked and synchronized to `current_len` (and optional `initial_len`).
    pub fn ensure_tracked(
        &mut self,
        collection: &FieldIdentity,
        current_len: usize,
        initial_len: Option<usize>,
    ) -> &[CollectionItemId] {
        if !self.collections.contains_key(collection) {
            let mut live_ids = Vec::with_capacity(current_len);
            for _ in 0..current_len {
                live_ids.push(self.allocate_id());
            }
            let (is_baseline, baseline_ids) = match initial_len {
                Some(init_len) => {
                    let mut baseline = Vec::with_capacity(init_len);
                    for i in 0..init_len {
                        if let Some(id) = live_ids.get(i).copied() {
                            baseline.push(Some(id));
                        } else {
                            baseline.push(None);
                        }
                    }
                    (true, baseline)
                }
                None => (false, Vec::new()),
            };
            self.collections.insert(
                collection.clone(),
                CollectionState {
                    live_ids,
                    baseline_ids,
                    is_baseline,
                },
            );
        } else {
            let existing_len = self.collections[collection].live_ids.len();
            if existing_len < current_len {
                let mut added = Vec::with_capacity(current_len - existing_len);
                for _ in existing_len..current_len {
                    added.push(self.allocate_id());
                }
                self.collections
                    .get_mut(collection)
                    .expect("checked contains_key")
                    .live_ids
                    .extend(added);
            } else if existing_len > current_len {
                let removed: Vec<CollectionItemId> = self
                    .collections
                    .get_mut(collection)
                    .expect("checked contains_key")
                    .live_ids
                    .drain(current_len..)
                    .collect();
                for id in removed {
                    self.retire_item_subtree(collection, id);
                }
            }
        }
        self.collections[collection].live_ids.as_slice()
    }

    /// Appends one newly allocated item ID to `collection`.
    pub fn append(
        &mut self,
        collection: &FieldIdentity,
        current_len_before: usize,
        initial_len: Option<usize>,
    ) -> CollectionItemId {
        self.ensure_tracked(collection, current_len_before, initial_len);
        let new_id = self.allocate_id();
        self.collections
            .get_mut(collection)
            .expect("tracked")
            .live_ids
            .push(new_id);
        new_id
    }

    /// Inserts one newly allocated item ID at `index` in `collection`.
    pub fn insert(
        &mut self,
        collection: &FieldIdentity,
        index: usize,
        current_len_before: usize,
        initial_len: Option<usize>,
    ) -> CollectionItemId {
        self.ensure_tracked(collection, current_len_before, initial_len);
        let new_id = self.allocate_id();
        let live = &mut self.collections.get_mut(collection).expect("tracked").live_ids;
        let clamped = index.min(live.len());
        live.insert(clamped, new_id);
        new_id
    }

    /// Removes `item_id` from `collection`, retires `item_id` and all nested item IDs inside its
    /// subtree, and prunes nested [`CollectionState`] entries under `collection[item_id]`.
    pub fn remove(
        &mut self,
        collection: &FieldIdentity,
        item_id: CollectionItemId,
    ) -> Option<(usize, FieldIdentity)> {
        let index = self.index_of(collection, item_id)?;
        self.collections
            .get_mut(collection)
            .expect("checked index_of")
            .live_ids
            .remove(index);
        let item_identity = self.retire_item_subtree(collection, item_id);
        Some((index, item_identity))
    }

    /// Moves `item_id` to `new_index` inside `collection`, returning `(old_index, clamped_new_index)`.
    pub fn move_to_index(
        &mut self,
        collection: &FieldIdentity,
        item_id: CollectionItemId,
        new_index: usize,
    ) -> Option<(usize, usize)> {
        let state = self.collections.get_mut(collection)?;
        let old_index = state.live_ids.iter().position(|id| *id == item_id)?;
        let target_index = new_index.min(state.live_ids.len().saturating_sub(1));
        if old_index != target_index {
            let moved = state.live_ids.remove(old_index);
            state.live_ids.insert(target_index, moved);
        }
        Some((old_index, target_index))
    }

    /// Swaps two live items inside `collection`, returning `(index_a, index_b)`.
    pub fn swap(
        &mut self,
        collection: &FieldIdentity,
        a: CollectionItemId,
        b: CollectionItemId,
    ) -> Option<(usize, usize)> {
        let state = self.collections.get_mut(collection)?;
        let idx_a = state.live_ids.iter().position(|id| *id == a)?;
        let idx_b = state.live_ids.iter().position(|id| *id == b)?;
        state.live_ids.swap(idx_a, idx_b);
        Some((idx_a, idx_b))
    }

    /// Replaces all items in `collection` with `new_len` freshly allocated item IDs, retiring
    /// all prior live items and pruning their nested subtrees.
    pub fn replace(
        &mut self,
        collection: &FieldIdentity,
        current_len_before: usize,
        new_len: usize,
        initial_len: Option<usize>,
    ) -> (Vec<FieldIdentity>, Vec<CollectionItemId>) {
        self.ensure_tracked(collection, current_len_before, initial_len);
        let old_ids: Vec<CollectionItemId> = core::mem::take(
            &mut self
                .collections
                .get_mut(collection)
                .expect("tracked")
                .live_ids,
        );
        let mut removed_subtrees = Vec::with_capacity(old_ids.len());
        for old_id in old_ids {
            removed_subtrees.push(self.retire_item_subtree(collection, old_id));
        }
        let mut new_ids = Vec::with_capacity(new_len);
        for _ in 0..new_len {
            new_ids.push(self.allocate_id());
        }
        self.collections
            .get_mut(collection)
            .expect("tracked")
            .live_ids = new_ids.clone();
        (removed_subtrees, new_ids)
    }

    /// Clears all live items in `collection`, retiring them and pruning their nested subtrees.
    pub fn clear(
        &mut self,
        collection: &FieldIdentity,
        current_len_before: usize,
        initial_len: Option<usize>,
    ) -> Vec<FieldIdentity> {
        let (removed, _) = self.replace(collection, current_len_before, 0, initial_len);
        removed
    }

    /// Resets tracked collections back to baseline state without rewinding `next_item_id` or
    /// reusing any retired [`CollectionItemId`].
    pub fn reset_to_baseline(&mut self) {
        // Retire and drop all non-baseline collection containers first.
        let non_baseline_keys: Vec<FieldIdentity> = self
            .collections
            .iter()
            .filter(|(_, state)| !state.is_baseline)
            .map(|(k, _)| k.clone())
            .collect();
        for key in non_baseline_keys {
            if let Some(state) = self.collections.remove(&key) {
                for id in state.live_ids {
                    self.retired_ids.insert(id);
                }
            }
        }

        // Now restore each surviving baseline container.
        let baseline_keys: Vec<FieldIdentity> = self.collections.keys().cloned().collect();
        for key in baseline_keys {
            let Some(state) = self.collections.get(&key) else {
                continue;
            };
            let surviving_baseline: BTreeSet<CollectionItemId> = state
                .baseline_ids
                .iter()
                .filter_map(|slot| *slot)
                .collect();
            let extra_live: Vec<CollectionItemId> = state
                .live_ids
                .iter()
                .copied()
                .filter(|id| !surviving_baseline.contains(id))
                .collect();

            for extra_id in extra_live {
                self.retire_item_subtree(&key, extra_id);
            }

            let baseline_slots = self
                .collections
                .get(&key)
                .map(|s| s.baseline_ids.clone())
                .unwrap_or_default();

            let mut restored_live = Vec::with_capacity(baseline_slots.len());
            let mut updated_baseline = Vec::with_capacity(baseline_slots.len());
            for slot in baseline_slots {
                let id = match slot {
                    Some(existing) if !self.retired_ids.contains(&existing) => existing,
                    _ => self.allocate_id(),
                };
                restored_live.push(id);
                updated_baseline.push(Some(id));
            }
            if let Some(state) = self.collections.get_mut(&key) {
                state.live_ids = restored_live;
                state.baseline_ids = updated_baseline;
            }
        }
    }

    /// Clears all tracked collection entries when reinitializing a form model, retiring all
    /// currently live IDs and never rewinding `next_item_id`.
    pub fn reinitialize(&mut self) {
        for (_, state) in core::mem::take(&mut self.collections) {
            for id in state.live_ids {
                self.retired_ids.insert(id);
            }
            for id in state.baseline_ids.into_iter().flatten() {
                self.retired_ids.insert(id);
            }
        }
    }

    /// Restores collections from a snapshot, advancing `next_item_id` monotonically and remapping
    /// any IDs that were already retired in this form instance to fresh IDs.
    ///
    /// Returns the ID remapping table `(old_id -> new_id)` if any retired IDs had to be remapped.
    pub fn restore_from_snapshot(
        &mut self,
        snapshot_next_item_id: u64,
        snapshot_collections: BTreeMap<FieldIdentity, CollectionState>,
    ) -> BTreeMap<CollectionItemId, CollectionItemId> {
        self.advance_next_item_id_at_least(snapshot_next_item_id);

        // Retire any currently live IDs that are not preserved in the restored snapshot.
        let mut snapshot_ids = BTreeSet::new();
        for state in snapshot_collections.values() {
            for &id in &state.live_ids {
                snapshot_ids.insert(id);
            }
            for id in state.baseline_ids.iter().flatten().copied() {
                snapshot_ids.insert(id);
            }
        }
        for (_, existing) in core::mem::take(&mut self.collections) {
            for id in existing.live_ids {
                if !snapshot_ids.contains(&id) {
                    self.retired_ids.insert(id);
                }
            }
        }

        // Ensure next_item_id is strictly greater than any ID present in the snapshot.
        if let Some(&max_id) = snapshot_ids.iter().next_back() {
            self.advance_next_item_id_at_least(max_id.as_u64().saturating_add(1));
        }

        // Remap any snapshot IDs that were previously retired on this form instance.
        let mut remap = BTreeMap::new();
        for id in snapshot_ids {
            if self.retired_ids.contains(&id) {
                let fresh = self.allocate_id();
                remap.insert(id, fresh);
            }
        }

        let map_id = |id: CollectionItemId| -> CollectionItemId {
            remap.get(&id).copied().unwrap_or(id)
        };

        for (col_key, state) in snapshot_collections {
            let new_key = if remap.is_empty() {
                col_key
            } else {
                col_key.remap_item_ids(map_id)
            };
            let new_state = CollectionState {
                live_ids: state.live_ids.into_iter().map(map_id).collect(),
                baseline_ids: state
                    .baseline_ids
                    .into_iter()
                    .map(|opt| opt.map(map_id))
                    .collect(),
                is_baseline: state.is_baseline,
            };
            self.collections.insert(new_key, new_state);
        }

        remap
    }

    /// Captures a run-start [`CapturedCollectionAddressing`] snapshot.
    pub fn capture_addressing(&self) -> CapturedCollectionAddressing {
        CapturedCollectionAddressing::from_live(self)
    }

    /// Builds a read-only [`CollectionRegistry`] snapshot containing all baseline collections
    /// in a single pass so nested `ItemPath`s can resolve against `initial_values`.
    pub fn baseline_snapshot_registry(&self) -> Self {
        let mut baseline_collections = BTreeMap::new();
        for (col_key, state) in &self.collections {
            if !state.is_baseline {
                continue;
            }
            let ids: Vec<CollectionItemId> = state
                .baseline_ids
                .iter()
                .map(|slot| slot.unwrap_or(CollectionItemId::new(0)))
                .collect();
            baseline_collections.insert(
                col_key.clone(),
                CollectionState {
                    live_ids: ids,
                    baseline_ids: Vec::new(),
                    is_baseline: true,
                },
            );
        }
        let mut registry = Self::new();
        if !baseline_collections.is_empty() {
            registry.restore_from_snapshot(self.next_item_id, baseline_collections);
        }
        registry
    }

    /// Marks `item_id` retired, clears its baseline slot (if any), and prunes all nested
    /// [`CollectionState`] entries under `collection[item_id]`.
    fn retire_item_subtree(
        &mut self,
        collection: &FieldIdentity,
        item_id: CollectionItemId,
    ) -> FieldIdentity {
        self.retired_ids.insert(item_id);
        if let Some(state) = self.collections.get_mut(collection) {
            for slot in &mut state.baseline_ids {
                if *slot == Some(item_id) {
                    *slot = None;
                }
            }
        }
        let item_identity = collection.join_item(item_id);
        let nested_keys = item_identity.subtree_keys(&self.collections);
        for nested_key in nested_keys {
            if let Some(nested_state) = self.collections.remove(&nested_key) {
                for nested_id in nested_state.live_ids {
                    self.retired_ids.insert(nested_id);
                }
                for nested_id in nested_state.baseline_ids.into_iter().flatten() {
                    self.retired_ids.insert(nested_id);
                }
            }
        }
        item_identity
    }
}

/// Core storage holding typed model values, baseline values, collection addressing, raw drafts,
/// field metadata, and monotonic versions.
#[derive(Clone, Debug)]
pub struct FieldStore<M, E = alloc::string::String> {
    /// Current typed model state.
    pub values: M,
    /// Baseline initial model state used for non-sticky dirty comparison and `reset()`.
    pub initial_values: M,
    /// Arbitrary-depth collection item identity registry.
    pub collections: CollectionRegistry,
    /// Host-neutral raw input drafts and parse blockers keyed by [`FieldIdentity`].
    pub raw_drafts: BTreeMap<FieldIdentity, RawDraftEntry<E>>,
    /// Per-field metadata (`is_touched`, `is_blurred`, `is_validating`, `version`).
    pub field_meta: BTreeMap<FieldIdentity, FieldMeta>,
    /// Monotonic form-wide mutation version.
    pub form_version: u64,
}

impl<M, E> FieldStore<M, E> {
    /// Creates a new [`FieldStore`] with matching `values` and `initial_values`.
    pub fn new(values: M, initial_values: M) -> Self {
        Self {
            values,
            initial_values,
            collections: CollectionRegistry::new(),
            raw_drafts: BTreeMap::new(),
            field_meta: BTreeMap::new(),
            form_version: 0,
        }
    }

    /// Bumps `form_version` and returns the new value.
    pub fn bump_form_version(&mut self) -> u64 {
        self.form_version = self.form_version.saturating_add(1);
        self.form_version
    }

    /// Bumps both `form_version` and the target field's metadata version.
    pub fn bump_field_version(&mut self, id: &FieldIdentity) -> u64 {
        self.bump_form_version();
        let meta = self.field_meta.entry(id.clone()).or_default();
        meta.version = meta.version.saturating_add(1);
        meta.version
    }

    /// Marks `id` as touched and returns `true` if `is_touched` transitioned from `false` to `true`.
    pub fn mark_touched(&mut self, id: &FieldIdentity) -> bool {
        let meta = self.field_meta.entry(id.clone()).or_default();
        if !meta.is_touched {
            meta.is_touched = true;
            true
        } else {
            false
        }
    }

    /// Marks `id` as blurred and touched, returning `true` if metadata changed.
    pub fn mark_blurred(&mut self, id: &FieldIdentity) -> bool {
        let meta = self.field_meta.entry(id.clone()).or_default();
        let changed = !meta.is_blurred || !meta.is_touched;
        meta.is_blurred = true;
        meta.is_touched = true;
        changed
    }

    /// Returns metadata for `id` (defaults to untouched/unblurred/version 0).
    pub fn meta(&self, id: &FieldIdentity) -> FieldMeta {
        self.field_meta.get(id).cloned().unwrap_or_default()
    }

    /// Returns the current field version for `id` (`0` if never mutated).
    pub fn field_version(&self, id: &FieldIdentity) -> u64 {
        self.field_meta.get(id).map_or(0, |m| m.version)
    }

    /// Captures all current field versions for stale-submission verification.
    pub fn capture_field_versions(&self) -> BTreeMap<FieldIdentity, u64> {
        self.field_meta
            .iter()
            .map(|(k, m)| (k.clone(), m.version))
            .collect()
    }

    /// Returns `true` if any field currently holds a parse error blocking submission.
    pub fn has_parse_blockers(&self) -> bool {
        self.raw_drafts.values().any(RawDraftEntry::is_parse_blocked)
    }

    /// Returns `true` if `id` currently holds a parse error.
    pub fn has_parse_blocker(&self, id: &FieldIdentity) -> bool {
        self.raw_drafts
            .get(id)
            .is_some_and(RawDraftEntry::is_parse_blocked)
    }

    /// Returns all field identities currently blocked by a parse error.
    pub fn parse_blocked_fields(&self) -> Vec<FieldIdentity> {
        self.raw_drafts
            .iter()
            .filter_map(|(id, entry)| entry.is_parse_blocked().then(|| id.clone()))
            .collect()
    }

    /// Removes raw drafts overlapping `target` (`target.contains(k) || k.contains(target)`),
    /// returning the removed identities.
    pub fn clear_overlapping_raw_drafts(&mut self, target: &FieldIdentity) -> Vec<FieldIdentity> {
        let to_remove: Vec<FieldIdentity> = self
            .raw_drafts
            .keys()
            .filter(|k| target.contains(k) || k.contains(target))
            .cloned()
            .collect();
        for key in &to_remove {
            self.raw_drafts.remove(key);
        }
        to_remove
    }

    /// Prunes all raw drafts and field metadata inside `container`'s subtree.
    pub fn prune_subtree(&mut self, container: &FieldIdentity) {
        let draft_keys = container.subtree_keys(&self.raw_drafts);
        for key in draft_keys {
            self.raw_drafts.remove(&key);
        }
        let meta_keys = container.subtree_keys(&self.field_meta);
        for key in meta_keys {
            self.field_meta.remove(&key);
        }
    }
}
