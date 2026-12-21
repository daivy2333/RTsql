pub mod add_column_count_flush_window;
pub mod add_column_narrowing_wait;
mod async_storage;
pub mod btree;
mod buffer_pool;
pub mod catalog;
pub mod catalog_commit_flush_window;
#[cfg(feature = "crypto")]
pub(crate) mod crypto;
pub mod data;
mod data_page;
pub mod data_page_write_failpoint;
mod error;
mod file_header;
mod file_storage;
pub mod free_page_rebuild;
pub mod integrity;
mod memory_storage;
mod page;
pub mod page_format;
mod page_frame;
mod page_id;
pub mod page_visibility;

pub use async_storage::AsyncStorage;
pub use btree::{
    BTree, CatalogRootSlot, IndexManager, InternalNode, LeafNode, Node, SyncPageLoader,
    WritePauseHandle, WritePausePosition, INTERNAL_NODE, LEAF_NODE,
};
pub use buffer_pool::BufferPool;
pub use catalog::{
    Catalog, CatalogColumnRow, CatalogKind, CatalogRow, COLUMNS_PAGE_ID, COLUMNS_SYSTEM_NAME,
    TABLES_PAGE_ID, TABLES_SYSTEM_NAME,
};
pub use data::{ForeignKeyMeta, NarrowingGuard, NarrowingState, TableManager, TableMeta};
pub use data_page::{
    corrupted_data_page_slot_count_error, corrupted_data_page_slot_error,
    delete_tuple_from_data_page, page_write_error_to_storage_error, read_tuple_from_data_page,
    short_data_page_slot_error, update_version_header_in_data_page, write_tuple_to_data_page,
};
pub use error::{Result, StorageError};
pub(crate) use error::SERIALIZATION_FAILURE_SQLSTATE;
pub use file_header::{FileHeader, FLAG_ENCRYPTED, FORMAT_VERSION, HEADER_SIZE, KNOWN_FLAGS_MASK};
#[cfg(feature = "crypto")]
pub(crate) use file_storage::DerivedOpenError;
/// MS62 T9（Iteration 002）：busy-timeout 通道默认预算单源——进程内写闸门
/// 等待与文件锁等待共用。
pub(crate) use file_storage::DEFAULT_LOCK_WAIT;
pub(crate) use file_storage::{consume_io_failpoint, IoFailPointSlot};
pub use file_storage::{FileStorage, IoFailPoint};
pub use memory_storage::MemoryStorage;
pub use page::Page;
pub use page_format::{ColumnType, Key, RowId, MAX_KEY_LEN};
pub use page_frame::PageGuard;
pub use page_id::PageId;
pub use page_visibility::PageVisibilityInfo;
pub use page_visibility::MIN_CREATE_UNKNOWN;
