//! A query built from a shape: a type, filters and a limit, refused when it is built if a path or a
//! filter does not fit the shape, so no query quietly matches nothing.

use serde_json::Value;

use super::shape::{
    Cardinality, FilterCondition, FilterOp, Primitive, ShapeError, ShapeNode, TypeId,
};

/// The row limit of a query that names none.
pub const DEFAULT_LIMIT: usize = 50;

/// A query over one entity type. Immutable: every method returns a new
/// query, so a partially built query can be shared and specialized.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityQuery {
    shape: ShapeNode,
    filters: Vec<FilterCondition>,
    limit: usize,
}

impl EntityQuery {
    /// Start a query from a loaded shape.
    pub fn new(shape: ShapeNode) -> Self {
        Self {
            shape,
            filters: Vec::new(),
            limit: DEFAULT_LIMIT,
        }
    }

    pub fn shape(&self) -> &ShapeNode {
        &self.shape
    }

    pub fn type_id(&self) -> &TypeId {
        &self.shape.type_info.type_id
    }

    pub fn filters(&self) -> &[FilterCondition] {
        &self.filters
    }

    pub fn limit_value(&self) -> usize {
        self.limit
    }

    /// The field keys available at the top level, for a caller deciding
    /// what to filter on.
    pub fn keys(&self) -> Vec<&str> {
        self.shape.member_keys()
    }

    /// Add a filter. The path is resolved against the shape and the
    /// operation is checked against what that field accepts, so both
    /// failures are refusals with the alternatives named.
    pub fn filter(
        mut self,
        path: &[impl AsRef<str>],
        op: FilterOp,
        value: Value,
    ) -> Result<Self, ShapeError> {
        let resolved = self.shape.resolve_path(path)?;
        let Some(leaf) = resolved.last() else {
            return Err(ShapeError::EmptyPath);
        };

        let supported = leaf.supported_filters();
        if !supported.contains(&op) {
            return Err(ShapeError::UnsupportedFilter {
                member_key: leaf.member_key.clone(),
                op,
                available: supported,
            });
        }

        let primitive = if leaf.is_reference() {
            Primitive::Reference
        } else {
            leaf.value_type.primitive
        };
        check_value_type(&leaf.member_key, primitive, &value)?;

        self.filters.push(FilterCondition {
            path: resolved,
            op,
            value,
        });
        Ok(self)
    }

    /// Convenience for the commonest case: equality on a top-level field.
    pub fn filter_eq(self, member_key: &str, value: Value) -> Result<Self, ShapeError> {
        self.filter(&[member_key], FilterOp::Eq, value)
    }

    /// At most `limit` nodes; 0 finds none.
    #[must_use]
    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    /// Whether an entity document satisfies every filter, comparing each value as its field's
    /// type the way the graph's filter does: a timestamp as an instant, whatever its offset. A
    /// value that is not of the field's type matches nothing.
    pub fn matches(&self, document: &Value) -> bool {
        self.filters
            .iter()
            .all(|condition| filter_matches(condition, document))
    }
}

fn check_value_type(
    member_key: &str,
    primitive: Primitive,
    value: &Value,
) -> Result<(), ShapeError> {
    if crate::conform::fits_primitive(primitive, value) {
        Ok(())
    } else {
        Err(ShapeError::WrongValueType {
            member_key: member_key.to_owned(),
            expected: primitive,
            got: format!("{} {value}", json_type_name(value)),
        })
    }
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "list",
        Value::Object(_) => "object",
    }
}

/// Walk a condition's path through a document, collecting every value the
/// path reaches. A `many` step fans out, which is what makes `contains`
/// mean "some item equals this".
fn collect_at_path(condition: &FilterCondition, document: &Value) -> Vec<Value> {
    let mut current = vec![document.clone()];
    for field in &condition.path {
        let mut next = Vec::new();
        for node in &current {
            let Some(value) = node.get(&field.member_key) else {
                continue;
            };
            match field.cardinality {
                Cardinality::Many => {
                    if let Some(items) = value.as_array() {
                        next.extend(items.iter().cloned());
                    }
                }
                Cardinality::One => next.push(value.clone()),
            }
        }
        current = next;
        if current.is_empty() {
            break;
        }
    }
    current
}

fn filter_matches(condition: &FilterCondition, document: &Value) -> bool {
    let leaf = condition.leaf();
    let primitive = if leaf.is_reference() {
        Primitive::Reference
    } else {
        leaf.value_type.primitive
    };
    let Some(target) = Typed::of(primitive, &condition.value) else {
        return false;
    };
    collect_at_path(condition, document)
        .iter()
        .filter_map(|candidate| Typed::of(primitive, candidate))
        .any(|candidate| compare(&candidate, condition.op, &target))
}

fn compare(candidate: &Typed, op: FilterOp, target: &Typed) -> bool {
    let Some(order) = candidate.ordering(target) else {
        return false;
    };
    match op {
        FilterOp::Eq | FilterOp::Contains => order.is_eq(),
        FilterOp::Gt => order.is_gt(),
        FilterOp::Gte => order.is_ge(),
        FilterOp::Lt => order.is_lt(),
        FilterOp::Lte => order.is_le(),
    }
}

/// A value read as its field's primitive, the way the graph's filter reads it: a value that is not
/// one matches nothing, and nothing converts.
enum Typed {
    Text(String),
    Bool(bool),
    Int(i64),
    Number(f64),
    Date(time::Date),
    Instant(time::OffsetDateTime),
}

impl Typed {
    fn of(primitive: Primitive, value: &Value) -> Option<Self> {
        if !crate::conform::fits_primitive(primitive, value) {
            return None;
        }
        Some(match primitive {
            Primitive::String | Primitive::Reference => Self::Text(value.as_str()?.to_owned()),
            Primitive::Bool => Self::Bool(value.as_bool()?),
            Primitive::Int => Self::Int(value.as_i64()?),
            Primitive::Float | Primitive::Decimal => Self::Number(value.as_f64()?),
            Primitive::Date => Self::Date(crate::conform::parse_date(value.as_str()?)?),
            Primitive::Timestamp => {
                Self::Instant(crate::conform::parse_timestamp(value.as_str()?)?)
            }
        })
    }

    fn ordering(&self, other: &Self) -> Option<std::cmp::Ordering> {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => Some(a.cmp(b)),
            (Self::Bool(a), Self::Bool(b)) => Some(a.cmp(b)),
            (Self::Int(a), Self::Int(b)) => Some(a.cmp(b)),
            (Self::Number(a), Self::Number(b)) => a.partial_cmp(b),
            (Self::Date(a), Self::Date(b)) => Some(a.cmp(b)),
            (Self::Instant(a), Self::Instant(b)) => Some(a.cmp(b)),
            _ => None,
        }
    }
}
