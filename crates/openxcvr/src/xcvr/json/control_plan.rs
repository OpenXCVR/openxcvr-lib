//! Canonical JSON projection of a control plan. Check evidence stays local.
use super::{encode as canonical_json, hex, object, standard_node, text, Node};
use crate::xcvr::{controls::ControlPlan, Concept, ReadRequest, XcvrError};

fn coordinates(r: ReadRequest, mut payload: Vec<(String, Node)>) -> Node {
    payload.extend([
        ("slave_addr".into(), Node::Number(r.slave_addr.into())),
        ("page".into(), Node::Number(r.page.into())),
        ("bank".into(), Node::Number(r.bank.into())),
        ("offset".into(), Node::Number(r.offset.into())),
        ("len".into(), Node::Number(r.len as f64)),
    ]);
    Node::Object(payload)
}

/// Encode a control plan and its confirmation masks without private evidence.
pub fn control_plan(concept: Concept, plan: &ControlPlan) -> Result<String, XcvrError> {
    canonical_json(object([
        ("area", text(concept.area().name())),
        ("concept", text(concept.name())),
        ("standard", standard_node(plan.standard)?),
        (
            "writes",
            Node::Array(
                plan.writes()
                    .iter()
                    .map(|w| coordinates(w.range, vec![("bytes".into(), hex(&w.bytes))]))
                    .collect(),
            ),
        ),
        (
            "confirmations",
            Node::Array(
                plan.confirmations()
                    .iter()
                    .map(|c| {
                        coordinates(
                            c.range,
                            vec![
                                ("mask".into(), Node::Number(c.mask.into())),
                                ("expected".into(), Node::Number(c.expected.into())),
                            ],
                        )
                    })
                    .collect(),
            ),
        ),
    ]))
}
