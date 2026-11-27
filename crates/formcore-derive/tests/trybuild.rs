#[test]
fn derive_form_ui_tests() {
    let t = trybuild::TestCases::new();
    t.pass("tests/ui/pass_generics_and_rules.rs");
    t.pass("tests/ui/pass_no_std.rs");
    t.compile_fail("tests/ui/fail_duplicate_name.rs");
    t.compile_fail("tests/ui/fail_enum.rs");
    t.compile_fail("tests/ui/fail_tuple_struct.rs");
    t.compile_fail("tests/ui/fail_unit_struct.rs");
    t.compile_fail("tests/ui/fail_union.rs");
}
