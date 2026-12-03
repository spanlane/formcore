# formcore

**Pure Rust, UI- and runtime-agnostic headless form state machine, typed field paths, raw draft parse blockers, and validation engine (`#![no_std]` + `alloc`).**

[![Crates.io](https://img.shields.io/crates/v/formcore.svg)](https://crates.io/crates/formcore)
[![docs.rs](https://docs.rs/formcore/badge.svg)](https://docs.rs/formcore)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](https://github.com/techton7/formcore/blob/main/LICENSE-MIT)

## Overview

`formcore` is a pure-Rust (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`) headless form engine with zero UI, DOM, or async-runtime dependencies. Every mutating method on `FormCore<M, E>` returns `FormEffects` (carrying a fine-grained `DirtySet` and host-neutral `FormEffect` commands) without spawning tasks, timers, or touching a renderer.

Key capabilities:

- **Typed arbitrary-depth field & collection paths (`path`, `identity`, `store`)**: Total `FieldPath<M, V>` and fallible `ItemPath<M, V>` / `CollectionPath<M, T>` with stable `CollectionItemId` tracking across reorders and removals.
- **Raw draft parse blockers (`draft`)**: Preserves unparseable user input (`RawDraftEntry`, `RawDraftValue`, `AnyDraft`) alongside typed model values while blocking submission until resolved.
- **Sync, async & linked validation (`validation`, `debounce`)**: Configurable `ValidationLogic`, `ValidationTrigger` (`CHANGE`, `BLUR`, `SUBMIT`), cycle-safe `SiblingLinkRule` propagation, and host-neutral `DebounceQueue`.
- **External path resolution (`resolver`)**: Maps dot/bracket server or schema error paths (`ExternalPathSchema`, `resolve_external_path`) back to stable `FieldIdentity` targets.
- **Submission lifecycle (`submission`)**: Explicit `SubmitIntent`, `SubmitBlocker`, `SubmissionSnapshot`, and `SubmissionOutcome` transitions.
- **Serializable snapshots (`snapshot`, `serde` feature)**: Capture and restore form state via `FormStateSnapshot`.

## Workspace Crates

| Crate | Description |
|---|---|
| `formcore` | Core `#![no_std]` + `alloc` form state machine, typed paths, raw drafts, validation, and submission engine. |
| `formcore-derive` | Procedural `#[derive(Form)]` macro supporting generic structs, raw identifiers, all 8 serde `rename_all` rules, and `#![no_std]`. |
| `formcore-garde` | Renderer-agnostic `garde` (`0.23`) validation adapter with `NoKey` normalization and arbitrary-depth collection resolution. |
| `formcore-validator` | Renderer-agnostic `validator` (`0.21`) adapter with deterministic error ordering, `__all__` schema routing, and `ValidateArgs` support. |
| `formcore-vld` | Renderer-agnostic, WASM-compatible `vld` (`0.9`) validation adapter with direct `PathSegment` routing and `VldServerError` bridges. |

## Quick Start

```toml
[dependencies]
formcore = "0.1"
formcore-derive = "0.1"
```

```rust
use formcore::{Form, FormCore, ValidationTrigger};
use formcore_derive::Form;

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct LoginForm {
    email: String,
}

let mut form = FormCore::new(LoginForm::default());
let email_path = LoginForm::fields().email();

form.register_sync_field_validator(
    email_path.clone(),
    ValidationTrigger::CHANGE,
    |email, _model| {
        if email.contains('@') {
            vec![]
        } else {
            vec!["Enter a valid email address".to_owned()]
        }
    },
);

let _effects = form.set_field(&email_path, "invalid".to_owned());
assert_eq!(form.field_errors(email_path.identity()).len(), 1);
assert!(!form.can_submit());

let _effects = form.set_field(&email_path, "user@example.com".to_owned());
assert!(form.field_errors(email_path.identity()).is_empty());
assert!(form.can_submit());
```

## Feature Flags

- `default = ["std"]`
- `std`: Enables `std` support (propagates `serde?/std`). Disable with `default-features = false` for `#![no_std]` + `alloc`.
- `serde`: Enables `serde` serialization/deserialization and the `snapshot` (`FormStateSnapshot`) module.

## Related Crates

- [`formoxus`](https://github.com/techton7/formoxus) — Headless Dioxus (`0.8.0-alpha.4`) form management facade powered by `formcore`.

## License

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](https://github.com/techton7/formcore/blob/main/LICENSE-APACHE))
- MIT license ([LICENSE-MIT](https://github.com/techton7/formcore/blob/main/LICENSE-MIT))

at your option.
