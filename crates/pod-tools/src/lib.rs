//! Pod-tools: what a pod's members keep in it, each kind in records of its own. Notes are
//! mergeable-documents folded into one text on every reader ([`notes`]); Info keeps claims, typed
//! by the ontology, and reflects them into the graph ([`info`]). Both reach a pod's record store
//! through [`Records`], which the host implements. Spec: mia-docs,
//! `components/mee-pdn/pod-tools`.

mod bytes;
pub mod info;
pub mod mergeable;
pub mod notes;
mod records;

pub use records::{Operation, Records, RecordsError};

pub use pdn_types::{PdnId, RecordKind, RecordRef};

/// The largest payload one record of a claim, or one operation of a mergeable-document, takes:
/// what a phone's host accepts.
pub const MAX_ENTRY_PAYLOAD: usize = 1_048_576;
