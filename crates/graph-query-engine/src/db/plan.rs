//! A key's write planned row by row: its nodes, their value trees, and its relations.

use std::collections::{BTreeMap, HashMap};

use lbug::Connection;
use serde_json::Value;
use time::{OffsetDateTime, UtcOffset};

use crate::shape::{Cardinality, FieldInfo, Primitive, ShapeNode, TypeId};

use super::registry::shape_for;
use super::schema::{node_key, root_key, zone, SEP};

/// A scalar's payload, by the union arm it goes into.
#[derive(Debug, Clone)]
pub(super) enum Payload {
    None,
    String(String),
    Bool(bool),
    Int(i64),
    Float(f64),
    Decimal(String),
    Date(time::Date),
    /// In UTC: the graph stores an instant and drops an offset it is given as text.
    Timestamp(OffsetDateTime),
    Reference(String),
}

/// One node on its way into the graph, with where it is from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NodeRow {
    /// Given by the engine.
    pub(crate) node_id: String,
    /// The client's, unique within its key.
    pub(crate) name: String,
    pub(crate) type_id: String,
    pub(crate) value: Value,
    pub(crate) label: Option<String>,
    /// The node key of the subject it is about, for a claim.
    pub(crate) about_key: Option<String>,
    pub(crate) author: String,
    /// RFC 3339, UTC, fixed width, so it orders as text.
    pub(crate) at: String,
    pub(crate) device: Option<String>,
}

/// One relation on its way into the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkRow {
    pub(crate) from: String,
    pub(crate) name: String,
    pub(crate) to_kind: String,
    pub(crate) to_key: String,
    pub(crate) to: String,
    /// The type its target is, or extends.
    pub(crate) to_type: String,
}

/// What one key holds after its write: its nodes and relations, and its revision.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct KeyRows {
    pub(crate) nodes: Vec<NodeRow>,
    pub(crate) links: Vec<LinkRow>,
    pub(crate) revision: Option<String>,
}

pub(super) struct ValueRow {
    pub(super) value_id: String,
    pub(super) kind: &'static str,
    pub(super) payload: Payload,
}

pub(super) struct MemberRow {
    pub(super) from: String,
    pub(super) to: String,
    pub(super) field_id: String,
    pub(super) member_key: String,
    pub(super) ordinal: i64,
}

pub(super) struct ItemRow {
    pub(super) from: String,
    pub(super) to: String,
    pub(super) index: i64,
}

/// Everything one node becomes, with every key qualified by its partition and zone.
pub(crate) struct Plan<'a> {
    pub(super) partition: &'a str,
    pub(super) kind: &'a str,
    pub(super) zone: String,
    pub(super) record_key: &'a str,
    pub(super) node: &'a NodeRow,
    pub(super) node_key: String,
    pub(super) root: String,
    pub(super) values: Vec<ValueRow>,
    pub(super) members: Vec<MemberRow>,
    pub(super) items: Vec<ItemRow>,
}

/// A child's id is its parent's, the member key and the ordinal — so ids
/// are stable, and the same node always makes the same graph.
pub(super) fn value_id(parent: &str, member_key: &str, ordinal: i64) -> String {
    format!("{parent}/{member_key}/{ordinal}")
}

impl<'a> Plan<'a> {
    fn of(
        partition: &'a str,
        kind: &'a str,
        record_key: &'a str,
        node: &'a NodeRow,
        shape: &ShapeNode,
    ) -> Result<Self, String> {
        let node_key = node_key(partition, kind, record_key, &node.name);
        crate::conform::check(shape, &node.value).map_err(|e| e.to_string())?;
        let root = root_key(&node_key);
        let mut plan = Plan {
            partition,
            kind,
            zone: zone(partition, kind),
            record_key,
            node,
            node_key,
            root: root.clone(),
            values: Vec::new(),
            members: Vec::new(),
            items: Vec::new(),
        };
        plan.object(shape, &node.value, &root, "value")?;
        Ok(plan)
    }

    pub(crate) fn name(&self) -> &str {
        &self.node.name
    }

    fn object(
        &mut self,
        shape: &ShapeNode,
        data: &Value,
        id: &str,
        path: &str,
    ) -> Result<(), String> {
        let Some(data) = data.as_object() else {
            return Err(format!("{path} must be an object"));
        };
        if let Some(extra) = data.keys().find(|k| shape.field(k).is_none()) {
            return Err(format!(
                "{path}.{extra} is not a field of {}",
                shape.type_info.name
            ));
        }
        self.values.push(ValueRow {
            value_id: id.to_owned(),
            kind: "object",
            payload: Payload::None,
        });
        for field in &shape.fields {
            let Some(value) = data.get(&field.member_key).filter(|v| !v.is_null()) else {
                continue;
            };
            let child_path = format!("{path}.{}", field.member_key);
            let child_id = value_id(id, &field.member_key, field.ordinal);
            self.members.push(MemberRow {
                from: id.to_owned(),
                to: child_id.clone(),
                field_id: field.field_id.0.clone(),
                member_key: field.member_key.clone(),
                ordinal: field.ordinal,
            });
            if field.cardinality == Cardinality::Many {
                let Some(items) = value.as_array() else {
                    return Err(format!("{child_path} must be a list"));
                };
                self.values.push(ValueRow {
                    value_id: child_id.clone(),
                    kind: "list",
                    payload: Payload::None,
                });
                for (index, item) in (0_i64..).zip(items) {
                    let item_id = value_id(&child_id, "item", index);
                    self.field_value(field, item, &item_id, &format!("{child_path}[{index}]"))?;
                    self.items.push(ItemRow {
                        from: child_id.clone(),
                        to: item_id,
                        index,
                    });
                }
            } else {
                self.field_value(field, value, &child_id, &child_path)?;
            }
        }
        Ok(())
    }

    fn field_value(
        &mut self,
        field: &FieldInfo,
        value: &Value,
        id: &str,
        path: &str,
    ) -> Result<(), String> {
        if let Some(child) = field.child_shape.as_deref() {
            return self.object(child, value, id, path);
        }
        let (kind, payload) = if field.is_reference() {
            let reference = value
                .as_str()
                .or_else(|| value.get("@id").and_then(Value::as_str))
                .ok_or_else(|| format!("{path} must be a reference"))?;
            ("reference", Payload::Reference(reference.to_owned()))
        } else {
            let primitive = field.value_type.primitive;
            (
                "scalar",
                scalar(primitive, value)
                    .ok_or_else(|| format!("{path} is not a {}", primitive.as_str()))?,
            )
        };
        self.values.push(ValueRow {
            value_id: id.to_owned(),
            kind,
            payload,
        });
        Ok(())
    }
}

/// The plans of one key's nodes, and the nodes whose value does not fit its type's shape, which
/// are left out, each with why.
pub(crate) fn plan_key<'a>(
    conn: &Connection<'_>,
    shapes: &mut HashMap<TypeId, ShapeNode>,
    partition: &'a str,
    kind: &'a str,
    record_key: &'a str,
    rows: &'a KeyRows,
) -> (Vec<Plan<'a>>, BTreeMap<String, String>) {
    let mut plans = Vec::with_capacity(rows.nodes.len());
    let mut failed = BTreeMap::new();
    for node in &rows.nodes {
        let planned = shape_for(conn, shapes, &TypeId::new(&node.type_id))
            .map_err(|e| e.to_string())
            .and_then(|shape| Plan::of(partition, kind, record_key, node, &shape));
        match planned {
            Ok(plan) => plans.push(plan),
            Err(reason) => {
                failed.insert(node.name.clone(), reason);
            }
        }
    }
    (plans, failed)
}

/// One relation as the graph holds it.
pub(crate) struct LinkPlan {
    pub(super) link_key: String,
    pub(super) partition: String,
    pub(super) zone: String,
    pub(super) record_key: String,
    pub(crate) from_key: String,
    pub(crate) name: String,
    pub(super) to_key: String,
    pub(super) to_type: String,
}

/// The relations of one key, but those from a node left out.
pub(crate) fn link_rows<T>(
    partition: &str,
    kind: &str,
    record_key: &str,
    rows: &KeyRows,
    failed: &BTreeMap<String, T>,
) -> Vec<LinkPlan> {
    rows.links
        .iter()
        .filter(|l| !failed.contains_key(&l.from))
        .map(|l| {
            let (from_key, to_key) = (
                node_key(partition, kind, record_key, &l.from),
                node_key(partition, &l.to_kind, &l.to_key, &l.to),
            );
            LinkPlan {
                link_key: format!("{from_key}{SEP}{}{SEP}{to_key}", l.name),
                partition: partition.to_owned(),
                zone: zone(partition, kind),
                record_key: record_key.to_owned(),
                from_key,
                name: l.name.clone(),
                to_key,
                to_type: l.to_type.clone(),
            }
        })
        .collect()
}

pub(super) fn scalar(primitive: Primitive, value: &Value) -> Option<Payload> {
    Some(match primitive {
        Primitive::String | Primitive::Reference => Payload::String(value.as_str()?.to_owned()),
        Primitive::Bool => Payload::Bool(value.as_bool()?),
        Primitive::Int => Payload::Int(value.as_i64()?),
        Primitive::Float => Payload::Float(value.as_f64()?),
        Primitive::Decimal => Payload::Decimal(match value {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            _ => return None,
        }),
        Primitive::Date => Payload::Date(crate::conform::parse_date(value.as_str()?)?),
        Primitive::Timestamp => Payload::Timestamp(
            crate::conform::parse_timestamp(value.as_str()?)?.to_offset(UtcOffset::UTC),
        ),
    })
}
