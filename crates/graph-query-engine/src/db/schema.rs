//! The graph's tables and how their rows are keyed.

/// Separates the parts of a link's key.
pub(super) const SEP: char = '\u{1f}';

/// The schema's version, kept in the graph: a graph of another version is made again.
pub(crate) const SCHEMA_VERSION: &str = "4";

/// `index` is a keyword from `LadybugDB` 0.22 on, so the property is quoted.
pub(crate) const SCHEMA_DDL: &[&str] = &[
    "CREATE NODE TABLE Meta(name STRING, value STRING, PRIMARY KEY(name));",
    "CREATE NODE TABLE Client(kind STRING, ontology STRING, PRIMARY KEY(kind));",
    "CREATE NODE TABLE KeyRow(key_id STRING, partition_id STRING, zone STRING, kind STRING, record_key STRING, revision STRING, fingerprint STRING, PRIMARY KEY(key_id));",
    "CREATE NODE TABLE PendingLoad(id STRING, zones STRING, PRIMARY KEY(id));",
    "CREATE NODE TABLE TypeDef(type_id STRING, name STRING, canonical_name STRING, description STRING, kind STRING, primitive_representation STRING, PRIMARY KEY(type_id));",
    "CREATE NODE TABLE FieldSpec(field_id STRING, member_key STRING, display_name STRING, required BOOL, cardinality STRING, ordinal INT64, PRIMARY KEY(field_id));",
    "CREATE NODE TABLE Node(node_key STRING, partition_id STRING, kind STRING, zone STRING, record_key STRING, node_id STRING, name STRING, issued_by STRING, issued_at STRING, issued_on STRING, label STRING, about_key STRING, PRIMARY KEY(node_key));",
    "CREATE NODE TABLE ValueNode(value_id STRING, partition_id STRING, zone STRING, record_key STRING, representation_kind STRING, value UNION(bool_value BOOL, int_value INT64, float_value DOUBLE, decimal_value DECIMAL(38, 10), string_value STRING, date_value DATE, timestamp_value TIMESTAMP, blob_value BLOB, ref_subject_id STRING), PRIMARY KEY(value_id));",
    "CREATE NODE TABLE Link(link_key STRING, partition_id STRING, zone STRING, record_key STRING, from_key STRING, name STRING, to_key STRING, to_type STRING, PRIMARY KEY(link_key));",
    "CREATE REL TABLE TYPE_HAS_FIELD(FROM TypeDef TO FieldSpec);",
    "CREATE REL TABLE TYPE_EXTENDS(FROM TypeDef TO TypeDef);",
    "CREATE REL TABLE FIELD_HAS_FIELD(FROM FieldSpec TO FieldSpec);",
    "CREATE REL TABLE FIELD_VALUE_TYPE(FROM FieldSpec TO TypeDef);",
    "CREATE REL TABLE NODE_HAS_VALUE(FROM Node TO ValueNode);",
    "CREATE REL TABLE VALUE_HAS_TYPE(FROM ValueNode TO TypeDef);",
    "CREATE REL TABLE VALUE_HAS_OBJECT_MEMBER(FROM ValueNode TO ValueNode, containment_id STRING, field_id STRING, member_key STRING, ordinal INT64);",
    "CREATE REL TABLE VALUE_HAS_LIST_ITEM(FROM ValueNode TO ValueNode, containment_id STRING, `index` INT64);",
];

/// A key qualified by its partition. Length-prefixed, so no partition and id can run together
/// into another pair's key.
pub(crate) fn key(partition: &str, id: &str) -> String {
    format!("{}:{partition}/{id}", partition.len())
}

/// A client's zone in a partition: the tag every node it wrote carries.
pub(crate) fn zone(partition: &str, kind: &str) -> String {
    key(partition, &format!("zone/{kind}"))
}

/// A node's key: its client's name for it, qualified by its partition, its client and the key it
/// is under. A relation and a claim lead to it by this key, which a write of that key again keeps.
pub(crate) fn node_key(partition: &str, kind: &str, record_key: &str, name: &str) -> String {
    key(partition, &key(kind, &key(record_key, name)))
}

/// A written key's row id: the key, qualified by its zone.
pub(crate) fn key_id(zone: &str, record_key: &str) -> String {
    key(zone, record_key)
}

/// A node's root value, qualified. Its callers address it as `<node id>/value`.
pub(super) fn root_key(node_key: &str) -> String {
    format!("{node_key}/value")
}
