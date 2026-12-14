//! The keys a client's zone holds, with their revisions and fingerprints.

use std::collections::HashMap;

use lbug::Connection;

use super::{col, list, opt, optional_text, run, s, text};

/// One key as the graph holds it.
pub(crate) struct HeldKey {
    pub(crate) revision: Option<String>,
    pub(crate) fingerprint: String,
}

/// The keys `zones` hold, by zone and key.
pub(crate) fn held_keys(
    conn: &Connection<'_>,
    zones: &[String],
) -> Result<HashMap<(String, String), HeldKey>, String> {
    let rows = run(
        conn,
        "MATCH (k:KeyRow) WHERE k.zone IN $zones RETURN k.zone, k.record_key, k.revision, k.fingerprint;",
        vec![("zones", list(zones))],
    )?;
    Ok(rows
        .iter()
        .map(|r| {
            (
                (text(col(r, 0)), text(col(r, 1))),
                HeldKey {
                    revision: optional_text(col(r, 2)),
                    fingerprint: text(col(r, 3)),
                },
            )
        })
        .collect())
}

/// The id the graph gives each of `node_keys` it holds, kept when the node's key is written again.
pub(crate) fn held_ids(
    conn: &Connection<'_>,
    node_keys: &[String],
) -> Result<HashMap<String, String>, String> {
    if node_keys.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = run(
        conn,
        "MATCH (n:Node) WHERE n.node_key IN $keys RETURN n.node_key, n.node_id;",
        vec![("keys", list(node_keys))],
    )?;
    Ok(rows
        .iter()
        .map(|r| (text(col(r, 0)), text(col(r, 1))))
        .collect())
}

/// Set a held key's revision, nothing else about it changing.
pub(crate) fn set_revision(
    conn: &Connection<'_>,
    key_id: &str,
    revision: Option<&str>,
) -> Result<(), String> {
    run(
        conn,
        "MATCH (k:KeyRow) WHERE k.key_id = $id SET k.revision = $revision;",
        vec![("id", s(key_id)), ("revision", opt(revision))],
    )?;
    Ok(())
}
