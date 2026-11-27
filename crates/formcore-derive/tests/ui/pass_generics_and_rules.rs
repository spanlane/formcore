use formcore::{EnumerableStaticFields, FieldIdentity, Form};
use formcore_derive::Form;

#[derive(Form)]
#[form(rename_all = "camelCase")]
struct FilterForm<'a, T: Clone + PartialEq + 'static, const N: usize = 4>
where
    T: Default,
{
    query_text: &'a str,
    r#type: T,
    #[form(name = "explicit-name")]
    other_field: [u8; N],
    #[form(skip)]
    _ignored: bool,
}

#[derive(Form)]
#[form(crate = "::formcore", rename_all = "SCREAMING-KEBAB-CASE")]
struct HeaderForm {
    content_type: String,
}

fn main() {
    let f = FilterForm::<String, 4>::fields();
    assert_eq!(f.query_text().field_name(), "queryText");
    assert_eq!(f.r#type().identity(), &FieldIdentity::field("type"));
    assert_eq!(f.r#type().field_name(), "type");
    assert_eq!(f.other_field().field_name(), "explicit-name");
    assert_eq!(FilterForm::<String, 4>::static_field_entries().len(), 3);

    assert_eq!(HeaderForm::fields().content_type().field_name(), "CONTENT-TYPE");
}
