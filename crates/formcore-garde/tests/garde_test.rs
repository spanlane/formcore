use std::cell::RefCell;
use std::rc::Rc;

use formcore::{
    DiagnosticRouteProvenance, ExternalPathSchema, FieldIdentity, Form, FormCore, FormEffect,
    TargetResolutionFailure, ValidationEvent, ValidationTarget, ValidationTrigger,
};
use formcore_derive::Form;
use formcore_garde::{
    GardePathPattern, GardeValidationExt, extract_verified_garde_segments, map_garde_report,
    resolve_garde_path,
};

#[derive(Clone, Debug, Default, PartialEq, Form, garde::Validate)]
struct Tag {
    #[garde(length(min = 2))]
    label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Form, garde::Validate)]
struct Item {
    #[garde(length(min = 3))]
    name: String,
    #[garde(dive)]
    tags: Vec<Tag>,
}

#[derive(Clone, Debug, Default, PartialEq, Form, garde::Validate)]
struct DiveOptionForm {
    #[garde(dive)]
    items: Option<Vec<Item>>,
}

#[derive(Clone, Debug, Default, PartialEq, Form, garde::Validate)]
struct InnerOptionForm {
    #[garde(inner(inner(length(min = 3))))]
    items: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Form, garde::Validate)]
struct BasicForm {
    #[garde(email)]
    email: String,
    #[garde(dive)]
    items: Vec<Item>,
}

#[derive(Clone, Debug, Default, PartialEq, Form, garde::Validate)]
#[garde(context(MinLenCtx))]
struct ContextForm {
    #[garde(custom(check_min_len))]
    code: String,
}

struct MinLenCtx {
    min_len: usize,
}

fn check_min_len(val: &str, ctx: &MinLenCtx) -> garde::Result {
    if val.len() < ctx.min_len {
        return Err(garde::Error::new("code too short"));
    }
    Ok(())
}

#[test]
fn fm_fc_06_key_zero_rejected_vs_index_zero() {
    let mut form = FormCore::new(BasicForm {
        email: "ok@example.com".into(),
        items: vec![Item {
            name: "abc".into(),
            tags: vec![],
        }],
    });
    let ids = form
        .track_collection(&BasicForm::fields().items())
        .expect("items tracked");
    let id1 = ids[0];

    let schema = ExternalPathSchema::derived::<BasicForm>().with_collection(
        "items",
        ExternalPathSchema::derived::<Item>()
            .with_collection("tags", ExternalPathSchema::derived::<Tag>()),
    );

    // Real Index(0): items[0].name -> resolves to [Field("items"), Item(id1), Field("name")].
    let index_path = garde::Path::empty().join("items").join(0usize).join("name");
    let resolved_index = resolve_garde_path(&index_path, &schema, &[], form.collections());
    assert_eq!(
        resolved_index.target,
        ValidationTarget::Field(
            FieldIdentity::field("items")
                .join_item(id1)
                .join_field("name")
        )
    );
    assert_eq!(
        resolved_index.provenance,
        DiagnosticRouteProvenance::ResolvedCollectionTarget
    );

    // Spoofed Key("0"): items.0.name MUST be rejected (not treated as Index(0)), failing closed to Form!
    let key_zero_path = garde::Path::empty().join("items").join("0").join("name");
    let resolved_key_zero = resolve_garde_path(&key_zero_path, &schema, &[], form.collections());
    assert_eq!(resolved_key_zero.target, ValidationTarget::Form);
    assert_eq!(
        resolved_key_zero.provenance,
        DiagnosticRouteProvenance::UnmappedDiagnostic
    );

    // Spoofed Key("[0]") as single key MUST NOT become Index(0)!
    let bracket_key_path = garde::Path::empty().join("[0]");
    let resolved_bracket = resolve_garde_path(&bracket_key_path, &schema, &[], form.collections());
    assert_eq!(resolved_bracket.target, ValidationTarget::Form);
    assert_eq!(
        resolved_bracket.provenance,
        DiagnosticRouteProvenance::UnmappedDiagnostic
    );

    // Explicit pattern also rejects Key("0") via Path::eq!
    let pattern = GardePathPattern::new().key("items").index().key("name");
    assert!(pattern.match_path(&index_path).is_some());
    assert!(pattern.match_path(&key_zero_path).is_none());
}

#[test]
fn fm_fc_06_option_vec_dive_and_inner_dive_nokey_resolution() {
    let item_schema = ExternalPathSchema::derived::<Item>()
        .with_collection("tags", ExternalPathSchema::derived::<Tag>());

    // Case A: Option<Vec<Item>> with #[garde(dive)] (no NoKey component)
    let dive_model = DiveOptionForm {
        items: Some(vec![Item {
            name: "x".into(),
            tags: vec![Tag { label: "a".into() }],
        }]),
    };
    let mut dive_form = FormCore::new(dive_model);
    let dive_items_path = DiveOptionForm::fields().items().some();
    let dive_item_ids = dive_form
        .track_collection(&dive_items_path)
        .expect("dive option items tracked");
    let d_id1 = dive_item_ids[0];
    let dive_tags_path = dive_items_path
        .item(d_id1)
        .join(Item::fields().tags());
    let dive_tag_ids = dive_form
        .track_collection(&dive_tags_path)
        .expect("dive tags tracked");
    let d_tag1 = dive_tag_ids[0];

    let dive_schema = ExternalPathSchema::derived::<DiveOptionForm>()
        .with_collection("items", item_schema.clone());
    dive_form
        .garde_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .schema(dive_schema)
        .register_string_errors();

    let _ = dive_form.validate_all(ValidationEvent::Submit);
    let expected_name_id = FieldIdentity::field("items")
        .join_item(d_id1)
        .join_field("name");
    let expected_tag_id = FieldIdentity::field("items")
        .join_item(d_id1)
        .join_field("tags")
        .join_item(d_tag1)
        .join_field("label");
    assert!(!dive_form.field_errors(&expected_name_id).is_empty());
    assert!(!dive_form.field_errors(&expected_tag_id).is_empty());
    assert!(dive_form.form_errors().is_empty());

    // Case B: Option<Vec<String>> with #[garde(inner(inner(...)))] (inserts garde::error::NoKey!)
    let inner_model = InnerOptionForm {
        items: Some(vec!["x".into()]),
    };
    // Verify garde indeed emitted NoKey (path.len() == 3 for items[0]: Key("items"), NoKey, Index(0)).
    let report = garde::Validate::validate(&inner_model).expect_err("must fail validation");
    assert!(
        report
            .iter()
            .any(|(p, _)| p.to_string() == "items[0]" && p.len() == 3),
        "expected garde NoKey slot in Option<Vec<String>> #[garde(inner(inner(...)))]"
    );
    // Verify extract_verified_garde_segments normalizes the NoKey path soundly!
    for (p, _) in report.iter() {
        assert!(extract_verified_garde_segments(p).is_some());
    }

    let mut inner_form = FormCore::new(inner_model);
    let inner_items_path = InnerOptionForm::fields().items().some();
    let inner_item_ids = inner_form
        .track_collection(&inner_items_path)
        .expect("inner option items tracked");
    let i_id1 = inner_item_ids[0];

    let inner_schema = ExternalPathSchema::derived::<InnerOptionForm>()
        .with_collection("items", ExternalPathSchema::new());
    inner_form
        .garde_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .schema(inner_schema)
        .register_string_errors();

    let _ = inner_form.validate_all(ValidationEvent::Submit);
    let inner_expected_item = FieldIdentity::field("items").join_item(i_id1);
    assert!(!inner_form.field_errors(&inner_expected_item).is_empty());
    assert!(inner_form.form_errors().is_empty());

    // Case C: Nested NoKey + Index + Key (`items` + NoKey + 0 + `name`) via both automatic
    // normalization AND explicit `GardePathPattern::no_key()`.
    let nokey_nested_path = garde::Path::empty()
        .join("items")
        .join(garde::error::NoKey::default())
        .join(0usize)
        .join("name");
    assert_eq!(nokey_nested_path.to_string(), "items[0].name");
    assert_eq!(nokey_nested_path.len(), 4);

    let nested_schema =
        ExternalPathSchema::derived::<DiveOptionForm>().with_collection("items", item_schema);
    let resolved_auto = resolve_garde_path(
        &nokey_nested_path,
        &nested_schema,
        &[],
        dive_form.collections(),
    );
    assert_eq!(
        resolved_auto.target,
        ValidationTarget::Field(expected_name_id.clone())
    );
    assert_eq!(
        resolved_auto.provenance,
        DiagnosticRouteProvenance::ResolvedCollectionTarget
    );

    let nokey_pattern = GardePathPattern::new()
        .key("items")
        .no_key()
        .index()
        .key("name");
    let resolved_pat = resolve_garde_path(
        &nokey_nested_path,
        &nested_schema,
        &[nokey_pattern],
        dive_form.collections(),
    );
    assert_eq!(
        resolved_pat.target,
        ValidationTarget::Field(expected_name_id)
    );
    assert_eq!(
        resolved_pat.provenance,
        DiagnosticRouteProvenance::ResolvedCollectionTarget
    );
}

#[test]
fn fm_fc_06_async_mid_flight_reorder_uses_captured_addressing_and_unmapped_fails_closed() {
    let mut form = FormCore::new(BasicForm {
        email: "ok@example.com".into(),
        items: vec![
            Item {
                name: "x".into(), // invalid at index 0 when async run starts!
                tags: vec![],
            },
            Item {
                name: "valid-item".into(),
                tags: vec![],
            },
        ],
    });

    let ids = form
        .track_collection(&BasicForm::fields().items())
        .expect("items tracked");
    let id1 = ids[0];
    let id2 = ids[1];

    let schema = ExternalPathSchema::derived::<BasicForm>().with_collection(
        "items",
        ExternalPathSchema::derived::<Item>(),
    );

    // Register an async form validator and start it BEFORE swapping rows.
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

    // Host begins async validation and captures run-start addressing + model snapshot.
    let (run_start, _) = form
        .begin_async_validation(token)
        .expect("begin async run");
    let snapshot_model = form.values().clone();

    // Mid-flight collection reorder: swap [id1, id2] -> [id2, id1]!
    // Note: in a real host, collection_swap cancels FormAsync; here we specifically prove
    // that mapping `garde::Report` against `run_start.addressing` resolves index 0 -> id1
    // (NOT id2 which is now at live index 0!).
    let _ = form
        .collection_swap(&BasicForm::fields().items(), id1, id2)
        .expect("swap");
    assert_eq!(form.collection_index_of(&BasicForm::fields().items(), id2), Some(0));
    assert_eq!(form.collection_index_of(&BasicForm::fields().items(), id1), Some(1));

    let report = garde::Validate::validate(&snapshot_model).expect_err("snapshot has invalid item");
    let mapped = map_garde_report(
        &report,
        &schema,
        &[],
        &run_start.addressing,
        |diag| diag.error().to_string(),
    );
    assert_eq!(mapped.len(), 1);
    assert_eq!(
        mapped[0].0,
        ValidationTarget::Field(
            FieldIdentity::field("items")
                .join_item(id1)
                .join_field("name")
        ),
        "async garde diagnostic must resolve against run-start CapturedCollectionAddressing (id1, not swapped id2)"
    );

    // Unmapped paths & out-of-bounds indices fail closed to ValidationTarget::Form and invoke reporters.
    let unmapped_seen = Rc::new(RefCell::new(Vec::<String>::new()));
    let failure_seen = Rc::new(RefCell::new(Vec::<TargetResolutionFailure>::new()));

    let mut form2 = FormCore::new(BasicForm {
        email: "not-an-email".into(),
        items: vec![Item {
            name: "x".into(),
            tags: vec![],
        }],
    });
    // Deliberately use an empty schema so `email` fails closed as unmapped, and test untracked collection failure.
    let u_clone = Rc::clone(&unmapped_seen);
    form2
        .garde_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .schema(ExternalPathSchema::new().with_collection(
            "items",
            ExternalPathSchema::derived::<Item>(),
        ))
        .on_unmapped_path(move |p| u_clone.borrow_mut().push(p.to_string()))
        .on_resolution_failure({
            let f_clone = Rc::clone(&failure_seen);
            move |_, reason| f_clone.borrow_mut().push(reason.clone())
        })
        .register_string_errors();

    let _ = form2.validate_all(ValidationEvent::Submit);
    // Both `email` (unmapped) and `items[0].name` (untracked collection) fail closed to Form!
    assert_eq!(form2.form_errors().len(), 2);
    assert_eq!(*unmapped_seen.borrow(), vec!["email".to_string()]);
    assert!(matches!(
        failure_seen.borrow().as_slice(),
        [TargetResolutionFailure::UntrackedCollection { .. }]
    ));
}

#[test]
fn garde_context_aware_validation() {
    let mut form = FormCore::new(ContextForm { code: "ab".into() });
    form.garde_validation()
        .triggers(ValidationTrigger::SUBMIT)
        .derived_schema()
        .register_string_errors_with_context(|_| MinLenCtx { min_len: 5 });

    let _ = form.validate_all(ValidationEvent::Submit);
    assert_eq!(
        form.field_errors(ContextForm::fields().code().identity()),
        vec![&"code too short".to_string()]
    );
}
