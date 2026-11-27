#![no_std]

extern crate std as _;

// Shadow `::std` so any macro-emitted `::std::...` path fails to compile.
#[allow(dead_code)]
mod std {}

use formcore::{EnumerableStaticFields, Form};
use formcore_derive::Form;

#[derive(Form)]
#[form(rename_all = "kebab-case")]
struct NoStdForm<'a, T> {
    user_label: &'a str,
    r#match: T,
}

fn main() {
    let fields = NoStdForm::<u32>::fields();
    assert_eq!(fields.user_label().field_name(), "user-label");
    assert_eq!(fields.r#match().field_name(), "match");
    let entries = NoStdForm::<u32>::static_field_entries();
    assert_eq!(entries.len(), 2);
}
