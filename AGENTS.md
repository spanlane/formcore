# `formcore` Workspace Instructions

Pure Rust, UI-, DOM-, Dioxus-, and async-runtime-agnostic headless form state machine workspace.

## Architecture Invariants

- **`#![no_std]` + `extern crate alloc` + `#![forbid(unsafe_code)]`**: `formcore` has zero mandatory dependencies (`default = ["std"]`, optional `serde` with `default-features = false, features = ["alloc", "derive"]`). Never add `dioxus`, `web-sys`, `tokio`, or `futures-timer` dependencies to this workspace.
- **Arbitrary-Depth `FieldIdentity`**: All field and nested collection item addresses use hierarchical `IdentitySegment::{Field, Item}` slices (`Send + Sync`, lexicographical `BTreeMap` subtree range support) with a single form-wide monotonic `next_item_id: u64` counter that never rewinds across `reset`/`reinitialize`/`restore`.
- **Host-Neutral Effects (`FormEffects` & `DirtySet`)**: Every mutating `FormCore` method returns `FormEffects`. Never spawn async tasks or sleep inside `formcore`.
- **Fail-Closed External Path Resolution**: External validator diagnostics (`formcore-garde`, Wave 2 `formcore-validator`/`formcore-vld`) resolve against live `CollectionRegistry` (sync) or run-start `CapturedCollectionAddressing` (async), failing closed to `ValidationTarget::Form` with `DiagnosticRouteProvenance`.

## Validation Commands

- `#![no_std]` check: `cargo check -p formcore -p formcore-derive --no-default-features`
- Full workspace tests: `cargo test --workspace`
