use formcore::{EnumerableStaticFields, FieldIdentity, FieldPath, Form, FormCore};
use formcore_derive::Form;

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct Address {
    city: String,
    zip: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct Customer {
    name: String,
    address: Address,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct SubEntry {
    label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct RowEntry {
    title: String,
    note: Option<String>,
    sub: Vec<SubEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct InvoiceForm {
    customer: Customer,
    rows: Vec<RowEntry>,
}

#[derive(Clone, Debug, PartialEq, Form)]
#[form(rename_all = "camelCase")]
struct FilterForm<'a, T: Clone + PartialEq + 'static, const N: usize = 4>
where
    T: Default,
{
    query_text: &'a str,
    r#type: String,
    #[form(name = "custom-tag")]
    tag_value: T,
    #[form(skip)]
    _skipped: [u8; N],
}

#[derive(Clone, Debug, Default, Form)]
#[form(rename_all = "lowercase")]
struct LowerForm {
    first_name: String,
}
#[derive(Clone, Debug, Default, Form)]
#[form(rename_all = "UPPERCASE")]
struct UpperForm {
    first_name: String,
}
#[derive(Clone, Debug, Default, Form)]
#[form(rename_all = "PascalCase")]
struct PascalForm {
    first_name: String,
}
#[derive(Clone, Debug, Default, Form)]
#[form(rename_all = "camelCase")]
struct CamelForm {
    first_name: String,
}
#[derive(Clone, Debug, Default, Form)]
#[form(rename_all = "snake_case")]
struct SnakeForm {
    first_name: String,
}
#[derive(Clone, Debug, Default, Form)]
#[form(rename_all = "SCREAMING_SNAKE_CASE")]
struct ScreamingSnakeForm {
    first_name: String,
}
#[derive(Clone, Debug, Default, Form)]
#[form(rename_all = "kebab-case")]
struct KebabForm {
    first_name: String,
}
#[derive(Clone, Debug, Default, Form)]
#[form(rename_all = "SCREAMING-KEBAB-CASE")]
struct ScreamingKebabForm {
    first_name: String,
}

static FALLBACK_A: String = String::new();
static FALLBACK_B: String = String::new();

#[test]
fn fm_fc_02_generic_derive_raw_ident_and_all_eight_rename_rules() {
    let fields = FilterForm::<String, 4>::fields();
    assert_eq!(fields.query_text().field_name(), "queryText");
    assert_eq!(fields.r#type().identity(), &FieldIdentity::field("type"));
    assert_eq!(fields.r#type().field_name(), "type");
    assert_eq!(fields.tag_value().field_name(), "custom-tag");

    // Skipped field is excluded from static entries.
    let entries = FilterForm::<String, 4>::static_field_entries();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].rust_ident, "query_text");
    assert_eq!(entries[1].rust_ident, "type");
    assert_eq!(entries[2].field_name, "custom-tag");

    // Verify all 8 serde rename_all policies.
    assert_eq!(LowerForm::fields().first_name().field_name(), "first_name");
    assert_eq!(UpperForm::fields().first_name().field_name(), "FIRST_NAME");
    assert_eq!(PascalForm::fields().first_name().field_name(), "FirstName");
    assert_eq!(CamelForm::fields().first_name().field_name(), "firstName");
    assert_eq!(SnakeForm::fields().first_name().field_name(), "first_name");
    assert_eq!(
        ScreamingSnakeForm::fields().first_name().field_name(),
        "FIRST_NAME"
    );
    assert_eq!(KebabForm::fields().first_name().field_name(), "first-name");
    assert_eq!(
        ScreamingKebabForm::fields().first_name().field_name(),
        "FIRST-NAME"
    );
}

#[test]
fn fm_fc_02_structural_field_path_equality_matrix() {
    // Direct == Direct
    assert_eq!(
        InvoiceForm::fields().customer(),
        InvoiceForm::fields().customer()
    );

    // Joined == Joined
    let joined_1 = InvoiceForm::fields()
        .customer()
        .join(Customer::fields().address())
        .join(Address::fields().city());
    let joined_2 = InvoiceForm::fields()
        .customer()
        .join(Customer::fields().address())
        .join(Address::fields().city());
    assert_eq!(joined_1, joined_2);
    assert_eq!(joined_1.field_name(), "customer.address.city");

    // `.or(&A) == .or(&A)` and `.or(&A) != .or(&B)`
    let zip_opt = InvoiceForm::fields()
        .customer()
        .join(Customer::fields().address())
        .join(Address::fields().zip());
    assert_eq!(zip_opt.or(&FALLBACK_A), zip_opt.or(&FALLBACK_A));
    assert_ne!(zip_opt.or(&FALLBACK_A), zip_opt.or(&FALLBACK_B));

    // Custom path equals its clone only.
    let custom_1 = FieldPath::custom(
        FieldIdentity::field("custom"),
        "custom",
        |m: &InvoiceForm| &m.customer.name,
        |m: &mut InvoiceForm| &mut m.customer.name,
    );
    let custom_2 = FieldPath::custom(
        FieldIdentity::field("custom"),
        "custom",
        |m: &InvoiceForm| &m.customer.name,
        |m: &mut InvoiceForm| &mut m.customer.name,
    );
    assert_eq!(custom_1, custom_1.clone());
    assert_ne!(custom_1, custom_2);
}

#[test]
fn fm_fc_02_item_path_fallible_resolution_some_and_reorder() {
    let mut form = FormCore::new(InvoiceForm {
        customer: Customer::default(),
        rows: vec![
            RowEntry {
                title: "First".into(),
                note: None,
                sub: vec![SubEntry {
                    label: "S0".into(),
                }],
            },
            RowEntry {
                title: "Second".into(),
                note: Some("hello".into()),
                sub: vec![],
            },
        ],
    });

    let row_ids = form
        .track_collection(&InvoiceForm::fields().rows())
        .expect("rows tracked");
    let r0 = row_ids[0];
    let r1 = row_ids[1];

    let sub_col = InvoiceForm::fields()
        .rows()
        .item(r0)
        .join(RowEntry::fields().sub());
    let sub_ids = form.track_collection(&sub_col).expect("sub tracked");
    let s0 = sub_ids[0];
    let sub_label = sub_col.item(s0).join(SubEntry::fields().label());

    assert_eq!(
        sub_label.live_field_name(form.collections()).as_deref(),
        Some("rows[0].sub[0].label")
    );

    // Non-materializing `.some()` returns None when Option is None and does not mutate model.
    let r0_note_some = InvoiceForm::fields()
        .rows()
        .item(r0)
        .join(RowEntry::fields().note())
        .some();
    assert_eq!(form.item_value(&r0_note_some), None);
    assert!(form.set_item_field(&r0_note_some, "x".into()).is_none());
    assert_eq!(form.values().rows[0].note, None);

    let r1_note_some = InvoiceForm::fields()
        .rows()
        .item(r1)
        .join(RowEntry::fields().note())
        .some();
    assert_eq!(form.item_value(&r1_note_some).map(String::as_str), Some("hello"));

    // Swap rows: live_field_name reflects updated index while ItemPath still resolves cleanly.
    let _ = form
        .collection_swap(&InvoiceForm::fields().rows(), r0, r1)
        .expect("swap");
    assert_eq!(
        sub_label.live_field_name(form.collections()).as_deref(),
        Some("rows[1].sub[0].label")
    );
    assert_eq!(form.item_value(&sub_label).map(String::as_str), Some("S0"));

    // Remove inner item -> returns None without panic.
    let _ = form.collection_remove(&sub_col, s0).expect("remove inner");
    assert_eq!(form.item_value(&sub_label), None);
    assert_eq!(sub_label.live_field_name(form.collections()), None);
    assert!(form.set_item_field(&sub_label, "nope".into()).is_none());

    // Remove outer item -> returns None without panic.
    let r0_title = InvoiceForm::fields()
        .rows()
        .item(r0)
        .join(RowEntry::fields().title());
    let _ = form
        .collection_remove(&InvoiceForm::fields().rows(), r0)
        .expect("remove outer");
    assert_eq!(form.item_value(&r0_title), None);
    assert!(form.set_item_field(&r0_title, "nope".into()).is_none());
}
