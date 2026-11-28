use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use formcore::{
    DiagnosticRouteProvenance, ExternalPathSchema, ExternalPathSegment, FieldIdentity, Form,
    FormCore, FormEffect, TargetResolutionFailure, ValidationEvent, ValidationTarget,
    ValidationTrigger,
};
use formcore_derive::Form;
use formcore_validator::{
    SCHEMA_ERROR_KEY, ValidatorValidationExt, format_external_path_segments, map_validator_errors,
    map_validator_errors_with_hooks,
};
use validator::{Validate, ValidationError, ValidationErrors};

#[derive(Clone, Debug, Default, PartialEq, Form, Validate)]
struct MultiFieldForm {
    #[validate(length(min = 3))]
    zeta: String,
    #[validate(length(min = 3, message = "alpha too short"))]
    alpha: String,
    #[validate(length(min = 3))]
    middle: String,
    #[validate(length(min = 3, message = "beta too short"))]
    beta: String,
}

#[derive(Clone, Debug, Default, PartialEq, Form, Validate)]
#[validate(schema(function = "validate_root_schema"))]
struct RootSchemaForm {
    #[validate(length(min = 2))]
    password: String,
    #[validate(length(min = 2))]
    confirm: String,
}

fn validate_root_schema(form: &RootSchemaForm) -> Result<(), ValidationError> {
    if form.password != form.confirm {
        return Err(ValidationError::new("password_mismatch").with_message(Cow::Borrowed("passwords do not match")));
    }
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq, Form, Validate)]
#[validate(schema(function = "validate_address_schema"))]
struct Address {
    city: String,
    postal_code: String,
}

fn validate_address_schema(addr: &Address) -> Result<(), ValidationError> {
    if addr.city.is_empty() && addr.postal_code.is_empty() {
        return Err(ValidationError::new("address_incomplete").with_message(Cow::Borrowed("city or postal_code required")));
    }
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq, Form, Validate)]
#[validate(schema(function = "validate_line_schema"))]
struct LineItem {
    #[validate(length(min = 2))]
    sku: String,
    #[validate(range(min = 1))]
    quantity: i32,
    max_quantity: i32,
}

fn validate_line_schema(item: &LineItem) -> Result<(), ValidationError> {
    if item.quantity > item.max_quantity {
        return Err(ValidationError::new("exceeds_max_quantity").with_message(Cow::Borrowed("quantity exceeds max")));
    }
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq, Form, Validate)]
struct OrderForm {
    #[validate(nested)]
    address: Address,
    #[validate(nested)]
    lines: Vec<LineItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Form, Validate)]
struct MatrixCell {
    #[validate(range(min = 1, message = "cell must be positive"))]
    value: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Form, Validate)]
struct MatrixForm {
    #[validate(nested)]
    matrix: Vec<Vec<MatrixCell>>,
}

#[derive(Clone, Debug, Default, PartialEq, Form, Validate)]
struct OptionItemsForm {
    #[validate(nested)]
    items: Option<Vec<LineItem>>,
}

struct MinLenCtx {
    min_len: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Form, Validate)]
#[validate(context = MinLenCtx)]
struct ImmutableCtxForm {
    #[validate(custom(function = "check_min_len_ctx", use_context))]
    code: String,
}

fn check_min_len_ctx(val: &str, ctx: &MinLenCtx) -> Result<(), ValidationError> {
    if val.len() < ctx.min_len {
        return Err(ValidationError::new("too_short").with_message(Cow::Borrowed("code below min_len")));
    }
    Ok(())
}

struct CountingMutCtx {
    min_len: usize,
    calls: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct MutableCtxForm {
    code: String,
}

impl<'v> validator::ValidateArgs<'v> for MutableCtxForm {
    type Args = &'v mut CountingMutCtx;

    fn validate_with_args(&self, args: Self::Args) -> Result<(), ValidationErrors> {
        args.calls += 1;
        if self.code.len() < args.min_len {
            let mut errs = ValidationErrors::new();
            let err = ValidationError::new("mut_too_short")
                .with_message(Cow::Owned(format!("attempt {}: code too short", args.calls)));
            errs.add("code", err);
            return Err(errs);
        }
        Ok(())
    }
}

#[test]
fn fm_fc_07_deterministic_ordering_and_default_string_error() {
    let model = MultiFieldForm {
        zeta: "z".into(),
        alpha: "a".into(),
        middle: "m".into(),
        beta: "b".into(),
    };
    let form = FormCore::new(model.clone());
    let schema = ExternalPathSchema::derived::<MultiFieldForm>();

    // Run repeatedly across freshly constructed ValidationErrors to verify HashMap ordering never leaks.
    let mut expected: Option<Vec<(ValidationTarget, String)>> = None;
    for _ in 0..25 {
        let errs = model.validate().expect_err("must fail validation");
        let mapped = map_validator_errors(&errs, &schema, form.collections(), |diag| {
            diag.default_string_error()
        });
        assert_eq!(
            mapped,
            vec![
                (
                    ValidationTarget::Field(FieldIdentity::field("alpha")),
                    "alpha too short".to_string()
                ),
                (
                    ValidationTarget::Field(FieldIdentity::field("beta")),
                    "beta too short".to_string()
                ),
                (
                    ValidationTarget::Field(FieldIdentity::field("middle")),
                    "length".to_string()
                ),
                (
                    ValidationTarget::Field(FieldIdentity::field("zeta")),
                    "length".to_string()
                ),
            ]
        );
        if let Some(prev) = &expected {
            assert_eq!(prev, &mapped);
        } else {
            expected = Some(mapped);
        }
    }

    // Verify deterministic_verbose_error sorts params lexicographically regardless of insertion order.
    let mut errs1 = ValidationErrors::new();
    let mut e1 = ValidationError::new("range");
    e1.add_param(Cow::Borrowed("z_param"), &99);
    e1.add_param(Cow::Borrowed("a_param"), &1);
    e1.add_param(Cow::Borrowed("m_param"), &50);
    errs1.add("alpha", e1);

    let mut errs2 = ValidationErrors::new();
    let mut e2 = ValidationError::new("range");
    e2.add_param(Cow::Borrowed("m_param"), &50);
    e2.add_param(Cow::Borrowed("z_param"), &99);
    e2.add_param(Cow::Borrowed("a_param"), &1);
    errs2.add("alpha", e2);

    let v1 = map_validator_errors(&errs1, &schema, form.collections(), |d| {
        d.deterministic_verbose_error()
    });
    let v2 = map_validator_errors(&errs2, &schema, form.collections(), |d| {
        d.deterministic_verbose_error()
    });
    assert_eq!(v1, v2);
    assert_eq!(
        v1[0].1,
        "range (a_param=1, m_param=50, z_param=99)".to_string()
    );
}

#[test]
fn fm_fc_07_literal_bracket_key_cannot_spoof_index() {
    let mut form = FormCore::new(OrderForm {
        address: Address {
            city: "Seoul".into(),
            postal_code: "06000".into(),
        },
        lines: vec![LineItem {
            sku: "AB".into(),
            quantity: 1,
            max_quantity: 10,
        }],
    });
    let _line_ids = form
        .track_collection(&OrderForm::fields().lines())
        .expect("lines tracked");

    let schema = ExternalPathSchema::derived::<OrderForm>()
        .with_nested("address", ExternalPathSchema::derived::<Address>())
        .with_collection("lines", ExternalPathSchema::derived::<LineItem>());

    let mut spoofed = ValidationErrors::new();
    spoofed.add(
        "lines[0].quantity",
        ValidationError::new("spoofed").with_message(Cow::Borrowed("spoofed error")),
    );

    let unmapped_seen = Rc::new(RefCell::new(Vec::<String>::new()));
    let u_clone = Rc::clone(&unmapped_seen);
    let hook = move |segs: &[ExternalPathSegment<'_>]| {
        u_clone.borrow_mut().push(format_external_path_segments(segs));
    };

    let mapped = map_validator_errors_with_hooks(
        &spoofed,
        &schema,
        form.collections(),
        Some(&hook),
        None,
        |diag| {
            assert_eq!(
                diag.segments(),
                &[ExternalPathSegment::Field("lines[0].quantity")]
            );
            assert_eq!(
                diag.provenance(),
                &DiagnosticRouteProvenance::UnmappedDiagnostic
            );
            diag.default_string_error()
        },
    );

    assert_eq!(
        mapped,
        vec![(ValidationTarget::Form, "spoofed error".to_string())]
    );
    assert_eq!(
        *unmapped_seen.borrow(),
        vec!["lines[0].quantity".to_string()]
    );
}

#[test]
fn fm_fc_07_schema_all_root_and_nested_routing() {
    // 1. Root #[validate(schema(...))] emits ["__all__"] -> FormRoot without invoking on_unmapped_path.
    let mut root_form = FormCore::new(RootSchemaForm {
        password: "secret".into(),
        confirm: "different".into(),
    });
    let unmapped_count = Rc::new(RefCell::new(0usize));
    let u_clone = Rc::clone(&unmapped_count);

    root_form
        .validator_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .derived_schema()
        .on_unmapped_path(move |_| {
            *u_clone.borrow_mut() += 1;
        })
        .register(|diag| {
            assert_eq!(
                diag.segments(),
                &[ExternalPathSegment::Field(SCHEMA_ERROR_KEY)]
            );
            assert_eq!(diag.provenance(), &DiagnosticRouteProvenance::FormRoot);
            diag.default_string_error()
        });

    let _ = root_form.validate_all(ValidationEvent::Submit);
    assert_eq!(*unmapped_count.borrow(), 0, "__all__ must not trigger on_unmapped_path");
    assert_eq!(
        root_form.form_errors(),
        vec![&"passwords do not match".to_string()]
    );

    // 2. Nested struct schema error [Field("address"), Field("__all__")] targets `address`,
    //    and nested collection item schema error [Field("lines"), Index(0), Field("__all__")] targets `lines[id0]`.
    let mut order_form = FormCore::new(OrderForm {
        address: Address {
            city: String::new(),
            postal_code: String::new(),
        },
        lines: vec![LineItem {
            sku: "SKU-1".into(),
            quantity: 20,
            max_quantity: 5,
        }],
    });
    let line_ids = order_form
        .track_collection(&OrderForm::fields().lines())
        .expect("lines tracked");
    let line0 = line_ids[0];

    let order_schema = ExternalPathSchema::derived::<OrderForm>()
        .with_nested("address", ExternalPathSchema::derived::<Address>())
        .with_collection("lines", ExternalPathSchema::derived::<LineItem>());

    let order_unmapped = Rc::new(RefCell::new(0usize));
    let ou_clone = Rc::clone(&order_unmapped);
    order_form
        .validator_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .schema(order_schema)
        .on_unmapped_path(move |_| {
            *ou_clone.borrow_mut() += 1;
        })
        .register_string_errors();

    let _ = order_form.validate_all(ValidationEvent::Submit);
    assert_eq!(*order_unmapped.borrow(), 0);
    assert!(order_form.form_errors().is_empty());
    assert_eq!(
        order_form.field_errors(&FieldIdentity::field("address")),
        vec![&"city or postal_code required".to_string()]
    );
    assert_eq!(
        order_form.field_errors(&FieldIdentity::field("lines").join_item(line0)),
        vec![&"quantity exceeds max".to_string()]
    );
}

#[test]
fn fm_fc_07_vec_vec_strips_tmp_validator_and_fails_closed_when_unregistered() {
    let mut form = FormCore::new(MatrixForm {
        matrix: vec![
            vec![MatrixCell { value: 5 }, MatrixCell { value: 0 }],
            vec![MatrixCell { value: 3 }],
        ],
    });
    let matrix_path = MatrixForm::fields().matrix();
    let row_ids = form.track_collection(&matrix_path).expect("track rows");
    let row0_path = matrix_path.item(row_ids[0]);
    let row0_cols = form.track_collection(&row0_path).expect("track row 0 cols");

    // Verify validator 0.21 emits nested errors and our adapter strips `_tmp_validator`.
    let raw_errors = form.values().validate().expect_err("matrix[0][1] invalid");

    // Case A: Registered with_element_collection resolves matrix[0][1].value cleanly.
    let registered_schema = ExternalPathSchema::derived::<MatrixForm>().with_collection(
        "matrix",
        ExternalPathSchema::new().with_element_collection(ExternalPathSchema::derived::<MatrixCell>()),
    );
    let mapped = map_validator_errors(&raw_errors, &registered_schema, form.collections(), |diag| {
        assert_eq!(
            diag.segments(),
            &[
                ExternalPathSegment::Field("matrix"),
                ExternalPathSegment::Index(0),
                ExternalPathSegment::Index(1),
                ExternalPathSegment::Field("value"),
            ]
        );
        assert_eq!(diag.formatted_path(), "matrix[0][1].value");
        assert_eq!(
            diag.provenance(),
            &DiagnosticRouteProvenance::ResolvedCollectionTarget
        );
        diag.default_string_error()
    });
    assert_eq!(
        mapped,
        vec![(
            ValidationTarget::Field(
                FieldIdentity::field("matrix")
                    .join_item(row_ids[0])
                    .join_item(row0_cols[1])
                    .join_field("value")
            ),
            "cell must be positive".to_string()
        )]
    );

    // Case B: Unregistered element_collection fails closed to Form with UnexpectedIndex.
    let unregistered_schema = ExternalPathSchema::derived::<MatrixForm>()
        .with_collection("matrix", ExternalPathSchema::new());
    let failures = Rc::new(RefCell::new(Vec::<TargetResolutionFailure>::new()));
    let f_clone = Rc::clone(&failures);
    let failure_hook = move |_: &[ExternalPathSegment<'_>], reason: &TargetResolutionFailure| {
        f_clone.borrow_mut().push(reason.clone());
    };
    let mapped_fail = map_validator_errors_with_hooks(
        &raw_errors,
        &unregistered_schema,
        form.collections(),
        None,
        Some(&failure_hook),
        |diag| diag.default_string_error(),
    );
    assert_eq!(
        mapped_fail,
        vec![(ValidationTarget::Form, "cell must be positive".to_string())]
    );
    assert!(matches!(
        failures.borrow().as_slice(),
        [TargetResolutionFailure::UnexpectedIndex { index: 1, .. }]
    ));
}

#[test]
fn fm_fc_07_option_vec_resolves_to_collection_item_id() {
    let mut form = FormCore::new(OptionItemsForm {
        items: Some(vec![LineItem {
            sku: "x".into(),
            quantity: 0,
            max_quantity: 10,
        }]),
    });
    let items_path = OptionItemsForm::fields().items().some();
    let item_ids = form
        .track_collection(&items_path)
        .expect("option items tracked");
    let id0 = item_ids[0];

    let schema = ExternalPathSchema::derived::<OptionItemsForm>()
        .with_collection("items", ExternalPathSchema::derived::<LineItem>());

    form.validator_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .schema(schema)
        .register_string_errors();

    let _ = form.validate_all(ValidationEvent::Submit);
    assert!(form.form_errors().is_empty());
    assert!(
        !form
            .field_errors(&FieldIdentity::field("items").join_item(id0).join_field("sku"))
            .is_empty()
    );
    assert!(
        !form
            .field_errors(&FieldIdentity::field("items").join_item(id0).join_field("quantity"))
            .is_empty()
    );
}

#[test]
fn fm_fc_07_validate_args_immutable_and_mut_context() {
    // Immutable context (`ValidateArgs<Args = &MinLenCtx>`)
    let mut immut_form = FormCore::new(ImmutableCtxForm { code: "ab".into() });
    immut_form
        .validator_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .derived_schema()
        .register_string_errors_with_context(MinLenCtx { min_len: 5 });

    let _ = immut_form.validate_all(ValidationEvent::Submit);
    assert_eq!(
        immut_form.field_errors(ImmutableCtxForm::fields().code().identity()),
        vec![&"code below min_len".to_string()]
    );

    // Mutable context (`ValidateArgs<Args = &mut CountingMutCtx>`)
    let mut mut_form = FormCore::new(MutableCtxForm { code: "ab".into() });
    mut_form
        .validator_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .derived_schema()
        .register_string_errors_with_mut_context(CountingMutCtx {
            min_len: 5,
            calls: 0,
        });

    let _ = mut_form.validate_all(ValidationEvent::Submit);
    assert_eq!(
        mut_form.field_errors(MutableCtxForm::fields().code().identity()),
        vec![&"attempt 1: code too short".to_string()]
    );

    let _ = mut_form.validate_all(ValidationEvent::Submit);
    assert_eq!(
        mut_form.field_errors(MutableCtxForm::fields().code().identity()),
        vec![&"attempt 2: code too short".to_string()]
    );
}

#[test]
fn fm_fc_07_async_mid_flight_reorder_resolves_against_captured_addressing() {
    let mut form = FormCore::new(OrderForm {
        address: Address {
            city: "Seoul".into(),
            postal_code: "06000".into(),
        },
        lines: vec![
            LineItem {
                sku: "x".into(), // invalid at index 0 when async run starts
                quantity: 1,
                max_quantity: 10,
            },
            LineItem {
                sku: "VALID-SKU".into(),
                quantity: 2,
                max_quantity: 10,
            },
        ],
    });
    let ids = form
        .track_collection(&OrderForm::fields().lines())
        .expect("lines tracked");
    let id1 = ids[0];
    let id2 = ids[1];

    let schema = ExternalPathSchema::derived::<OrderForm>()
        .with_nested("address", ExternalPathSchema::derived::<Address>())
        .with_collection("lines", ExternalPathSchema::derived::<LineItem>());

    let async_vid = form.register_async_form_validator(ValidationTrigger::MOUNT, 0, false);
    let init_fx = form.validate_initialization();
    let token = init_fx
        .effects
        .iter()
        .find_map(|e| match e {
            FormEffect::ScheduleAsyncValidation { token, .. } if token.validator_id == async_vid => {
                Some(*token)
            }
            _ => None,
        })
        .expect("async form token scheduled");

    let (run_start, _) = form
        .begin_async_validation(token)
        .expect("begin async run");
    let snapshot_model = form.values().clone();

    // Mid-flight reorder: swap [id1, id2] -> [id2, id1]
    let _ = form
        .collection_swap(&OrderForm::fields().lines(), id1, id2)
        .expect("swap");
    assert_eq!(form.collection_index_of(&OrderForm::fields().lines(), id2), Some(0));
    assert_eq!(form.collection_index_of(&OrderForm::fields().lines(), id1), Some(1));

    let errors = snapshot_model.validate().expect_err("snapshot has invalid sku");
    let mapped = map_validator_errors(&errors, &schema, &run_start.addressing, |diag| {
        diag.default_string_error()
    });
    assert_eq!(mapped.len(), 1);
    assert_eq!(
        mapped[0].0,
        ValidationTarget::Field(
            FieldIdentity::field("lines")
                .join_item(id1)
                .join_field("sku")
        ),
        "async validator diagnostic must resolve against run-start CapturedCollectionAddressing (id1, not swapped id2)"
    );
}
