//! Opt-in `serde` state snapshots with monotonic [`crate::CollectionItemId`] round-trip.

use alloc::collections::BTreeMap;
use alloc::string::String;

use crate::identity::FieldIdentity;
use crate::store::{CollectionState, FieldMeta};

/// Serializable snapshot of [`crate::FormCore`] state including collection item identities.
///
/// Maps keyed by [`FieldIdentity`] are serialized as ordered `(FieldIdentity, Value)` entry lists
/// so JSON and other string-keyed formats round-trip losslessly alongside binary formats.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(bound(
    serialize = "M: serde::Serialize, E: serde::Serialize",
    deserialize = "M: serde::Deserialize<'de>, E: serde::Deserialize<'de>"
))]
pub struct FormStateSnapshot<M, E = String> {
    /// Current typed model values.
    pub values: M,
    /// Baseline initial model values.
    pub initial_values: M,
    /// Form-wide monotonic next collection item ID counter.
    pub next_item_id: u64,
    /// Tracked collections keyed by arbitrary-depth [`FieldIdentity`].
    #[serde(with = "identity_map_serde")]
    pub collections: BTreeMap<FieldIdentity, CollectionState>,
    /// Per-field metadata.
    #[serde(with = "identity_map_serde")]
    pub field_meta: BTreeMap<FieldIdentity, FieldMeta>,
    /// Text raw drafts paired with optional parse errors.
    #[serde(with = "identity_map_serde")]
    pub text_raw_drafts: BTreeMap<FieldIdentity, (String, Option<E>)>,
    /// Recorded submission attempts counter.
    pub submission_attempts: u64,
    /// Recorded successful submissions counter.
    pub successful_submissions: u64,
}

mod identity_map_serde {
    use alloc::collections::BTreeMap;
    use alloc::vec::Vec;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::identity::FieldIdentity;

    pub fn serialize<S, V>(
        map: &BTreeMap<FieldIdentity, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        V: Serialize,
    {
        let entries: Vec<(&FieldIdentity, &V)> = map.iter().collect();
        entries.serialize(serializer)
    }

    pub fn deserialize<'de, D, V>(
        deserializer: D,
    ) -> Result<BTreeMap<FieldIdentity, V>, D::Error>
    where
        D: Deserializer<'de>,
        V: Deserialize<'de>,
    {
        let entries = Vec::<(FieldIdentity, V)>::deserialize(deserializer)?;
        Ok(entries.into_iter().collect())
    }
}
