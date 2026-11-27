//! Host-neutral raw draft storage and parse-blocker entries.

use alloc::boxed::Box;
use alloc::string::String;
use core::any::Any;
use core::fmt::Debug;

/// Object-safe trait for custom non-string raw drafts stored inside [`RawDraftValue::Custom`].
pub trait AnyDraft: Any + Debug + Send + Sync {
    /// Clones this draft into a new boxed trait object.
    fn clone_box(&self) -> Box<dyn AnyDraft>;

    /// Structural equality check against another boxed draft.
    fn eq_any(&self, other: &dyn AnyDraft) -> bool;

    /// Returns a reference as [`Any`] for downcasting.
    fn as_any(&self) -> &dyn Any;
}

impl<T> AnyDraft for T
where
    T: Clone + PartialEq + Debug + Send + Sync + 'static,
{
    fn clone_box(&self) -> Box<dyn AnyDraft> {
        Box::new(self.clone())
    }

    fn eq_any(&self, other: &dyn AnyDraft) -> bool {
        other
            .as_any()
            .downcast_ref::<T>()
            .is_some_and(|rhs| self == rhs)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Host-neutral raw input draft value (either UTF-8 text or a custom typed draft).
#[derive(Debug)]
pub enum RawDraftValue {
    /// Raw text input draft (e.g., `"12.0"`, `"abc"`).
    Text(String),
    /// Custom host-neutral typed draft (e.g., partial date/time segments).
    Custom(Box<dyn AnyDraft>),
}

impl RawDraftValue {
    /// Creates a text raw draft.
    pub fn text(value: impl Into<String>) -> Self {
        Self::Text(value.into())
    }

    /// Creates a custom typed raw draft.
    pub fn custom<D>(value: D) -> Self
    where
        D: Clone + PartialEq + Debug + Send + Sync + 'static,
    {
        Self::Custom(Box::new(value))
    }

    /// Returns the raw text if this draft is [`RawDraftValue::Text`].
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s.as_str()),
            Self::Custom(_) => None,
        }
    }

    /// Downcasts a [`RawDraftValue::Custom`] draft to `&D`.
    pub fn downcast_ref<D: 'static>(&self) -> Option<&D> {
        match self {
            Self::Text(_) => None,
            Self::Custom(custom) => custom.as_any().downcast_ref::<D>(),
        }
    }
}

impl Clone for RawDraftValue {
    fn clone(&self) -> Self {
        match self {
            Self::Text(s) => Self::Text(s.clone()),
            Self::Custom(c) => Self::Custom(c.clone_box()),
        }
    }
}

impl PartialEq for RawDraftValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Custom(a), Self::Custom(b)) => a.eq_any(b.as_ref()),
            _ => false,
        }
    }
}

/// One raw draft entry paired with its optional parse blocker error.
#[derive(Clone, Debug, PartialEq)]
pub struct RawDraftEntry<E> {
    /// The latest unparsed or formatted raw draft value.
    pub draft: RawDraftValue,
    /// Present when parsing the raw draft into the typed field value failed.
    pub parse_error: Option<E>,
}

impl<E> RawDraftEntry<E> {
    /// Creates a clean (successfully parsed) raw draft entry.
    pub fn clean(draft: RawDraftValue) -> Self {
        Self {
            draft,
            parse_error: None,
        }
    }

    /// Creates a parse-blocked raw draft entry.
    pub fn blocked(draft: RawDraftValue, error: E) -> Self {
        Self {
            draft,
            parse_error: Some(error),
        }
    }

    /// Returns `true` if this entry currently holds a parse error blocking typed validation/submit.
    pub fn is_parse_blocked(&self) -> bool {
        self.parse_error.is_some()
    }

    /// Returns the raw text if this draft is [`RawDraftValue::Text`].
    pub fn as_text(&self) -> Option<&str> {
        self.draft.as_text()
    }

    /// Downcasts a custom draft to `&D`.
    pub fn downcast_ref<D: 'static>(&self) -> Option<&D> {
        self.draft.downcast_ref::<D>()
    }
}
