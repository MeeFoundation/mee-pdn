//! The Cypher behind a handle's reads, and value trees read back as documents.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use lbug::{Connection, LogicalType, Value as Lv};
use serde_json::{Map, Number, Value};
use time::UtcOffset;

use crate::query::EntityQuery;
use crate::shape::{
    Cardinality, FieldInfo, FilterCondition, FilterOp, Primitive, TypeId, TypeInfo,
};
use crate::{Direction, GraphError, GraphResult, NodeView, PresentType, SubjectRef, SubjectView};

use super::registry::type_info;
use super::{
    col, int, list, no_params, optional_text, run, s, text, time_as_read, Cache, MAX_DEPTH,
};

/// What a select is restricted to: always its partitions.
pub(crate) struct Scope<'a> {
    pub(crate) partitions: &'a [String],
    /// One client's zone.
    pub(crate) kind: Option<&'a str>,
    /// One partition of the handle's, for a node looked up by id.
    pub(crate) partition: Option<&'a str>,
    pub(crate) query: Option<&'a EntityQuery>,
    pub(crate) type_id: Option<&'a TypeId>,
    pub(crate) subjects: Option<&'a [String]>,
    pub(crate) node_id: Option<&'a str>,
    /// Qualified.
    pub(crate) node_keys: Option<&'a [String]>,
    pub(crate) limit: Option<usize>,
    /// Newest first, rather than oldest: for a page of a long list.
    pub(crate) newest_first: bool,
    /// How many of the matching nodes to pass over, in order, before the limit.
    pub(crate) offset: usize,
}

impl<'a> Scope<'a> {
    pub(crate) fn new(partitions: &'a [String]) -> Self {
        Self {
            partitions,
            kind: None,
            partition: None,
            query: None,
            type_id: None,
            subjects: None,
            node_id: None,
            node_keys: None,
            limit: None,
            newest_first: false,
            offset: 0,
        }
    }

    /// The `MATCH … WHERE …` that finds the nodes in scope, binding `c`, `root` and `root_type`,
    /// and its parameters. `about`: the node keys of the subjects the scope's `subjects` name.
    fn matching(&self, about: Option<&[String]>) -> (String, Vec<(String, Lv)>) {
        let mut lines = vec![
            "MATCH (c:Node)-[:NODE_HAS_VALUE]->(root:ValueNode)".to_owned(),
            "MATCH (root)-[:VALUE_HAS_TYPE]->(root_type:TypeDef)".to_owned(),
            "WHERE c.partition_id IN $partitions".to_owned(),
        ];
        let mut params: Vec<(String, Lv)> = vec![("partitions".into(), list(self.partitions))];
        if let Some(kind) = self.kind {
            lines.push("  AND c.kind = $kind".into());
            params.push(("kind".into(), s(kind)));
        }
        if let Some(partition) = self.partition {
            lines.push("  AND c.partition_id = $partition".into());
            params.push(("partition".into(), s(partition)));
        }
        if let Some(type_id) = self.query.map(EntityQuery::type_id).or(self.type_id) {
            lines.push("  AND root_type.type_id = $type_id".into());
            params.push(("type_id".into(), s(&type_id.0)));
        }
        if let Some(node_id) = self.node_id {
            lines.push("  AND c.node_id = $node_id".into());
            params.push(("node_id".into(), s(node_id)));
        }
        if let Some(keys) = self.node_keys {
            lines.push("  AND c.node_key IN $node_keys".into());
            params.push(("node_keys".into(), list(keys)));
        }
        if let Some(about) = about {
            lines.push("  AND c.about_key IN $about".into());
            params.push(("about".into(), list(about)));
        }
        for (index, condition) in self
            .query
            .map(EntityQuery::filters)
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            append_filter(&mut lines, &mut params, condition, index);
        }
        let mut cypher = lines.join("\n");
        cypher.push('\n');
        (cypher, params)
    }
}

/// The node keys of the subjects `ids` names in `partitions`: a subject no claim can be about
/// outside its own partition.
fn subject_keys(
    conn: &Connection<'_>,
    partitions: &[String],
    ids: &[String],
) -> Result<Vec<String>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(run(
        conn,
        "MATCH (s:Node) WHERE s.node_id IN $ids AND s.partition_id IN $partitions
         RETURN s.node_key;",
        vec![("ids", list(ids)), ("partitions", list(partitions))],
    )?
    .iter()
    .map(|r| text(col(r, 0)))
    .collect())
}

/// The subject keys a scope's `subjects` resolve to, or `None` where it names none. `Some` of
/// nothing: no node in scope can match.
fn scope_about(conn: &Connection<'_>, scope: &Scope<'_>) -> Result<Option<Vec<String>>, String> {
    scope
        .subjects
        .map(|ids| subject_keys(conn, scope.partitions, ids))
        .transpose()
}

/// The nodes in `scope`, oldest first unless it asks for newest first.
pub(crate) fn select(conn: &Connection<'_>, scope: &Scope<'_>) -> Result<Vec<NodeView>, String> {
    if scope.partitions.is_empty() || scope.limit == Some(0) {
        return Ok(Vec::new());
    }
    let about = scope_about(conn, scope)?;
    if about.as_ref().is_some_and(Vec::is_empty) {
        return Ok(Vec::new());
    }
    let (mut cypher, params) = scope.matching(about.as_deref());
    cypher.push_str("WITH DISTINCT c, root, root_type\n");
    let order = if scope.newest_first {
        "ORDER BY c.issued_at DESC, c.partition_id DESC, c.kind DESC, c.record_key DESC, c.name DESC"
    } else {
        "ORDER BY c.issued_at, c.partition_id, c.kind, c.record_key, c.name"
    };
    if scope.limit.is_some() || scope.offset > 0 {
        // In order, then the window: oldest first keeps the oldest.
        cypher.push_str(order);
        cypher.push('\n');
        if scope.offset > 0 {
            let _ = writeln!(cypher, "SKIP {}", scope.offset);
        }
        if let Some(limit) = scope.limit {
            let _ = writeln!(cypher, "LIMIT {limit}");
        }
    }
    let _ = write!(
        cypher,
        "RETURN c.node_id, c.issued_by, c.issued_at, c.label, c.about_key,
                root_type.type_id, root_type.name, root.value_id, c.partition_id, c.kind, c.issued_on,
                c.record_key, c.name
         {order};"
    );
    let rows = run(conn, &cypher, params)?;
    let roots: Vec<String> = rows.iter().map(|r| text(col(r, 7))).collect();
    let mut values = read_values(conn, &roots)?;
    let about: Vec<String> = rows
        .iter()
        .filter_map(|r| optional_text(col(r, 4)))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let subjects = subject_refs(conn, &about)?;
    Ok(rows
        .iter()
        .map(|r| {
            let node_id = text(col(r, 0));
            let subject = optional_text(col(r, 4)).and_then(|key| subjects.get(&key).cloned());
            NodeView {
                label: optional_text(col(r, 3)),
                root_value_id: format!("{node_id}/value"),
                node_id,
                subject,
                author: text(col(r, 1)),
                at: text(col(r, 2)),
                type_id: text(col(r, 5)),
                type_name: text(col(r, 6)),
                value: values
                    .remove(&text(col(r, 7)))
                    .unwrap_or_else(|| Value::Object(Map::new())),
                partition: text(col(r, 8)),
                kind: text(col(r, 9)),
                device: optional_text(col(r, 10)),
                key: text(col(r, 11)),
                name: text(col(r, 12)),
            }
        })
        .collect())
}

/// The subject nodes `keys` name, by key, as claims about them read them. A key no node holds is
/// not among them.
fn subject_refs(
    conn: &Connection<'_>,
    keys: &[String],
) -> Result<HashMap<String, SubjectRef>, String> {
    if keys.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = run(
        conn,
        "MATCH (s:Node)-[:NODE_HAS_VALUE]->(:ValueNode)-[:VALUE_HAS_TYPE]->(t:TypeDef)
         WHERE s.node_key IN $keys
         RETURN s.node_key, s.node_id, s.kind, s.record_key, s.name, s.label, t.type_id;",
        vec![("keys", list(keys))],
    )?;
    Ok(rows
        .iter()
        .map(|r| {
            (
                text(col(r, 0)),
                SubjectRef {
                    id: text(col(r, 1)),
                    kind: text(col(r, 2)),
                    key: text(col(r, 3)),
                    name: text(col(r, 4)),
                    label: optional_text(col(r, 5)),
                    type_id: text(col(r, 6)),
                },
            )
        })
        .collect())
}

/// How many nodes are in `scope`, reading no value.
pub(crate) fn count(conn: &Connection<'_>, scope: &Scope<'_>) -> Result<usize, String> {
    if scope.partitions.is_empty() {
        return Ok(0);
    }
    let about = scope_about(conn, scope)?;
    if about.as_ref().is_some_and(Vec::is_empty) {
        return Ok(0);
    }
    let (mut cypher, params) = scope.matching(about.as_deref());
    cypher.push_str("RETURN count(DISTINCT root);");
    let rows = run(conn, &cypher, params)?;
    Ok(usize::try_from(rows.first().and_then(|r| r.first()).map_or(0, int)).unwrap_or(0))
}

/// The nodes the claims of `partitions` are about, each with its partition, ordered by partition,
/// client, key and name. A claim whose subject is not written makes none.
pub(crate) fn subjects(
    conn: &Connection<'_>,
    partitions: &[String],
) -> Result<Vec<SubjectView>, String> {
    let rows = run(
        conn,
        "MATCH (c:Node)-[:NODE_HAS_VALUE]->(:ValueNode)-[:VALUE_HAS_TYPE]->(t:TypeDef)
         WHERE c.partition_id IN $partitions AND c.about_key <> ''
         MATCH (s:Node)-[:NODE_HAS_VALUE]->(:ValueNode)-[:VALUE_HAS_TYPE]->(st:TypeDef)
         WHERE s.node_key = c.about_key
         RETURN s.node_id, s.kind, s.record_key, s.name, s.label, st.type_id, s.partition_id, t.name
         ORDER BY c.issued_at, c.partition_id, c.kind, c.record_key, c.name;",
        vec![("partitions", list(partitions))],
    )?;
    let mut by_node: BTreeMap<(String, String, String, String), SubjectView> = BTreeMap::new();
    for row in rows {
        let entry = by_node
            .entry((
                text(col(&row, 6)),
                text(col(&row, 1)),
                text(col(&row, 2)),
                text(col(&row, 3)),
            ))
            .or_insert_with(|| SubjectView {
                subject_id: text(col(&row, 0)),
                kind: text(col(&row, 1)),
                key: text(col(&row, 2)),
                name: text(col(&row, 3)),
                label: optional_text(col(&row, 4)),
                type_id: text(col(&row, 5)),
                partition: text(col(&row, 6)),
                claims: 0,
                types: Vec::new(),
            });
        entry.claims += 1;
        let type_name = text(col(&row, 7));
        if !entry.types.contains(&type_name) {
            entry.types.push(type_name);
        }
    }
    Ok(by_node.into_values().collect())
}

/// The types `partitions` hold nodes of, with how many each partition holds, by type name.
pub(crate) fn present_types(
    conn: &Connection<'_>,
    partitions: &[String],
) -> Result<Vec<PresentType>, String> {
    let rows = run(
        conn,
        "MATCH (c:Node)-[:NODE_HAS_VALUE]->(:ValueNode)-[:VALUE_HAS_TYPE]->(t:TypeDef)
         WHERE c.partition_id IN $partitions
         RETURN t.type_id, t.name, t.canonical_name, t.description, t.kind, t.primitive_representation,
                c.partition_id, count(c)
         ORDER BY t.name, c.partition_id;",
        vec![("partitions", list(partitions))],
    )?;
    let mut out: Vec<PresentType> = Vec::new();
    for row in rows {
        let info = type_info(row.get(..6).unwrap_or_default());
        let held = (
            text(col(&row, 6)),
            usize::try_from(int(col(&row, 7))).unwrap_or(0),
        );
        match out.last_mut() {
            Some((last, counts)) if last.type_id == info.type_id => counts.push(held),
            _ => out.push((info, vec![held])),
        }
    }
    Ok(out)
}

/// The keys of the nodes in `partitions` that the node `node_id` of `kind`'s zone of `partition`
/// leads to by its relations named `relation`, or that lead to it. A relation leads only to a node
/// of the type it declares or one that extends it.
#[allow(clippy::too_many_arguments)] // one relation followed: where from, by which name, which way
pub(crate) fn related_keys(
    conn: &Connection<'_>,
    cache: &mut Cache,
    partitions: &[String],
    partition: &str,
    kind: &str,
    node_id: &str,
    relation: &str,
    direction: Direction,
) -> Result<Vec<String>, String> {
    if !partitions.iter().any(|p| p == partition) {
        return Ok(Vec::new());
    }
    let found = run(
        conn,
        "MATCH (c:Node) WHERE c.node_id = $id AND c.partition_id = $partition AND c.kind = $kind
         RETURN c.node_key;",
        vec![
            ("id", s(node_id)),
            ("partition", s(partition)),
            ("kind", s(kind)),
        ],
    )?;
    let Some(node_key) = found.first().map(|r| text(col(r, 0))) else {
        return Ok(Vec::new());
    };
    let (here, there) = match direction {
        Direction::Out => ("from_key", "to_key"),
        Direction::In => ("to_key", "from_key"),
    };
    let rows = run(
        conn,
        &format!(
            "MATCH (l:Link) WHERE l.{here} = $key AND l.name = $name
             MATCH (c:Node) WHERE c.node_key = $key
             MATCH (t:Node) WHERE t.node_key = l.{there} AND t.partition_id IN $partitions
             MATCH (c)-[:NODE_HAS_VALUE]->(:ValueNode)-[:VALUE_HAS_TYPE]->(ct:TypeDef)
             MATCH (t)-[:NODE_HAS_VALUE]->(:ValueNode)-[:VALUE_HAS_TYPE]->(tt:TypeDef)
             RETURN DISTINCT t.node_key, ct.type_id, tt.type_id, l.to_type;"
        ),
        vec![
            ("partitions", list(partitions)),
            ("key", s(&node_key)),
            ("name", s(relation)),
        ],
    )?;
    let mut keys = Vec::new();
    for row in rows {
        // The relation's target: the node followed to going out, the node followed from coming in.
        let target_type = match direction {
            Direction::Out => text(col(&row, 2)),
            Direction::In => text(col(&row, 1)),
        };
        if cache.is_a(conn, &target_type, &text(col(&row, 3)))? {
            keys.push(text(col(&row, 0)));
        }
    }
    Ok(keys)
}

/// Every entity type that has fields, by name.
pub(crate) fn entity_types(conn: &Connection<'_>) -> GraphResult<Vec<TypeInfo>> {
    let rows = run(
        conn,
        "MATCH (t:TypeDef)-[:TYPE_HAS_FIELD]->(:FieldSpec)
         WHERE t.kind = 'entity'
         RETURN DISTINCT t.type_id, t.name, t.canonical_name, t.description, t.kind, t.primitive_representation
         ORDER BY t.name;",
        no_params(),
    )
    .map_err(GraphError::Unavailable)?;
    Ok(rows.iter().map(|r| type_info(r)).collect())
}

/// Entity types with no fields: the ones a claim is about.
pub(crate) fn subject_types(conn: &Connection<'_>) -> GraphResult<Vec<TypeInfo>> {
    let rows = run(
        conn,
        "MATCH (t:TypeDef) WHERE t.kind = 'entity'
         OPTIONAL MATCH (t)-[:TYPE_HAS_FIELD]->(f:FieldSpec)
         WITH t, count(f) AS fields
         WHERE fields = 0
         RETURN t.type_id, t.name, t.canonical_name, t.description, t.kind, t.primitive_representation
         ORDER BY t.name;",
        no_params(),
    )
    .map_err(GraphError::Unavailable)?;
    Ok(rows.iter().map(|r| type_info(r)).collect())
}

pub(crate) fn get_type_by_name(conn: &Connection<'_>, name: &str) -> GraphResult<TypeInfo> {
    let rows = run(
        conn,
        "MATCH (t:TypeDef) WHERE t.name = $name
         RETURN t.type_id, t.name, t.canonical_name, t.description, t.kind, t.primitive_representation LIMIT 1;",
        vec![("name", s(name))],
    )
    .map_err(GraphError::Unavailable)?;
    match rows.first() {
        Some(row) => Ok(type_info(row)),
        None => Err(GraphError::UnknownTypeName {
            name: name.to_owned(),
            available: entity_types(conn)?.into_iter().map(|t| t.name).collect(),
        }),
    }
}

/// One filter, as `append_filter_condition` writes it: walk the path edge
/// by edge, matching each edge by its field id, then compare the leaf.
pub(super) fn append_filter(
    lines: &mut Vec<String>,
    params: &mut Vec<(String, Lv)>,
    condition: &FilterCondition,
    index: usize,
) {
    let mut parent = "root".to_owned();
    let mut leaf_has_where = false;
    for (depth, field) in condition.path.iter().enumerate() {
        let prefix = format!("filter_{index}_{depth}");
        let edge = format!("{prefix}_edge");
        let field_param = format!("{prefix}_field");
        let is_leaf = depth == condition.path.len() - 1;
        params.push((field_param.clone(), s(&field.field_id.0)));
        if field.cardinality == Cardinality::Many {
            let list = format!("{prefix}_list");
            let item = format!("{prefix}_item");
            lines.push(format!(
                "MATCH ({parent})-[{edge}:VALUE_HAS_OBJECT_MEMBER]->({list}:ValueNode)"
            ));
            lines.push(format!("  WHERE {edge}.field_id = ${field_param}"));
            lines.push(format!(
                "MATCH ({list})-[:VALUE_HAS_LIST_ITEM]->({item}:ValueNode)"
            ));
            parent = item;
            if is_leaf {
                leaf_has_where = false;
            }
        } else {
            let member = format!("{prefix}_value");
            lines.push(format!(
                "MATCH ({parent})-[{edge}:VALUE_HAS_OBJECT_MEMBER]->({member}:ValueNode)"
            ));
            lines.push(format!("  WHERE {edge}.field_id = ${field_param}"));
            parent = member;
            if is_leaf {
                leaf_has_where = true;
            }
        }
    }
    let Some(leaf) = condition.path.last() else {
        return;
    };
    let value_param = format!("filter_{index}_value");
    let (arm, bound) = filter_operand(leaf, &value_param);
    let operator = match condition.op {
        FilterOp::Eq | FilterOp::Contains => "=",
        FilterOp::Gt => ">",
        FilterOp::Gte => ">=",
        FilterOp::Lt => "<",
        FilterOp::Lte => "<=",
    };
    let keyword = if leaf_has_where { "  AND" } else { "WHERE" };
    lines.push(format!(
        "{keyword} union_extract({parent}.value, '{arm}') {operator} {bound}"
    ));
    params.push((value_param, filter_value(leaf, &condition.value)));
}

/// The union arm a leaf's values live in, and how the bound value is
/// written so it compares as that type.
pub(super) fn filter_operand(field: &FieldInfo, param: &str) -> (&'static str, String) {
    if field.is_reference() {
        return ("ref_subject_id", format!("${param}"));
    }
    match field.value_type.primitive {
        Primitive::Bool => ("bool_value", format!("${param}")),
        Primitive::Int => ("int_value", format!("${param}")),
        Primitive::Float => ("float_value", format!("${param}")),
        Primitive::Decimal => (
            "decimal_value",
            format!("CAST(${param} AS DECIMAL(38, 10))"),
        ),
        Primitive::Date => ("date_value", format!("${param}")),
        Primitive::Timestamp => ("timestamp_value", format!("${param}")),
        Primitive::String | Primitive::Reference => ("string_value", format!("${param}")),
    }
}

/// A filter's value as a parameter. The query builder has already checked
/// it against the field's type.
pub(super) fn filter_value(field: &FieldInfo, value: &Value) -> Lv {
    if field.is_reference() {
        return Lv::String(scalar_text(value));
    }
    match field.value_type.primitive {
        Primitive::Bool => Lv::Bool(value.as_bool().unwrap_or_default()),
        Primitive::Int => Lv::Int64(value.as_i64().unwrap_or_default()),
        Primitive::Float => Lv::Double(value.as_f64().unwrap_or_default()),
        Primitive::Date => value
            .as_str()
            .and_then(crate::conform::parse_date)
            .map_or_else(|| Lv::String(scalar_text(value)), Lv::Date),
        Primitive::Timestamp => value
            .as_str()
            .and_then(crate::conform::parse_timestamp)
            .map_or_else(
                || Lv::String(scalar_text(value)),
                |at| Lv::Timestamp(at.to_offset(UtcOffset::UTC)),
            ),
        _ => Lv::String(scalar_text(value)),
    }
}

pub(super) fn scalar_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// One node of a value tree, as read back.
pub(super) struct ReadNode {
    pub(super) kind: String,
    pub(super) payload: Option<Value>,
    /// Object members with their ordinal and key; list items by index.
    pub(super) members: Vec<(i64, String, String)>,
    pub(super) items: Vec<(i64, String)>,
}

impl ReadNode {
    fn new(kind: String, payload: Option<Value>) -> Self {
        Self {
            kind,
            payload,
            members: Vec::new(),
            items: Vec::new(),
        }
    }
}

/// The values under `roots`, as documents, walked a level at a time.
pub(super) fn read_values(
    conn: &Connection<'_>,
    roots: &[String],
) -> Result<HashMap<String, Value>, String> {
    let mut nodes: HashMap<String, ReadNode> = roots
        .iter()
        .map(|r| (r.clone(), ReadNode::new("object".into(), None)))
        .collect();
    let mut level: Vec<String> = roots.to_vec();
    for _ in 0..MAX_DEPTH {
        if level.is_empty() {
            break;
        }
        let ids = Lv::List(LogicalType::String, level.iter().map(|x| s(x)).collect());
        let mut next = Vec::new();
        let members = run(
            conn,
            "MATCH (p:ValueNode)-[e:VALUE_HAS_OBJECT_MEMBER]->(c:ValueNode) WHERE p.value_id IN $ids
             RETURN p.value_id, e.ordinal, e.member_key, c.value_id, c.representation_kind, c.value;",
            vec![("ids", ids.clone())],
        )?;
        for row in members {
            let (parent, child) = (text(col(&row, 0)), text(col(&row, 3)));
            if let Some(node) = nodes.get_mut(&parent) {
                node.members
                    .push((int(col(&row, 1)), text(col(&row, 2)), child.clone()));
            }
            next.push(child.clone());
            nodes.insert(
                child,
                ReadNode::new(text(col(&row, 4)), payload(col(&row, 5))),
            );
        }
        let items = run(
            conn,
            "MATCH (p:ValueNode)-[e:VALUE_HAS_LIST_ITEM]->(c:ValueNode) WHERE p.value_id IN $ids
             RETURN p.value_id, e.`index`, c.value_id, c.representation_kind, c.value;",
            vec![("ids", ids)],
        )?;
        for row in items {
            let (parent, child) = (text(col(&row, 0)), text(col(&row, 2)));
            if let Some(node) = nodes.get_mut(&parent) {
                node.items.push((int(col(&row, 1)), child.clone()));
            }
            next.push(child.clone());
            nodes.insert(
                child,
                ReadNode::new(text(col(&row, 3)), payload(col(&row, 4))),
            );
        }
        next.retain(|id| {
            nodes
                .get(id)
                .is_some_and(|n| n.kind == "object" || n.kind == "list")
        });
        level = next;
    }
    Ok(roots
        .iter()
        .map(|r| (r.clone(), document(&nodes, r, 0)))
        .collect())
}

pub(super) fn document(nodes: &HashMap<String, ReadNode>, id: &str, depth: usize) -> Value {
    let Some(node) = nodes.get(id) else {
        return Value::Null;
    };
    if depth > MAX_DEPTH {
        return Value::Null;
    }
    match node.kind.as_str() {
        "object" => {
            let mut members = node.members.clone();
            members.sort();
            let mut out = Map::new();
            for (_, key, child) in members {
                out.insert(key, document(nodes, &child, depth + 1));
            }
            Value::Object(out)
        }
        "list" => {
            let mut items = node.items.clone();
            items.sort();
            Value::Array(
                items
                    .iter()
                    .map(|(_, child)| document(nodes, child, depth + 1))
                    .collect(),
            )
        }
        _ => node.payload.clone().unwrap_or(Value::Null),
    }
}

/// A value node's payload as JSON.
pub(super) fn payload(value: &Lv) -> Option<Value> {
    let inner = match value {
        Lv::Union { value, .. } => value.as_ref(),
        other => other,
    };
    Some(match inner {
        Lv::Null(_) => return None,
        Lv::String(s) => Value::String(s.clone()),
        Lv::Bool(b) => Value::Bool(*b),
        Lv::Int64(i) => Value::Number((*i).into()),
        Lv::Int32(i) => Value::Number((*i).into()),
        Lv::Double(f) => Number::from_f64(*f).map_or(Value::Null, Value::Number),
        Lv::Decimal(d) => {
            let text = d.normalize().to_string();
            text.parse::<f64>()
                .ok()
                .and_then(Number::from_f64)
                .map(Value::Number)
                .unwrap_or(Value::String(text))
        }
        Lv::Date(d) => Value::String(d.to_string()),
        Lv::Timestamp(t) => Value::String(time_as_read(t)),
        other => Value::String(other.to_string()),
    })
}
