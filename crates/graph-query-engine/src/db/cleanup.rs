//! Taking out what a key, a zone or a partition holds, when its client or the application asks.
//! Nothing is taken out by a rule: a node another node leads to or is about stays until its own
//! client removes it.

use lbug::Connection;

use super::schema::zone;
use super::{col, run, s, text};

/// Remove one zone's nodes, values, relations and key rows; every other zone and the registry
/// stay.
pub(crate) fn clear_zone(conn: &Connection<'_>, zone: &str) -> Result<(), String> {
    for label in ["Node", "ValueNode", "Link", "KeyRow"] {
        run(
            conn,
            &format!("MATCH (n:{label}) WHERE n.zone = $zone DETACH DELETE n;"),
            vec![("zone", s(zone))],
        )?;
    }
    Ok(())
}

/// Remove what one key holds: its nodes, their values, its relations and its row.
pub(crate) fn remove_key(
    conn: &Connection<'_>,
    partition: &str,
    kind: &str,
    record_key: &str,
) -> Result<(), String> {
    let zone = zone(partition, kind);
    for label in ["Node", "ValueNode", "Link", "KeyRow"] {
        run(
            conn,
            &format!("MATCH (n:{label}) WHERE n.zone = $zone AND n.record_key = $record DETACH DELETE n;"),
            vec![("zone", s(&zone)), ("record", s(record_key))],
        )?;
    }
    Ok(())
}

/// The zones `kind` wrote, in every partition, each with its partition.
pub(crate) fn zones_of(conn: &Connection<'_>, kind: &str) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    for query in [
        "MATCH (n:Node) WHERE n.kind = $kind RETURN DISTINCT n.zone, n.partition_id;",
        "MATCH (k:KeyRow) WHERE k.kind = $kind RETURN DISTINCT k.zone, k.partition_id;",
    ] {
        for row in run(conn, query, vec![("kind", s(kind))])? {
            let found = (text(col(&row, 0)), text(col(&row, 1)));
            if !out.contains(&found) {
                out.push(found);
            }
        }
    }
    Ok(out)
}

/// Remove everything in `partition`: its nodes, values, relations and key rows.
pub(crate) fn clear_partition(conn: &Connection<'_>, partition: &str) -> Result<(), String> {
    for label in ["Node", "ValueNode", "Link", "KeyRow"] {
        run(
            conn,
            &format!("MATCH (n:{label}) WHERE n.partition_id = $partition DETACH DELETE n;"),
            vec![("partition", s(partition))],
        )?;
    }
    Ok(())
}
