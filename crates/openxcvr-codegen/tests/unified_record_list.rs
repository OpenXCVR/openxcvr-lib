//! A module-cardinality `list: true` record is one parent value: a list of
//! records. The generated area must accept that shape, keep record order and
//! per-record absences, and walk it back at the parent concept.
//!
//! The fixture is synthetic. Scalar records stay on the flattened member
//! interface. The harness compiles the emitted module and executes it; a grep
//! of the emitter output is not the check.

use openxcvr_codegen::emitters::rust::unified::emit_unified;
use openxcvr_codegen::parser::unified::load_unified_schemas;
use openxcvr_codegen::validator::validate_unified_bindings;

const VOCABULARY: &str = r#"schema: openxcvr.unified_vocabulary.v1
kind: unified_vocabulary
id: unified
title: Synthetic record list
units: []
operations: []
enumerations: []
areas:
  - {name: readings, code: 1, call: readings, description: Readings.}
"#;

const AREA: &str = r#"schema: openxcvr.unified_area.v1
kind: unified_area
area: readings
concepts:
  - name: events
    code: 2
    cardinality: module
    kind: record
    list: true
    description: Event list.
    members:
      - {name: count, code: 3, kind: count, description: Count.}
      - {name: label, code: 4, kind: text, description: Label.}
  - name: stamp
    code: 5
    cardinality: module
    kind: record
    description: Scalar record.
    members:
      - {name: year, code: 6, kind: count, description: Year.}
  - {name: note, code: 7, cardinality: module, kind: text, description: Note.}
"#;

const HARNESS: &str = r#"
#![deny(warnings)]
// The generated module is a library surface. Compiled inside this binary, its
// unused public items are not dead code in the crate that will consume them.
#[allow(dead_code)]
mod unified;

use openxcvr_core::rev::{Family, Rev};
use unified::{Concept, Events, Readings, Stamp, Standard, Value};

fn standard() -> Standard {
    Standard {
        family: Family::Cmis,
        reported_revision: 0x50,
        decoded_revision: Rev {
            family: Family::Cmis,
            major: 5,
            minor: 0,
        },
        assumed: false,
    }
}

fn require_err(result: Result<Readings, unified::ValueMismatch>, expected: &str) {
    let err = result.expect_err(expected);
    assert_eq!(err.to_string(), expected, "wrong-input error");
}

fn main() {
    let standard = standard();
    let decoded = Readings::from_values(
        standard,
        [(
            Concept::Events,
            Value::List(vec![
                Value::Record(vec![
                    (Concept::EventsLabel, Value::Text("alpha".to_string())),
                    (Concept::EventsCount, Value::Count(4)),
                ]),
                Value::Record(vec![(
                    Concept::EventsLabel,
                    Value::Text("beta".to_string()),
                )]),
            ]),
        ),
        (
            Concept::StampYear,
            Value::Count(2020),
        ),
        (Concept::Note, Value::Text("kept".to_string()))],
    )
    .expect("two nonempty records");

    assert_eq!(
        decoded.events,
        Some(vec![
            Events {
                count: Some(4),
                label: Some("alpha".to_string()),
            },
            Events {
                count: None,
                label: Some("beta".to_string()),
            },
        ])
    );
    assert_eq!(decoded.stamp, Some(Stamp { year: Some(2020) }));
    assert_eq!(decoded.note.as_deref(), Some("kept"));

    let walked = vec![
        (
            Concept::Events,
            Value::List(vec![
                Value::Record(vec![
                    (Concept::EventsCount, Value::Count(4)),
                    (Concept::EventsLabel, Value::Text("alpha".to_string())),
                ]),
                Value::Record(vec![(
                    Concept::EventsLabel,
                    Value::Text("beta".to_string()),
                )]),
            ]),
        ),
        (Concept::StampYear, Value::Count(2020)),
        (Concept::Note, Value::Text("kept".to_string())),
    ];
    assert_eq!(decoded.values(), walked, "exact ordered reverse walk");
    assert_eq!(
        Readings::from_values(standard, decoded.values()).expect("inverse"),
        decoded
    );

    let empty_record = Readings::from_values(
        standard,
        [(
            Concept::Events,
            Value::List(vec![Value::Record(vec![])]),
        )],
    )
    .expect("present record with every member absent");
    assert_eq!(
        empty_record.events,
        Some(vec![Events {
            count: None,
            label: None,
        }])
    );
    assert!(empty_record.stamp.is_none());
    assert_eq!(
        empty_record.values(),
        vec![(
            Concept::Events,
            Value::List(vec![Value::Record(vec![])])
        )]
    );

    let empty_list = Readings::from_values(
        standard,
        [(Concept::Events, Value::List(vec![]))],
    )
    .expect("present empty list");
    assert_eq!(empty_list.events, Some(vec![]));
    assert_eq!(
        empty_list.values(),
        vec![(Concept::Events, Value::List(vec![]))]
    );

    let absent = Readings::from_values(standard, []).expect("absent list");
    assert_eq!(absent.events, None);
    assert!(absent.values().is_empty());

    require_err(
        Readings::from_values(
            standard,
            [(
                Concept::Events,
                Value::Record(vec![(Concept::EventsCount, Value::Count(1))]),
            )],
        ),
        "events: expected list",
    );
    require_err(
        Readings::from_values(
            standard,
            [(
                Concept::Events,
                Value::List(vec![Value::Count(1)]),
            )],
        ),
        "events: expected record",
    );
    require_err(
        Readings::from_values(
            standard,
            [(
                Concept::Events,
                Value::List(vec![Value::Record(vec![(
                    Concept::StampYear,
                    Value::Count(1),
                )])]),
            )],
        ),
        "stamp.year: expected a member of this record",
    );
    require_err(
        Readings::from_values(
            standard,
            [(
                Concept::Events,
                Value::List(vec![Value::Record(vec![(
                    Concept::EventsCount,
                    Value::Text("no".to_string()),
                )])]),
            )],
        ),
        "events.count: expected Count",
    );
    require_err(
        Readings::from_values(standard, [(Concept::EventsCount, Value::Count(1))]),
        "events.count: expected a leaf concept of this area",
    );
    require_err(
        Readings::from_values(standard, [(Concept::StampYear, Value::Text("no".to_string()))]),
        "stamp.year: expected Count",
    );
}
"#;

#[test]
fn module_record_list_round_trips_in_compiled_rust() {
    let schema_dir = tempfile::tempdir().expect("schema tempdir");
    std::fs::write(schema_dir.path().join("vocabulary.yaml"), VOCABULARY).expect("vocabulary");
    std::fs::write(schema_dir.path().join("readings.yaml"), AREA).expect("area");
    let loaded = load_unified_schemas(schema_dir.path()).expect("synthetic unified schemas load");
    let model = validate_unified_bindings(&loaded, &[]).expect("synthetic record list validates");
    let files = emit_unified(&model).expect("emit rust");
    assert_eq!(files.len(), 6);

    let dir = tempfile::tempdir().expect("compile tempdir");
    let unified_dir = dir.path().join("unified");
    std::fs::create_dir_all(&unified_dir).expect("create unified dir");
    for file in &files {
        std::fs::write(unified_dir.join(&file.path), &file.contents)
            .expect("write generated module file");
    }
    let main = dir.path().join("main.rs");
    std::fs::write(&main, HARNESS).expect("write harness");
    trybuild::TestCases::new().pass(main);
}
