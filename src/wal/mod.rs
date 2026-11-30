//! WAL (Write-Ahead Logging) 模块
//!
//! 提供原子性保障和崩溃恢复能力

mod buffer;
mod checkpoint;
mod reader;
mod record;
// MS24 Iter001 replan (2.9/D9): `pub(crate)` 供事务层回滚通道复用
// `recovery::extract_index_keys` 作为索引键派生单一来源（对外导出不变）。
pub(crate) mod recovery;
mod writer;

pub use buffer::WALBuffer;
pub use checkpoint::{CheckpointManager, CheckpointSite};
// MS62 T3：带锚位点读取供 `database::assemble` 打开期配对校验复用
//（checkpoint 模块本身保持私有，对外导出面不变）。明文变体只在 no-crypto
// 构建被 helper 消费（crypto 构建走密封变体）。
#[cfg(not(feature = "crypto"))]
pub(crate) use checkpoint::read_site_file_anchored;
#[cfg(feature = "crypto")]
pub(crate) use checkpoint::read_site_file_anchored_with_cipher;
pub use reader::WalReader;
pub use record::{GroupVerdict, WalError, WalRecord, WalRecordType};
pub use recovery::RecoveryManager;
pub use writer::{WalWriter, DEFAULT_CHECKPOINT_BYTES};
