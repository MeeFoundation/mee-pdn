//! The CSV files a bulk load and the registry are `COPY`d from.

use lbug::Connection;

use crate::storage::Staging;

/// Write `rows` as CSV and `COPY` them into `table`. Nothing to copy is not
/// a copy.
pub(super) fn copy(
    conn: &Connection<'_>,
    dir: &Staging,
    table: &str,
    header: &[&str],
    rows: &[Vec<String>],
) -> Result<(), String> {
    if rows.is_empty() {
        return Ok(());
    }
    let path = dir.path().join(format!("{table}.csv"));
    let mut csv = String::new();
    csv_line(&mut csv, header.iter().copied());
    for row in rows {
        csv_line(&mut csv, row.iter().map(String::as_str));
    }
    std::fs::write(&path, csv).map_err(|e| format!("writing {}: {e}", path.display()))?;
    // PARALLEL=false: a quoted field may hold a newline, which the
    // parallel reader cannot split around.
    let text = path
        .to_str()
        .ok_or_else(|| format!("{} is not UTF-8, so no COPY can name it", path.display()))?;
    let cypher = format!(
        "COPY {table} FROM '{}' (HEADER=true, PARALLEL=false);",
        text.replace('\\', "\\\\").replace('\'', "\\'")
    );
    conn.query(&cypher)
        .map_err(|e| format!("{e} — in: {cypher}"))?;
    Ok(())
}

/// One CSV line, every field quoted, quotes doubled.
pub(super) fn csv_line<'a>(out: &mut String, fields: impl Iterator<Item = &'a str>) {
    let mut first = true;
    for field in fields {
        if !first {
            out.push(',');
        }
        first = false;
        if field.is_empty() {
            // Unquoted and empty reads as NULL, which is what an absent
            // optional column is.
            continue;
        }
        out.push('"');
        out.push_str(&field.replace('"', "\"\""));
        out.push('"');
    }
    out.push('\n');
}
