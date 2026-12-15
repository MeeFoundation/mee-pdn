//! Notes: texts a pod's members edit together, each a mergeable-document whose operations are
//! batches of edits. Spec: mia-docs, `components/mee-pdn/pod-tools/notes`.

mod edit;
mod fold;
mod format;

pub use edit::{spans, Change, Typing, DUE_BYTES, DUE_STEPS};
pub use fold::{Char, Text};
pub use format::{
    encode_batch, encode_header, is_title, Batch, BatchId, CharId, Header, NoteFormat, NoteRef,
    Span, Step, Style,
};

use pdn_types::{PdnId, RecordKind, RecordRef};

use crate::mergeable::{documents, Document};
use crate::records::{Records, RecordsError};
use crate::MAX_ENTRY_PAYLOAD;

/// A note, read from its document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub record: RecordRef,
    pub title: String,
    /// Milliseconds since 1970 by the writers' clocks, trusted as they are: the header's, and
    /// the newest of it and the batches'.
    pub created_at: u64,
    pub edited_at: u64,
    /// In the store's order.
    pub batches: Vec<Batch>,
    pub malformed: usize,
}

impl Note {
    pub fn author(&self) -> PdnId {
        self.record.member
    }

    /// The note from its document.
    pub fn from_document(document: Document<Header, Batch>) -> Self {
        let batches: Vec<Batch> = document.ops.into_iter().map(|(_, batch)| batch).collect();
        let edited_at = batches
            .iter()
            .map(|b| b.at)
            .fold(document.header.at, u64::max);
        Self {
            record: document.record,
            title: document.header.title,
            created_at: document.header.at,
            edited_at,
            batches,
            malformed: document.malformed,
        }
    }

    /// The note's text: its batches folded, then `local`, the batches this writer has not read
    /// back yet. A batch read back counts once, from the store.
    pub fn text<'a>(&'a self, local: impl IntoIterator<Item = &'a Batch>) -> Text {
        Text::fold(self.batches.iter().chain(local))
    }
}

/// Why a note was not written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NoteError {
    #[error("not a note title: 1 to 200 bytes of UTF-8 on one line")]
    NotATitle,
    #[error("not a batch of edits: no step, an empty text or span, or more than a count holds")]
    NotABatch,
    #[error("an edit of {0} bytes is over the {MAX_ENTRY_PAYLOAD} one write takes")]
    TooLarge(usize),
    #[error(transparent)]
    Records(#[from] RecordsError),
}

/// Places a note titled `title`, created `at` milliseconds since 1970.
///
/// # Errors
///
/// A title that is not one, or the record store failing.
pub async fn create(records: &impl Records, title: &str, at: u64) -> Result<RecordRef, NoteError> {
    let header = encode_header(&Header {
        title: title.to_owned(),
        at,
    })
    .ok_or(NoteError::NotATitle)?;
    Ok(records
        .place(RecordKind::MergeableDocument, &header)
        .await?)
}

/// Writes a batch of edits to a note.
///
/// # Errors
///
/// A batch that does not encode or is over [`MAX_ENTRY_PAYLOAD`], or the record store failing.
pub async fn write(
    records: &impl Records,
    note: &RecordRef,
    batch: &Batch,
) -> Result<(), NoteError> {
    let payload = encode_batch(batch).ok_or(NoteError::NotABatch)?;
    if payload.len() > MAX_ENTRY_PAYLOAD {
        return Err(NoteError::TooLarge(payload.len()));
    }
    Ok(records.append(note, &payload).await?)
}

/// Every note the pod holds, by title and then by record.
///
/// # Errors
///
/// Where the record store fails.
pub async fn list(records: &impl Records) -> Result<Vec<Note>, RecordsError> {
    let mut notes: Vec<Note> = documents::<NoteFormat>(records)
        .await?
        .into_iter()
        .map(Note::from_document)
        .collect();
    notes.sort_by(|a, b| (&a.title, a.record).cmp(&(&b.title, b.record)));
    Ok(notes)
}
