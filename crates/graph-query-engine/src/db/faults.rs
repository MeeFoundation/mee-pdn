//! Where the crate's tests make a write fail or the process end; empty without `test-util`.

/// Where the crate's tests make a write fail, or its process end. Empty without `test-util`, and
/// every check below does nothing.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Faults {
    /// A bulk load fails at the `COPY` into this table.
    #[cfg(feature = "test-util")]
    pub(crate) bulk_fails_at: Option<&'static str>,
    /// The process ends at the `COPY` into this table, the tables before it committed.
    #[cfg(feature = "test-util")]
    pub(crate) bulk_aborts_at: Option<&'static str>,
    /// The process ends in the middle of a key's write, after its first node.
    #[cfg(feature = "test-util")]
    pub(crate) key_aborts: bool,
    /// A failed bulk load's cleanup fails too, before taking anything out.
    #[cfg(feature = "test-util")]
    pub(crate) bulk_cleanup_fails: bool,
    /// The process ends in a rebuild, once the new graph's registry is written.
    #[cfg(feature = "test-util")]
    pub(crate) rebuild_aborts: bool,
}

#[cfg_attr(
    not(feature = "test-util"),
    allow(unused_variables, clippy::unused_self, clippy::unnecessary_wraps)
)]
impl Faults {
    /// Before a bulk load's `COPY` into `table`.
    pub(crate) fn before_copy(self, table: &str) -> Result<(), String> {
        #[cfg(feature = "test-util")]
        {
            if self.bulk_aborts_at == Some(table) {
                std::process::abort();
            }
            if self.bulk_fails_at == Some(table) {
                return Err(format!("the bulk load is made to fail at {table}"));
            }
        }
        Ok(())
    }

    /// After a key's first node is written.
    pub(crate) fn after_first_node(self) {
        #[cfg(feature = "test-util")]
        if self.key_aborts {
            std::process::abort();
        }
    }

    /// Before a failed bulk load is taken out.
    pub(crate) fn before_bulk_cleanup(self, failure: &str) -> Result<(), String> {
        #[cfg(feature = "test-util")]
        if self.bulk_cleanup_fails {
            return Err(format!("taking out a failed bulk load: {failure}"));
        }
        Ok(())
    }

    /// Once a rebuilt graph's registry is written.
    pub(crate) fn after_rebuilt_registry(self) {
        #[cfg(feature = "test-util")]
        if self.rebuild_aborts {
            std::process::abort();
        }
    }
}
