#![forbid(unsafe_code)]

//! Procedural `#[derive(Form)]` macro for `formcore`.
//!
//! Supports generic named structs (type parameters, lifetimes, const generics, `where` clauses),
//! `#[form(crate = "...")]` (default `::formcore`), all 8 serde `rename_all` policies,
//! `#[form(name = "...")]`, `#[form(skip)]`, `r#` raw identifier stripping, duplicate rendered
//! field-name detection, and `#![no_std]`-compatible code emission.

use proc_macro::TokenStream;
use syn::{DeriveInput, parse_macro_input};

/// Derives `Form` and `EnumerableStaticFields` for a named struct (including generic structs).
#[proc_macro_derive(Form, attributes(form))]
pub fn derive_form(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand_form(input) {
        Ok(tokens) => tokens.into(),
        Err(err) => err.to_compile_error().into(),
    }
}

fn expand_form(input: DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let contract = FormStructContract::from_derive_input(input)?;
    Ok(contract.expand())
}

struct FormStructContract {
    model_ident: syn::Ident,
    fields_ident: syn::Ident,
    visibility: syn::Visibility,
    generics: syn::Generics,
    crate_path: syn::Path,
    fields: Vec<FieldContract>,
}

struct FieldContract {
    field_ident: syn::Ident,
    field_ty: syn::Type,
    visibility: syn::Visibility,
    identity: String,
    field_name: String,
    field_name_span: proc_macro2::Span,
}

impl FormStructContract {
    fn from_derive_input(input: DeriveInput) -> syn::Result<Self> {
        let options = FormModelOptions::from_attrs(&input.attrs)?;
        let model_ident = input.ident;
        let fields_ident = quote::format_ident!("{}Fields", model_ident);
        let visibility = input.vis;
        let generics = input.generics;

        let named_fields = match input.data {
            syn::Data::Struct(data) => match data.fields {
                syn::Fields::Named(named) => named.named,
                syn::Fields::Unnamed(fields) => {
                    return Err(syn::Error::new_spanned(
                        fields,
                        "#[derive(Form)] supports named structs only; tuple structs are not supported",
                    ));
                }
                syn::Fields::Unit => {
                    return Err(syn::Error::new_spanned(
                        &model_ident,
                        "#[derive(Form)] supports named structs only; unit structs are not supported",
                    ));
                }
            },
            syn::Data::Enum(data) => {
                return Err(syn::Error::new_spanned(
                    data.enum_token,
                    "#[derive(Form)] supports named structs only; enums are not supported",
                ));
            }
            syn::Data::Union(data) => {
                return Err(syn::Error::new_spanned(
                    data.union_token,
                    "#[derive(Form)] supports named structs only; unions are not supported",
                ));
            }
        };

        let mut fields = Vec::new();
        for field in named_fields {
            if let Some(contract) = FieldContract::from_field(field, options.rename_all)? {
                fields.push(contract);
            }
        }

        reject_duplicate_rendered_names(&fields)?;

        Ok(Self {
            model_ident,
            fields_ident,
            visibility,
            generics,
            crate_path: options.crate_path,
            fields,
        })
    }

    fn expand(&self) -> proc_macro2::TokenStream {
        let model_ident = &self.model_ident;
        let fields_ident = &self.fields_ident;
        let visibility = &self.visibility;
        let crate_path = &self.crate_path;

        let (impl_generics, ty_generics, where_clause) = self.generics.split_for_impl();

        // Build bound-free generic declarations for the generated `*Fields` ZST so that
        // `Clone`, `Copy`, `Debug`, `Default`, `PartialEq`, `Eq` hold without extra bounds on `T`.
        let has_generics = !self.generics.params.is_empty();
        let mut decl_params = syn::punctuated::Punctuated::<syn::GenericParam, syn::Token![,]>::new();
        let mut phantom_elems: Vec<proc_macro2::TokenStream> = Vec::new();

        for param in &self.generics.params {
            match param {
                syn::GenericParam::Lifetime(lt) => {
                    let ident = &lt.lifetime;
                    decl_params.push(syn::parse_quote!(#ident));
                    phantom_elems.push(quote::quote!(&#ident ()));
                }
                syn::GenericParam::Type(ty_param) => {
                    let ident = &ty_param.ident;
                    decl_params.push(syn::parse_quote!(#ident));
                    phantom_elems.push(quote::quote!(*const #ident));
                }
                syn::GenericParam::Const(const_param) => {
                    let ident = &const_param.ident;
                    let ty = &const_param.ty;
                    decl_params.push(syn::parse_quote!(const #ident: #ty));
                }
            }
        }

        let (struct_decl, fields_ctor, bound_free_impls) = if !has_generics {
            (
                quote::quote! {
                    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
                    #visibility struct #fields_ident;
                },
                quote::quote!(#fields_ident),
                quote::quote!(),
            )
        } else {
            let phantom_ty = if phantom_elems.is_empty() {
                quote::quote!(#crate_path::__private::PhantomData<()>)
            } else {
                quote::quote!(#crate_path::__private::PhantomData<fn() -> (#(#phantom_elems,)*)>)
            };
            let decl_generics_tokens = quote::quote!(<#decl_params>);
            let fields_name_str = fields_ident.to_string();
            (
                quote::quote! {
                    #visibility struct #fields_ident #decl_generics_tokens (#phantom_ty);
                },
                quote::quote!(#fields_ident(#crate_path::__private::PhantomData)),
                quote::quote! {
                    impl #decl_generics_tokens ::core::clone::Clone for #fields_ident #ty_generics {
                        fn clone(&self) -> Self {
                            *self
                        }
                    }

                    impl #decl_generics_tokens ::core::marker::Copy for #fields_ident #ty_generics {}

                    impl #decl_generics_tokens ::core::default::Default for #fields_ident #ty_generics {
                        fn default() -> Self {
                            #fields_ident(#crate_path::__private::PhantomData)
                        }
                    }

                    impl #decl_generics_tokens ::core::cmp::PartialEq for #fields_ident #ty_generics {
                        fn eq(&self, _other: &Self) -> bool {
                            true
                        }
                    }

                    impl #decl_generics_tokens ::core::cmp::Eq for #fields_ident #ty_generics {}

                    impl #decl_generics_tokens #crate_path::__private::fmt::Debug for #fields_ident #ty_generics {
                        fn fmt(&self, f: &mut #crate_path::__private::fmt::Formatter<'_>) -> #crate_path::__private::fmt::Result {
                            f.write_str(#fields_name_str)
                        }
                    }
                },
            )
        };

        let accessors = self.fields.iter().map(|field| {
            let field_ident = &field.field_ident;
            let field_ty = &field.field_ty;
            let vis = &field.visibility;
            let identity = &field.identity;
            let field_name = &field.field_name;
            quote::quote! {
                #vis fn #field_ident(&self) -> #crate_path::FieldPath<#model_ident #ty_generics, #field_ty> {
                    #crate_path::FieldPath::direct(
                        #identity,
                        #field_name,
                        |model: &#model_ident #ty_generics| &model.#field_ident,
                        |model: &mut #model_ident #ty_generics| &mut model.#field_ident,
                    )
                }
            }
        });

        let static_entries = self.fields.iter().map(|field| {
            let identity = &field.identity;
            let field_name = &field.field_name;
            quote::quote! {
                #crate_path::StaticFieldEntry::new(#identity, #field_name)
            }
        });

        quote::quote! {
            #struct_decl
            #bound_free_impls

            impl #impl_generics #fields_ident #ty_generics #where_clause {
                #(#accessors)*
            }

            impl #impl_generics #crate_path::Form for #model_ident #ty_generics #where_clause {
                type Fields = #fields_ident #ty_generics;

                fn fields() -> Self::Fields {
                    #fields_ctor
                }
            }

            impl #impl_generics #crate_path::EnumerableStaticFields for #model_ident #ty_generics #where_clause {
                fn static_field_entries() -> #crate_path::__private::Vec<#crate_path::StaticFieldEntry> {
                    #crate_path::__private::vec![#(#static_entries),*]
                }
            }
        }
    }
}

impl FieldContract {
    fn from_field(field: syn::Field, rename_all: Option<RenameRule>) -> syn::Result<Option<Self>> {
        let options = FormFieldOptions::from_attrs(&field.attrs)?;
        if options.skip {
            return Ok(None);
        }

        let field_ident = field
            .ident
            .ok_or_else(|| syn::Error::new_spanned(&field.ty, "expected a named field"))?;
        let raw_name = field_ident.to_string();
        let identity = raw_name
            .strip_prefix("r#")
            .unwrap_or(&raw_name)
            .to_owned();

        let (field_name, field_name_span) = match options.name {
            Some((name, span)) => (name, span),
            None => {
                let rendered = match rename_all {
                    Some(rule) => rule.apply(&identity),
                    None => identity.clone(),
                };
                (rendered, field_ident.span())
            }
        };

        Ok(Some(Self {
            field_ident,
            field_ty: field.ty,
            visibility: field.vis,
            identity,
            field_name,
            field_name_span,
        }))
    }
}

fn reject_duplicate_rendered_names(fields: &[FieldContract]) -> syn::Result<()> {
    for (idx, field) in fields.iter().enumerate() {
        for previous in &fields[..idx] {
            if previous.field_name == field.field_name {
                return Err(syn::Error::new(
                    field.field_name_span,
                    format!(
                        "duplicate rendered field name `{}` for fields `{}` and `{}`",
                        field.field_name, previous.identity, field.identity
                    ),
                ));
            }
        }
    }
    Ok(())
}

struct FormModelOptions {
    crate_path: syn::Path,
    rename_all: Option<RenameRule>,
}

impl Default for FormModelOptions {
    fn default() -> Self {
        Self {
            crate_path: syn::parse_quote!(::formcore),
            rename_all: None,
        }
    }
}

impl FormModelOptions {
    fn from_attrs(attrs: &[syn::Attribute]) -> syn::Result<Self> {
        let mut options = Self::default();
        for attr in attrs {
            if !attr.path().is_ident("form") {
                continue;
            }
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("crate") {
                    let value = meta.value()?.parse::<syn::LitStr>()?;
                    options.crate_path = value.parse()?;
                    return Ok(());
                }
                if meta.path.is_ident("rename_all") {
                    let value = meta.value()?.parse::<syn::LitStr>()?;
                    options.rename_all = Some(RenameRule::from_lit(&value)?);
                    return Ok(());
                }
                Err(meta.error("unsupported #[form(...)] struct attribute"))
            })?;
        }
        Ok(options)
    }
}

#[derive(Default)]
struct FormFieldOptions {
    name: Option<(String, proc_macro2::Span)>,
    skip: bool,
}

impl FormFieldOptions {
    fn from_attrs(attrs: &[syn::Attribute]) -> syn::Result<Self> {
        let mut options = Self::default();
        for attr in attrs {
            if !attr.path().is_ident("form") {
                continue;
            }
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("name") {
                    let value = meta.value()?.parse::<syn::LitStr>()?;
                    let rendered = value.value();
                    if rendered.is_empty() {
                        return Err(syn::Error::new_spanned(
                            &value,
                            "#[form(name = \"...\")] must not be empty",
                        ));
                    }
                    options.name = Some((rendered, value.span()));
                    return Ok(());
                }
                if meta.path.is_ident("skip") {
                    options.skip = true;
                    return Ok(());
                }
                Err(meta.error("unsupported #[form(...)] field attribute"))
            })?;
        }
        Ok(options)
    }
}

#[derive(Clone, Copy)]
enum RenameRule {
    LowerCase,
    UpperCase,
    PascalCase,
    CamelCase,
    SnakeCase,
    ScreamingSnakeCase,
    KebabCase,
    ScreamingKebabCase,
}

impl RenameRule {
    fn from_lit(lit: &syn::LitStr) -> syn::Result<Self> {
        match lit.value().as_str() {
            "lowercase" => Ok(Self::LowerCase),
            "UPPERCASE" => Ok(Self::UpperCase),
            "PascalCase" => Ok(Self::PascalCase),
            "camelCase" => Ok(Self::CamelCase),
            "snake_case" => Ok(Self::SnakeCase),
            "SCREAMING_SNAKE_CASE" => Ok(Self::ScreamingSnakeCase),
            "kebab-case" => Ok(Self::KebabCase),
            "SCREAMING-KEBAB-CASE" => Ok(Self::ScreamingKebabCase),
            _ => Err(syn::Error::new_spanned(
                lit,
                "unsupported #[form(rename_all = ...)] rule; expected one of \"lowercase\", \"UPPERCASE\", \"PascalCase\", \"camelCase\", \"snake_case\", \"SCREAMING_SNAKE_CASE\", \"kebab-case\", \"SCREAMING-KEBAB-CASE\"",
            )),
        }
    }

    fn apply(self, field: &str) -> String {
        match self {
            Self::LowerCase => field.to_ascii_lowercase(),
            Self::UpperCase => field.to_ascii_uppercase(),
            Self::SnakeCase => field.to_owned(),
            Self::ScreamingSnakeCase => field.to_ascii_uppercase(),
            Self::KebabCase => field.replace('_', "-"),
            Self::ScreamingKebabCase => field.to_ascii_uppercase().replace('_', "-"),
            Self::PascalCase => to_pascal_case(field),
            Self::CamelCase => {
                let pascal = to_pascal_case(field);
                let mut chars = pascal.chars();
                match chars.next() {
                    Some(first) => {
                        let mut out = String::with_capacity(pascal.len());
                        out.push(first.to_ascii_lowercase());
                        out.push_str(chars.as_str());
                        out
                    }
                    None => pascal,
                }
            }
        }
    }
}

fn to_pascal_case(field: &str) -> String {
    let mut out = String::with_capacity(field.len());
    let mut capitalize = true;
    for ch in field.chars() {
        if ch == '_' {
            capitalize = true;
        } else if capitalize {
            out.push(ch.to_ascii_uppercase());
            capitalize = false;
        } else {
            out.push(ch);
        }
    }
    out
}
