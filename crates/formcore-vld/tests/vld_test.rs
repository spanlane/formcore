use std::cell::RefCell;
use std::rc::Rc;

use formcore::{
    DiagnosticRouteProvenance, ExternalPathSchema, FieldIdentity, Form, FormCore, FormEffect,
    TargetResolutionFailure, ValidationEvent, ValidationTarget, ValidationTrigger,
};
use formcore_derive::Form;
use formcore_vld::{
    VldValidationExt, map_vld_error, map_vld_error_with_hooks, map_vld_server_error,
    resolve_vld_path, vld_error_to_submit_errors, vld_server_error_to_submit_errors,
};
use serde::Serialize;
use vld::error::{IssueCode, PathSegment, VldError};
use vld::form::{FieldError, VldServerError};
use vld::schema::VldSchema;

#[derive(Clone, Debug, Default, PartialEq, Form, Serialize)]
struct Profile {
    display_name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Form, Serialize)]
struct LineItem {
    title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Form, Serialize)]
struct RuntimeSchemaForm {
    profile: Profile,
    items: Vec<LineItem>,
    matrix: Vec<Vec<i32>>,
}

#[derive(Clone, Debug, Default, PartialEq, Form, Serialize, vld::Validate)]
struct DerivedVldForm {
    #[serde(rename = "contactEmail")]
    #[form(name = "contactEmail")]
    #[vld(vld::string().email())]
    contact_email: String,
    #[vld(vld::number().int().min(18))]
    age: i64,
}

vld::schema! {
    struct MacroOrderSchema {
        email: String => vld::string().email(),
        items: Vec<MacroItemSchema> => vld::array(vld::nested!(MacroItemSchema)),
    }
}

vld::schema! {
    struct MacroItemSchema {
        title: String => vld::string().min(3),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Form, Serialize)]
struct MacroOrderForm {
    email: String,
    items: Vec<LineItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Form)]
struct FailingSerializeForm {
    label: String,
}

impl Serialize for FailingSerializeForm {
    fn serialize<S>(&self, _serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        Err(serde::ser::Error::custom("cannot serialize model"))
    }
}

#[test]
fn fm_fc_08_runtime_vld_schema_nested_object_array_and_matrix() {
    let mut form = FormCore::new(RuntimeSchemaForm {
        profile: Profile {
            display_name: "a".into(), // too short
        },
        items: vec![LineItem {
            title: "ok-title".into(),
        }, LineItem {
            title: "x".into(), // too short at index 1
        }],
        matrix: vec![vec![10, -5]], // negative at [0][1]
    });

    let item_ids = form
        .track_collection(&RuntimeSchemaForm::fields().items())
        .expect("track items");
    let matrix_row_ids = form
        .track_collection(&RuntimeSchemaForm::fields().matrix())
        .expect("track matrix rows");
    let row0_path = RuntimeSchemaForm::fields().matrix().item(matrix_row_ids[0]);
    let row0_col_ids = form.track_collection(&row0_path).expect("track matrix row 0");

    let vld_schema = vld::object()
        .field(
            "profile",
            vld::object().field("display_name", vld::string().min(3)),
        )
        .field(
            "items",
            vld::array(vld::object().field("title", vld::string().min(3))),
        )
        .field(
            "matrix",
            vld::array(vld::array(vld::number().int().min(0))),
        );

    let path_schema = ExternalPathSchema::derived::<RuntimeSchemaForm>()
        .with_nested("profile", ExternalPathSchema::derived::<Profile>())
        .with_collection("items", ExternalPathSchema::derived::<LineItem>())
        .with_collection(
            "matrix",
            ExternalPathSchema::new().with_element_collection(ExternalPathSchema::new()),
        );

    form.vld_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .schema(path_schema)
        .register_schema_string_errors(vld_schema);

    let _ = form.validate_all(ValidationEvent::Submit);

    let profile_name_id = FieldIdentity::field("profile").join_field("display_name");
    let item1_title_id = FieldIdentity::field("items")
        .join_item(item_ids[1])
        .join_field("title");
    let matrix_0_1_id = FieldIdentity::field("matrix")
        .join_item(matrix_row_ids[0])
        .join_item(row0_col_ids[1]);

    assert!(!form.field_errors(&profile_name_id).is_empty());
    assert!(!form.field_errors(&item1_title_id).is_empty());
    assert!(!form.field_errors(&matrix_0_1_id).is_empty());
    assert!(form.form_errors().is_empty());
}

#[test]
fn fm_fc_08_vld_parse_derive_serde_rename_and_schema_macro() {
    // 1. #[derive(vld::Validate)] with #[serde(rename = "contactEmail")] alignment
    let mut derived_form = FormCore::new(DerivedVldForm {
        contact_email: "not-an-email".into(),
        age: 12,
    });
    derived_form
        .vld_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .derived_schema()
        .register_parse_string_errors::<DerivedVldForm>();

    let _ = derived_form.validate_all(ValidationEvent::Submit);
    assert!(
        !derived_form
            .field_errors(DerivedVldForm::fields().contact_email().identity())
            .is_empty()
    );
    assert!(
        !derived_form
            .field_errors(DerivedVldForm::fields().age().identity())
            .is_empty()
    );
    assert!(derived_form.form_errors().is_empty());

    // 2. vld::schema! macro VldParse with nested collection
    let mut macro_form = FormCore::new(MacroOrderForm {
        email: "bad".into(),
        items: vec![LineItem { title: "x".into() }],
    });
    let ids = macro_form
        .track_collection(&MacroOrderForm::fields().items())
        .expect("track items");

    let schema = ExternalPathSchema::derived::<MacroOrderForm>()
        .with_collection("items", ExternalPathSchema::derived::<LineItem>());
    macro_form
        .vld_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .schema(schema)
        .register_parse_string_errors::<MacroOrderSchema>();

    let _ = macro_form.validate_all(ValidationEvent::Submit);
    assert!(
        !macro_form
            .field_errors(MacroOrderForm::fields().email().identity())
            .is_empty()
    );
    let item0_title = FieldIdentity::field("items")
        .join_item(ids[0])
        .join_field("title");
    assert!(!macro_form.field_errors(&item0_title).is_empty());
    assert!(macro_form.form_errors().is_empty());
}

#[test]
fn fm_fc_08_literal_dot_bracket_field_key_cannot_spoof_index() {
    let mut form = FormCore::new(MacroOrderForm {
        email: "ok@example.com".into(),
        items: vec![LineItem {
            title: "valid".into(),
        }],
    });
    let _ = form
        .track_collection(&MacroOrderForm::fields().items())
        .expect("track items");

    let schema = ExternalPathSchema::derived::<MacroOrderForm>()
        .with_collection("items", ExternalPathSchema::derived::<LineItem>());

    // A literal Field("items[0].title") MUST NOT be parsed into Field("items") + Index(0) + Field("title").
    let spoofed_path = vec![PathSegment::Field("items[0].title".into())];
    let resolved = resolve_vld_path(&spoofed_path, &schema, form.collections());
    assert_eq!(resolved.target, ValidationTarget::Form);
    assert_eq!(
        resolved.provenance,
        DiagnosticRouteProvenance::UnmappedDiagnostic
    );

    // Also verify via map_vld_error_with_hooks that on_unmapped_path fires.
    let mut err = VldError::new();
    err.issues.push(vld::error::ValidationIssue {
        code: IssueCode::Custom {
            code: "spoof".into(),
        },
        message: "spoofed key".into(),
        path: spoofed_path,
        received: None,
    });
    let mut unmapped_count = 0usize;
    let mapped = map_vld_error_with_hooks(
        &err,
        &schema,
        form.collections(),
        |_| unmapped_count += 1,
        |_, _| {},
        |d| d.message().to_string(),
    );
    assert_eq!(unmapped_count, 1);
    assert_eq!(mapped, vec![(ValidationTarget::Form, "spoofed key".into())]);
}

#[test]
fn fm_fc_08_serialize_error_emits_form_root_never_swallowed() {
    // 1. Runtime VldSchema entrypoint
    let mut form_schema = FormCore::new(FailingSerializeForm {
        label: "hello".into(),
    });
    let seen_codes_schema = Rc::new(RefCell::new(Vec::<String>::new()));
    let codes_clone = Rc::clone(&seen_codes_schema);
    form_schema
        .vld_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .derived_schema()
        .register_schema(
            vld::object().field("label", vld::string()),
            move |diag| {
                assert_eq!(diag.target(), &ValidationTarget::Form);
                assert_eq!(diag.provenance(), &DiagnosticRouteProvenance::FormRoot);
                assert!(diag.path().is_empty());
                assert_eq!(diag.formatted_path(), "");
                codes_clone.borrow_mut().push(diag.code().key().to_string());
                diag.message().to_string()
            },
        );
    let _ = form_schema.validate_all(ValidationEvent::Submit);
    assert_eq!(form_schema.form_errors().len(), 1);
    assert_eq!(*seen_codes_schema.borrow(), vec!["serialize_error"]);

    // 2. Macro/derive VldParse entrypoint
    let mut form_parse = FormCore::new(FailingSerializeForm {
        label: "hello".into(),
    });
    let seen_codes_parse = Rc::new(RefCell::new(Vec::<String>::new()));
    let parse_clone = Rc::clone(&seen_codes_parse);
    form_parse
        .vld_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .derived_schema()
        .register_parse::<DerivedVldForm, _>(move |diag| {
            assert_eq!(diag.target(), &ValidationTarget::Form);
            assert_eq!(diag.provenance(), &DiagnosticRouteProvenance::FormRoot);
            assert!(matches!(diag.code(), IssueCode::SerializeError { .. }));
            parse_clone.borrow_mut().push(diag.code().key().to_string());
            diag.message().to_string()
        });
    let _ = form_parse.validate_all(ValidationEvent::Submit);
    assert_eq!(form_parse.form_errors().len(), 1);
    assert_eq!(*seen_codes_parse.borrow(), vec!["serialize_error"]);
}

#[test]
fn fm_fc_08_vld_diagnostic_exposes_issue_code_message_path_received_formatted_path() {
    let mut form = FormCore::new(MacroOrderForm {
        email: "ok@example.com".into(),
        items: vec![LineItem { title: "x".into() }],
    });
    let ids = form
        .track_collection(&MacroOrderForm::fields().items())
        .expect("track items");
    let schema = ExternalPathSchema::derived::<MacroOrderForm>()
        .with_collection("items", ExternalPathSchema::derived::<LineItem>());

    let vld_schema = vld::object()
        .field("email", vld::string().email())
        .field(
            "items",
            vld::array(vld::object().field("title", vld::string().min(3))),
        );
    let json = serde_json::to_value(form.values()).expect("serialize");
    let vld_err = vld_schema.parse_value(&json).expect_err("must fail");

    let mut inspected = false;
    let mapped = map_vld_error(&vld_err, &schema, form.collections(), |diag| {
        inspected = true;
        assert!(matches!(diag.code(), IssueCode::TooSmall { .. }));
        assert!(!diag.message().is_empty());
        assert_eq!(
            diag.path(),
            &[
                PathSegment::Field("items".into()),
                PathSegment::Index(0),
                PathSegment::Field("title".into()),
            ]
        );
        assert_eq!(diag.formatted_path(), "items[0].title");
        assert_eq!(diag.received(), Some(&serde_json::json!("x")));
        assert_eq!(
            diag.target(),
            &ValidationTarget::Field(
                FieldIdentity::field("items")
                    .join_item(ids[0])
                    .join_field("title")
            )
        );
        assert_eq!(
            diag.provenance(),
            &DiagnosticRouteProvenance::ResolvedCollectionTarget
        );
        assert_eq!(diag.issue().message, diag.message());
        diag.message().to_string()
    });
    assert!(inspected);
    assert_eq!(mapped.len(), 1);
}

#[test]
fn fm_fc_08_async_mid_flight_reorder_and_vld_server_error_bridges() {
    let mut form = FormCore::new(MacroOrderForm {
        email: "ok@example.com".into(),
        items: vec![
            LineItem { title: "x".into() }, // invalid at index 0 at run start
            LineItem {
                title: "valid-item".into(),
            },
        ],
    });
    let ids = form
        .track_collection(&MacroOrderForm::fields().items())
        .expect("track items");
    let id1 = ids[0];
    let id2 = ids[1];

    let schema = ExternalPathSchema::derived::<MacroOrderForm>()
        .with_collection("items", ExternalPathSchema::derived::<LineItem>());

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
        .expect("async token scheduled");

    let (run_start, _) = form
        .begin_async_validation(token)
        .expect("begin async run");
    let snapshot_model = form.values().clone();

    // Swap rows mid-flight: [id1, id2] -> [id2, id1].
    let _ = form
        .collection_swap(&MacroOrderForm::fields().items(), id1, id2)
        .expect("swap");
    assert_eq!(
        form.collection_index_of(&MacroOrderForm::fields().items(), id2),
        Some(0)
    );
    assert_eq!(
        form.collection_index_of(&MacroOrderForm::fields().items(), id1),
        Some(1)
    );

    // 1. Lossless map_vld_error + vld_error_to_submit_errors against CapturedCollectionAddressing
    let json = serde_json::to_value(&snapshot_model).expect("serialize");
    let vld_err = <MacroOrderSchema as vld::schema::VldParse>::vld_parse_value(&json)
        .err()
        .expect("must fail");

    let expected_id1_title = FieldIdentity::field("items")
        .join_item(id1)
        .join_field("title");

    let mapped = map_vld_error(&vld_err, &schema, &run_start.addressing, |d| {
        d.message().to_string()
    });
    assert_eq!(mapped.len(), 1);
    assert_eq!(
        mapped[0].0,
        ValidationTarget::Field(expected_id1_title.clone())
    );

    let submit_from_vld =
        vld_error_to_submit_errors(&vld_err, &schema, &run_start.addressing, |d| {
            d.message().to_string()
        });
    assert!(submit_from_vld.form_errors.is_empty());
    assert_eq!(submit_from_vld.field_errors.len(), 1);
    assert_eq!(submit_from_vld.field_errors[0].0, expected_id1_title);

    // 2. VldServerError::internal("db down") with fields: [] -> form_errors (never empty!)
    let internal_err = VldServerError::internal("db down");
    let submit_internal = vld_server_error_to_submit_errors(&internal_err);
    assert_eq!(submit_internal.form_errors, vec!["db down".to_string()]);
    assert!(submit_internal.field_errors.is_empty());
    assert!(submit_internal.external_path_errors.is_empty());

    let mapped_internal =
        map_vld_server_error(&internal_err, &schema, &run_start.addressing, |d| {
            assert_eq!(d.field(), "");
            assert_eq!(d.provenance(), &DiagnosticRouteProvenance::FormRoot);
            d.message().to_string()
        });
    assert_eq!(
        mapped_internal,
        vec![(ValidationTarget::Form, "db down".to_string())]
    );

    // 3. VldServerError with root field: "" and nested "items[0].title"
    let mixed_server_err = VldServerError::validation(vec![
        FieldError {
            field: String::new(),
            message: "root rejection".into(),
        },
        FieldError {
            field: "items[0].title".into(),
            message: "too short".into(),
        },
        FieldError {
            field: "items[99].title".into(),
            message: "oob".into(),
        },
    ]);

    let submit_mixed = vld_server_error_to_submit_errors(&mixed_server_err);
    assert_eq!(submit_mixed.form_errors, vec!["root rejection".to_string()]);
    assert_eq!(
        submit_mixed.external_path_errors,
        vec![
            ("items[0].title".to_string(), "too short".to_string()),
            ("items[99].title".to_string(), "oob".to_string()),
        ]
    );

    let mapped_mixed =
        map_vld_server_error(&mixed_server_err, &schema, &run_start.addressing, |d| {
            (d.provenance().clone(), d.message().to_string())
        });
    assert_eq!(mapped_mixed.len(), 3);
    assert_eq!(
        mapped_mixed[0],
        (
            ValidationTarget::Form,
            (DiagnosticRouteProvenance::FormRoot, "root rejection".into())
        )
    );
    assert_eq!(
        mapped_mixed[1],
        (
            ValidationTarget::Field(expected_id1_title),
            (
                DiagnosticRouteProvenance::ResolvedCollectionTarget,
                "too short".into()
            )
        )
    );
    assert_eq!(mapped_mixed[2].0, ValidationTarget::Form);
    assert!(matches!(
        mapped_mixed[2].1.0,
        DiagnosticRouteProvenance::UnresolvedTarget(TargetResolutionFailure::IndexOutOfBounds {
            index: 99,
            len: 2,
            ..
        })
    ));
}
