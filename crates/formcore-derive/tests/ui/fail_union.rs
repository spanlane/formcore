use formcore_derive::Form;

#[derive(Form)]
union UnionForm {
    a: u32,
    b: f32,
}

fn main() {}
