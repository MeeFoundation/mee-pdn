//! The registry's types and shapes, read from the graph, and the registry loaded into it.

use std::collections::{HashMap, HashSet};

use lbug::{Connection, Value as Lv};

use crate::ontology::RegistryTables;
use crate::shape::{
    Cardinality, FieldId, FieldInfo, Primitive, ShapeNode, TypeId, TypeInfo, TypeKind,
};
use crate::storage::Staging;
use crate::{GraphError, GraphResult};

use super::csv::copy;
use super::{boolean, col, int, optional_text, run, s, text, MAX_DEPTH};

/// `type_id` and every type it extends, nearest first.
pub(crate) fn generalizations(conn: &Connection<'_>, type_id: &str) -> Result<Vec<String>, String> {
    let mut out = vec![type_id.to_owned()];
    while out.len() < MAX_DEPTH {
        let Some(nearest) = out.last() else { break };
        let rows = run(
            conn,
            "MATCH (a:TypeDef)-[:TYPE_EXTENDS]->(b:TypeDef) WHERE a.type_id = $type_id RETURN b.type_id;",
            vec![("type_id", s(nearest))],
        )?;
        match rows.first().map(|r| text(col(r, 0))) {
            Some(general) if !out.contains(&general) => out.push(general),
            _ => break,
        }
    }
    Ok(out)
}

pub(super) fn type_info(row: &[Lv]) -> TypeInfo {
    TypeInfo {
        type_id: TypeId::new(text(col(row, 0))),
        name: text(col(row, 1)),
        canonical_name: optional_text(col(row, 2)),
        description: optional_text(col(row, 3)),
        kind: TypeKind::parse(&text(col(row, 4))),
        primitive: Primitive::parse(optional_text(col(row, 5)).as_deref()),
    }
}

pub(crate) fn get_type(conn: &Connection<'_>, type_id: &TypeId) -> GraphResult<TypeInfo> {
    let rows = run(
        conn,
        "MATCH (t:TypeDef) WHERE t.type_id = $id
         RETURN t.type_id, t.name, t.canonical_name, t.description, t.kind, t.primitive_representation LIMIT 1;",
        vec![("id", s(&type_id.0))],
    )
    .map_err(GraphError::Unavailable)?;
    rows.first()
        .map(|r| type_info(r))
        .ok_or_else(|| GraphError::UnknownType(type_id.clone()))
}

pub(crate) fn shape_for(
    conn: &Connection<'_>,
    cache: &mut HashMap<TypeId, ShapeNode>,
    type_id: &TypeId,
) -> GraphResult<ShapeNode> {
    if let Some(shape) = cache.get(type_id) {
        return Ok(shape.clone());
    }
    let shape = build_shape(conn, get_type(conn, type_id)?, &HashSet::new())?;
    cache.insert(type_id.clone(), shape.clone());
    Ok(shape)
}

pub(super) fn build_shape(
    conn: &Connection<'_>,
    info: TypeInfo,
    seen: &HashSet<TypeId>,
) -> GraphResult<ShapeNode> {
    if seen.contains(&info.type_id) {
        return Err(GraphError::RecursiveType(info.name));
    }
    let mut next_seen = seen.clone();
    next_seen.insert(info.type_id.clone());
    let rows = run(
        conn,
        "MATCH (t:TypeDef)-[:TYPE_HAS_FIELD]->(f:FieldSpec)-[:FIELD_VALUE_TYPE]->(vt:TypeDef)
         WHERE t.type_id = $id
         RETURN f.field_id, f.member_key, f.display_name, f.required, f.cardinality, f.ordinal,
                vt.type_id, vt.name, vt.canonical_name, vt.description, vt.kind, vt.primitive_representation
         ORDER BY f.ordinal;",
        vec![("id", s(&info.type_id.0))],
    )
    .map_err(GraphError::Unavailable)?;
    let mut fields = Vec::with_capacity(rows.len());
    for row in rows {
        let value_type = type_info(row.get(6..).unwrap_or_default());
        let child_shape =
            if value_type.kind == TypeKind::Entity && has_fields(conn, &value_type.type_id)? {
                Some(Box::new(build_shape(conn, value_type.clone(), &next_seen)?))
            } else {
                None
            };
        fields.push(FieldInfo {
            field_id: FieldId::new(text(col(&row, 0))),
            member_key: text(col(&row, 1)),
            display_name: text(col(&row, 2)),
            required: boolean(col(&row, 3)),
            cardinality: Cardinality::parse(&text(col(&row, 4))),
            ordinal: int(col(&row, 5)),
            value_type,
            child_shape,
        });
    }
    Ok(ShapeNode::new(info, fields))
}

pub(super) fn has_fields(conn: &Connection<'_>, type_id: &TypeId) -> GraphResult<bool> {
    let rows = run(
        conn,
        "MATCH (t:TypeDef)-[:TYPE_HAS_FIELD]->(:FieldSpec) WHERE t.type_id = $id RETURN count(t);",
        vec![("id", s(&type_id.0))],
    )
    .map_err(GraphError::Unavailable)?;
    Ok(rows.first().and_then(|r| r.first()).map_or(0, int) > 0)
}

/// The registry goes into a fresh database once, written out as CSV and `COPY`d.
#[allow(clippy::too_many_lines)] // the registry's five tables, each copied in turn
pub(crate) fn load_registry(
    conn: &Connection<'_>,
    tables: &RegistryTables,
    dir: &Staging,
) -> Result<(), String> {
    let types: Vec<Vec<String>> = tables
        .types
        .iter()
        .map(|t| {
            vec![
                t.type_id.clone(),
                t.name.clone(),
                t.canonical_name.clone().unwrap_or_default(),
                t.description.clone().unwrap_or_default(),
                t.kind.clone(),
                t.primitive_representation.clone().unwrap_or_default(),
            ]
        })
        .collect();
    let fields: Vec<Vec<String>> = tables
        .fields
        .iter()
        .map(|f| {
            vec![
                f.field_id.clone(),
                f.member_key.clone(),
                f.display_name.clone(),
                f.required.to_string(),
                f.cardinality.clone(),
                f.ordinal.to_string(),
            ]
        })
        .collect();
    let pairs = |rows: &[(String, String)]| -> Vec<Vec<String>> {
        rows.iter()
            .map(|(a, b)| vec![a.clone(), b.clone()])
            .collect()
    };
    copy(
        conn,
        dir,
        "TypeDef",
        &[
            "type_id",
            "name",
            "canonical_name",
            "description",
            "kind",
            "primitive_representation",
        ],
        &types,
    )?;
    copy(
        conn,
        dir,
        "FieldSpec",
        &[
            "field_id",
            "member_key",
            "display_name",
            "required",
            "cardinality",
            "ordinal",
        ],
        &fields,
    )?;
    copy(
        conn,
        dir,
        "TYPE_HAS_FIELD",
        &["from", "to"],
        &pairs(&tables.type_has_field),
    )?;
    copy(
        conn,
        dir,
        "FIELD_VALUE_TYPE",
        &["from", "to"],
        &pairs(&tables.field_value_type),
    )?;
    copy(
        conn,
        dir,
        "TYPE_EXTENDS",
        &["from", "to"],
        &pairs(&tables.extends),
    )?;
    Ok(())
}
