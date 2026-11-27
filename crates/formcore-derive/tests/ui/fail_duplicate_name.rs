use formcore_derive::Form;

#[derive(Form)]
#[form(rename_all = "camelCase")]
struct DuplicateNames {
    first_name: String,
    #[form(name = "firstName")]
    other: String,
}

fn main() {}
