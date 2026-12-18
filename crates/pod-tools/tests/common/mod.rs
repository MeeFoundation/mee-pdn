//! The record store of a real pod, through the runtime's pods service, as a host gives it to
//! the pod-tools.
// Each test binary uses its own subset of the helpers.
#![allow(dead_code)]

use anyhow::Result;
use pdn_node::{IdentityService as _, PodId, PodsService as _, Runtime, SpawnOptions};
use pod_tools::{Operation, PdnId, RecordKind, RecordRef, Records, RecordsError};

/// One identity's access to one pod of a runtime.
pub struct PodRecords<'a> {
    pub runtime: &'a Runtime,
    pub identity: PdnId,
    pub pod: PodId,
}

fn failed(error: impl std::fmt::Display) -> RecordsError {
    RecordsError(error.to_string())
}

impl Records for PodRecords<'_> {
    async fn place(&self, kind: RecordKind, payload: &[u8]) -> Result<RecordRef, RecordsError> {
        self.runtime
            .pods()
            .put_record(self.identity, self.pod, kind, payload)
            .await
            .map_err(failed)
    }

    async fn append(&self, record: &RecordRef, operation: &[u8]) -> Result<(), RecordsError> {
        self.runtime
            .pods()
            .append_op(self.identity, self.pod, *record, operation)
            .await
            .map_err(failed)
    }

    async fn read(&self, record: &RecordRef) -> Result<Option<Vec<u8>>, RecordsError> {
        self.runtime
            .pods()
            .read(self.identity, self.pod, *record)
            .await
            .map_err(failed)
    }

    async fn operations(&self, record: &RecordRef) -> Result<Vec<Operation>, RecordsError> {
        Ok(self
            .runtime
            .pods()
            .read_ops(self.identity, self.pod, *record)
            .await
            .map_err(failed)?
            .into_iter()
            .map(|op| Operation {
                writer: op.id.writer,
                payload: op.payload,
            })
            .collect())
    }

    async fn list(&self) -> Result<Vec<RecordRef>, RecordsError> {
        self.runtime
            .pods()
            .list_records(self.identity, self.pod)
            .await
            .map_err(failed)
    }
}

/// A runtime hosting two members of one pod: the owner and a joined member.
pub struct TwoMembers {
    pub runtime: Runtime,
    _storage: tempfile::TempDir,
    pub owner: PdnId,
    pub member: PdnId,
    pub pod: PodId,
}

impl TwoMembers {
    pub async fn new() -> Result<Self> {
        let storage = tempfile::tempdir()?;
        let runtime = Runtime::spawn(SpawnOptions::on_directory(storage.path())).await?;
        let owner = runtime.identity().create().await?;
        let member = runtime.identity().create().await?;
        let pod = runtime.pods().create(owner).await?;
        let invite = runtime.pods().invite(owner, pod, None).await?;
        runtime.pods().join(member, invite).await?;
        Ok(Self {
            runtime,
            _storage: storage,
            owner,
            member,
            pod,
        })
    }

    pub fn records(&self, identity: PdnId) -> PodRecords<'_> {
        PodRecords {
            runtime: &self.runtime,
            identity,
            pod: self.pod,
        }
    }
}
