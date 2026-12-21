use crate::storage::RowId;

/// Constants for unset values
const UNSET_TX_ID: u64 = 0xFFFFFFFFFFFFFFFF;
/// Sentinel for deleted rows: commit_tx_id = DELETED_TX_ID means the row
/// was deleted (committed delete). Distinguished from UNSET_TX_ID (uncommitted).
const DELETED_TX_ID: u64 = 0xFFFFFFFFFFFFFFFE;
const UNSET_ROW_ID: [u8; 6] = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];

/// ISS110：哨兵 id（UNSET/DELETED）不能进入打开期水位。
fn watermark_candidate(tx_id: u64) -> u64 {
    if tx_id == UNSET_TX_ID || tx_id == DELETED_TX_ID {
        0
    } else {
        tx_id
    }
}

/// VersionHeader stores metadata for MVCC version chain
///
/// Layout (22 bytes):
/// - create_tx_id (8 bytes): transaction that created this version
/// - commit_tx_id (8 bytes): transaction that committed this version (UNSET = None)
/// - next_version (6 bytes): RowId pointing to previous version (UNSET = None)
pub struct VersionHeader {
    create_tx_id: u64,
    commit_tx_id: u64,     // UNSET_TX_ID = None
    next_version: [u8; 6], // RowId bytes, UNSET_ROW_ID = None
}

impl VersionHeader {
    pub fn new(create_tx_id: u64, commit_tx_id: Option<u64>) -> Self {
        Self {
            create_tx_id,
            commit_tx_id: commit_tx_id.unwrap_or(UNSET_TX_ID),
            next_version: UNSET_ROW_ID,
        }
    }

    pub fn create_tx_id(&self) -> u64 {
        self.create_tx_id
    }

    pub fn commit_tx_id(&self) -> Option<u64> {
        if self.commit_tx_id == UNSET_TX_ID {
            None
        } else {
            Some(self.commit_tx_id)
        }
    }

    pub fn next_version(&self) -> Option<RowId> {
        if self.next_version == UNSET_ROW_ID {
            None
        } else {
            Some(RowId::deserialize(&self.next_version))
        }
    }

    pub fn with_next_version(mut self, row_id: RowId) -> Self {
        row_id.serialize(&mut self.next_version);
        self
    }

    pub fn commit(mut self, commit_tx_id: u64) -> Self {
        // Preserve the tombstone (DELETED_TX_ID) marker. DeleteExecutor
        // marks the row as deleted BEFORE tx_manager.commit() runs, and
        // commit() then propagates the real tx_id to all versions in
        // tx_versions. Without this guard, commit() would silently
        // overwrite the delete sentinel and DataScan would resurrect the
        // row.
        if self.commit_tx_id != DELETED_TX_ID {
            self.commit_tx_id = commit_tx_id;
        }
        self
    }

    /// Mark this version as deleted (committed delete).
    /// Sets commit_tx_id to DELETED_TX_ID sentinel.
    pub fn mark_deleted(mut self) -> Self {
        self.commit_tx_id = DELETED_TX_ID;
        self
    }

    /// Mark this version as aborted (MS09 Iter000 D2): create_tx_id = 0 (no
    /// real transaction id matches it) plus the delete sentinel, chain
    /// pointer preserved. Aborted versions stay skipped by scan paths
    /// (`is_deleted()` remains true) and never suppress their predecessors —
    /// the rollback produces no residue and hides nothing.
    pub fn mark_aborted(mut self) -> Self {
        self.create_tx_id = 0;
        self.commit_tx_id = DELETED_TX_ID;
        self
    }

    /// Check if this version is marked as deleted.
    pub fn is_deleted(&self) -> bool {
        self.commit_tx_id == DELETED_TX_ID
    }

    /// ISS112：恢复期提交标记回填候选——仅当槽尚未带提交编码
    /// （`commit_tx_id == UNSET_TX_ID`，因此排除已提交与墓碑哨兵）且
    /// creator 是真实事务号（排除 `0` 中止标记与 `UNSET_TX_ID` /
    /// `DELETED_TX_ID` 哨兵）时返回 creator；调用方再核对它是否属于
    /// WAL 已判提交集合。
    pub fn committed_backfill_tx_id(&self) -> Option<u64> {
        if self.commit_tx_id().is_some() {
            return None;
        }
        let creator = self.create_tx_id;
        if creator == 0 || creator == UNSET_TX_ID || creator == DELETED_TX_ID {
            return None;
        }
        Some(creator)
    }

    /// ISS110：打开期数据页水位扫描对该版本头可贡献的最大事务 id。
    ///
    /// 纳入 `create_tx_id`（旧版本链、墓碑 deleter、未提交槽；中止槽的 0
    /// 自然不抬升），非删除槽的已提交 `commit_tx_id`；`DELETED_TX_ID` /
    /// `UNSET_TX_ID` 哨兵永不进入水位。
    pub fn watermark_tx_id(&self) -> u64 {
        let mut max = watermark_candidate(self.create_tx_id);
        if !self.is_deleted() {
            if let Some(commit) = self.commit_tx_id() {
                max = max.max(watermark_candidate(commit));
            }
        }
        max
    }

    /// Serialize to bytes (22 bytes)
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(22);
        bytes.extend_from_slice(&self.create_tx_id.to_le_bytes());
        bytes.extend_from_slice(&self.commit_tx_id.to_le_bytes());
        bytes.extend_from_slice(&self.next_version);
        bytes
    }

    /// Deserialize from bytes
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 22 {
            return None;
        }

        let create_tx_id = u64::from_le_bytes(bytes[0..8].try_into().unwrap());
        let commit_tx_id = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let next_version: [u8; 6] = bytes[16..22].try_into().unwrap();

        Some(Self {
            create_tx_id,
            commit_tx_id,
            next_version,
        })
    }

    /// Header size in bytes
    pub const SIZE: usize = 22;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version_header_new() {
        let header = VersionHeader::new(1, None);

        assert_eq!(header.create_tx_id(), 1);
        assert_eq!(header.commit_tx_id(), None);
        assert_eq!(header.next_version(), None);
    }

    #[test]
    fn test_version_header_with_next_version() {
        // Adapted to use existing RowId structure: page_id (u32) + slot_id (u16)
        let row_id = RowId::new(0x00010002, 3); // page_id = 0x00010002 (combined)
        let header = VersionHeader::new(1, None).with_next_version(row_id);

        assert_eq!(header.next_version(), Some(row_id));
    }

    #[test]
    fn test_version_header_commit() {
        let header = VersionHeader::new(1, None);
        let committed = header.commit(5);

        assert_eq!(committed.commit_tx_id(), Some(5));
    }

    #[test]
    fn test_version_header_serialize() {
        let row_id = RowId::new(0x00010002, 3);
        let header = VersionHeader::new(3, Some(5)).with_next_version(row_id);

        let bytes = header.to_bytes();
        assert_eq!(bytes.len(), 22);

        let decoded = VersionHeader::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.create_tx_id(), 3);
        assert_eq!(decoded.commit_tx_id(), Some(5));
        assert_eq!(decoded.next_version(), Some(row_id));
    }

    #[test]
    fn test_version_header_size() {
        assert_eq!(VersionHeader::SIZE, 22);
    }

    #[test]
    fn test_version_header_mark_deleted() {
        let header = VersionHeader::new(1, Some(5));
        assert!(!header.is_deleted());
        assert_eq!(header.commit_tx_id(), Some(5));

        let deleted = header.mark_deleted();
        assert!(deleted.is_deleted());
        // commit_tx_id returns Some(DELETED_TX_ID), not None
        assert_eq!(deleted.commit_tx_id(), Some(DELETED_TX_ID));
    }

    #[test]
    fn test_version_header_mark_aborted() {
        let row_id = RowId::new(1, 2);
        let header = VersionHeader::new(7, None).with_next_version(row_id);
        let aborted = header.mark_aborted();

        assert_eq!(aborted.create_tx_id(), 0, "aborted marker: no real tx id");
        assert!(
            aborted.is_deleted(),
            "aborted versions stay skipped by scans"
        );
        assert_eq!(aborted.commit_tx_id(), Some(DELETED_TX_ID));
        assert_eq!(
            aborted.next_version(),
            Some(row_id),
            "chain pointer preserved for predecessor backtracking"
        );
    }

    #[test]
    fn test_version_header_deleted_uncommitted_distinct() {
        // Uncommitted: commit_tx_id = UNSET_TX_ID
        let uncommitted = VersionHeader::new(1, None);
        assert!(!uncommitted.is_deleted());
        assert_eq!(uncommitted.commit_tx_id(), None);

        // Deleted: commit_tx_id = DELETED_TX_ID
        let deleted = VersionHeader::new(1, None).mark_deleted();
        assert!(deleted.is_deleted());
        assert_eq!(deleted.commit_tx_id(), Some(DELETED_TX_ID));
    }

    /// ISS110：打开期水位取值排除哨兵——普通已提交取 create/commit 最大，
    /// 未提交取创建者，墓碑纳入 deleter/creator id 但排除 DELETED_TX_ID，
    /// 中止返回 0。
    #[test]
    fn test_version_header_watermark_tx_id_excludes_sentinels() {
        assert_eq!(VersionHeader::new(3, Some(7)).watermark_tx_id(), 7);
        assert_eq!(VersionHeader::new(9, Some(5)).watermark_tx_id(), 9);
        assert_eq!(VersionHeader::new(4, None).watermark_tx_id(), 4);

        let tombstone = VersionHeader::new(11, None).mark_deleted();
        assert_eq!(
            tombstone.watermark_tx_id(),
            11,
            "tombstone must contribute its deleter/creator id"
        );

        let aborted = VersionHeader::new(13, None).mark_aborted();
        assert_eq!(
            aborted.watermark_tx_id(),
            0,
            "aborted slot must contribute no tx id"
        );

        assert_eq!(
            VersionHeader::new(UNSET_TX_ID, None).watermark_tx_id(),
            0,
            "UNSET_TX_ID sentinel must never enter the watermark"
        );
        assert_eq!(
            VersionHeader::new(DELETED_TX_ID, Some(4)).watermark_tx_id(),
            4,
            "DELETED_TX_ID sentinel must never enter the watermark"
        );
        assert_eq!(
            VersionHeader::new(5, Some(UNSET_TX_ID)).watermark_tx_id(),
            5,
            "UNSET commit must not enter the watermark"
        );
        assert_eq!(
            VersionHeader::new(6, Some(DELETED_TX_ID)).watermark_tx_id(),
            6,
            "DELETED commit must not enter the watermark"
        );
    }

    /// ISS112：恢复回填候选仅接受未带提交编码的真实 creator 非墓碑槽。
    #[test]
    fn test_committed_backfill_tx_id_candidates() {
        assert_eq!(
            VersionHeader::new(7, None).committed_backfill_tx_id(),
            Some(7)
        );
        assert_eq!(
            VersionHeader::new(7, Some(9)).committed_backfill_tx_id(),
            None
        );
        assert_eq!(
            VersionHeader::new(7, None)
                .mark_deleted()
                .committed_backfill_tx_id(),
            None
        );
        assert_eq!(
            VersionHeader::new(7, None)
                .mark_aborted()
                .committed_backfill_tx_id(),
            None
        );
        assert_eq!(
            VersionHeader::new(0, None).committed_backfill_tx_id(),
            None
        );
        assert_eq!(
            VersionHeader::new(UNSET_TX_ID, None).committed_backfill_tx_id(),
            None
        );
        assert_eq!(
            VersionHeader::new(DELETED_TX_ID, None).committed_backfill_tx_id(),
            None
        );
    }
}
