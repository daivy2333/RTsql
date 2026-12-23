use std::sync::Arc;
use tokio::sync::Semaphore;

use dashmap::DashMap;

use crate::storage::{
    corrupted_data_page_slot_count_error, corrupted_data_page_slot_error,
    page_format::{overflow, SlottedPageRef},
    page_frame::{PageFrame, PageGuard},
    short_data_page_slot_error, AsyncStorage, Page, PageId, PageVisibilityInfo, Result, RowId,
    StorageError, MIN_CREATE_UNKNOWN,
};
use crate::transaction::{Snapshot, VersionHeader};

/// Maximum number of in-flight cache miss loads.
/// Covers typical NVMe SSD QD (16-32) without wasting permit memory.
/// See `design.md` 决策 2 for the selection rationale.
const MISS_SEMAPHORE_PERMITS: usize = 16;

type PageTable = DashMap<PageId, Arc<std::sync::Mutex<PageFrame>>>;

pub struct BufferPool {
    /// Page cache: PageId → Arc<Mutex<PageFrame>>
    ///
    /// M31: Migrated from `RwLock<HashMap<...>>` to `DashMap<...>` for lock-free
    /// concurrent reads. Each shard is independently RwLocked, so cache hit
    /// path (`pages.get`) is fully lock-free. Writes (`pages.insert`/`remove`)
    /// lock only the affected shard.
    ///
    /// SAFETY: Each PageFrame uses std::sync::Mutex. This is safe because:
    /// 1. PageGuard/PageDataGuard are never held across .await points
    /// 2. All Mutex lock/unlock operations are in sync code (no .await between lock and unlock)
    pages: Arc<PageTable>,
    /// Per-page MVCC visibility map for fast-path skipping.
    /// DashMap provides lock-free concurrent access — no deadlock risk
    /// with existing page cache locks.
    vis_map: DashMap<PageId, PageVisibilityInfo>,
    /// M31: Bounded concurrency for in-flight cache miss loads.
    /// Held in `Arc` so we can use `Semaphore::acquire_owned()` (the permit
    /// returned by `acquire()` is not `Send` across .await points).
    miss_sem: Arc<Semaphore>,
    /// M31: Per-page load locks to serialize concurrent loads of the same
    /// page. Ensures the double-check pattern in `get_page` is correct
    /// (R1: "Double-checked single loading per page"): only one thread
    /// can be in the load path for a given page at a time.
    loading_locks: DashMap<PageId, Arc<tokio::sync::Mutex<()>>>,
    /// 驱逐时钟：短同步临界区，任何 `.await` 期间都不持有（M13）。
    clock_hand: Arc<std::sync::Mutex<Vec<PageId>>>,
    capacity: usize,
    storage: Arc<dyn AsyncStorage>,
}

/// 持帧锁复制脏页并标记写入在途。已经在途，或当前不脏，则本轮不发写。
fn claim_dirty_for_write(frame: &std::sync::Mutex<PageFrame>) -> Option<Page> {
    let mut guard = frame.lock().unwrap();
    if guard.write_in_flight || !guard.dirty {
        return None;
    }
    let page = guard.page.clone();
    guard.write_in_flight = true;
    guard.dirty = false;
    Some(page)
}

/// 按写盘结果收尾单个已认领页：清在途；失败恢复脏位，成功保留在途期间的再改脏。
fn finish_write_in_flight(pages: &PageTable, page_id: PageId, success: bool) {
    if let Some(entry) = pages.get(&page_id) {
        let mut frame_guard = entry.value().lock().unwrap();
        frame_guard.write_in_flight = false;
        if !success {
            frame_guard.dirty = true;
        }
    }
}

fn finish_pages_in_flight(pages: &PageTable, page_ids: &[PageId], success: bool) {
    for page_id in page_ids {
        finish_write_in_flight(pages, *page_id, success);
    }
}

/// 已认领但尚未发出的写盘页。调用方 future 被取消或提前返回 Err 时，
/// Drop 把这些页恢复为 `dirty = true`、`write_in_flight = false`。
struct PendingClaims {
    pages: Arc<PageTable>,
    entries: Vec<(PageId, Page)>,
}

impl PendingClaims {
    fn new(pages: Arc<PageTable>, entries: Vec<(PageId, Page)>) -> Self {
        Self { pages, entries }
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 队首相邻页号差 1 的连续段长度（已按页号升序）。
    fn contiguous_prefix_len(&self) -> usize {
        let mut end = 1;
        while end < self.entries.len() {
            let previous = self.entries[end - 1].0;
            let current = self.entries[end].0;
            if previous.0.checked_add(1) != Some(current.0) {
                break;
            }
            end += 1;
        }
        end
    }

    fn take_prefix(&mut self, count: usize) -> Vec<Page> {
        self.entries
            .drain(..count)
            .map(|(_, page)| page)
            .collect()
    }
}

impl Drop for PendingClaims {
    fn drop(&mut self) {
        for (page_id, _) in &self.entries {
            finish_write_in_flight(&self.pages, *page_id, false);
        }
    }
}

/// 在独立 task 中执行写盘并用写盘 task 自身完成终态收尾：调用方 future
/// 被丢弃只放弃等待，不会丢掉已发出写的结果。
fn spawn_flush_write(
    pages: Arc<PageTable>,
    storage: Arc<dyn AsyncStorage>,
    pages_to_write: Vec<Page>,
) -> tokio::task::JoinHandle<Result<()>> {
    tokio::spawn(async move {
        let page_ids: Vec<PageId> = pages_to_write.iter().map(|page| page.id).collect();
        let write_result = if pages_to_write.len() >= 2 {
            storage.write_page_run(pages_to_write).await
        } else {
            storage.write_page(page_ids[0], &pages_to_write[0]).await
        };
        finish_pages_in_flight(&pages, &page_ids, write_result.is_ok());
        write_result
    })
}

async fn await_flush_write(
    handle: tokio::task::JoinHandle<Result<()>>,
    pages: &PageTable,
    page_ids: &[PageId],
) -> Result<()> {
    match handle.await {
        Ok(result) => result,
        Err(join_error) => {
            finish_pages_in_flight(pages, page_ids, false);
            Err(StorageError::JoinError(join_error))
        }
    }
}

/// 驱逐候选的写盘终态：清在途；失败恢复脏位；成功且仍脏或有引用时留在池内
/// 并回 clock，成功且干净才移出页表。返回是否已移出页表。
fn finalize_evicted_page(
    pages: &PageTable,
    clock_hand: &std::sync::Mutex<Vec<PageId>>,
    candidate_id: PageId,
    success: bool,
) -> bool {
    let frame = match pages.get(&candidate_id) {
        Some(entry) => entry.value().clone(),
        None => return false,
    };
    let mut frame_guard = frame.lock().unwrap();
    frame_guard.write_in_flight = false;
    if !success {
        frame_guard.dirty = true;
    }
    let remove = success && !frame_guard.dirty && frame_guard.ref_count == 0;
    drop(frame_guard);
    if remove {
        pages.remove(&candidate_id);
        return true;
    }
    if pages.contains_key(&candidate_id) {
        clock_hand.lock().unwrap().push(candidate_id);
    }
    false
}

fn spawn_evict_write(
    pages: Arc<PageTable>,
    clock_hand: Arc<std::sync::Mutex<Vec<PageId>>>,
    storage: Arc<dyn AsyncStorage>,
    candidate_id: PageId,
    page_copy: Page,
) -> tokio::task::JoinHandle<Result<bool>> {
    tokio::spawn(async move {
        let write_result = storage.write_page(candidate_id, &page_copy).await;
        let removed =
            finalize_evicted_page(&pages, &clock_hand, candidate_id, write_result.is_ok());
        match write_result {
            Ok(()) => Ok(removed),
            Err(error) => Err(error),
        }
    })
}

async fn await_evict_write(
    handle: tokio::task::JoinHandle<Result<bool>>,
    pages: &PageTable,
    clock_hand: &std::sync::Mutex<Vec<PageId>>,
    candidate_id: PageId,
) -> Result<bool> {
    match handle.await {
        Ok(result) => result,
        Err(join_error) => {
            finalize_evicted_page(pages, clock_hand, candidate_id, false);
            Err(StorageError::JoinError(join_error))
        }
    }
}

impl BufferPool {
    pub fn new(capacity: usize, storage: Arc<dyn AsyncStorage>) -> Result<Self> {
        if capacity == 0 {
            return Err(StorageError::InvalidCapacity(capacity));
        }

        Ok(Self {
            pages: Arc::new(DashMap::new()),
            vis_map: DashMap::new(),
            miss_sem: Arc::new(Semaphore::new(MISS_SEMAPHORE_PERMITS)),
            loading_locks: DashMap::new(),
            clock_hand: Arc::new(std::sync::Mutex::new(Vec::new())),
            capacity,
            storage,
        })
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Get storage reference for page allocation
    pub fn storage(&self) -> &Arc<dyn AsyncStorage> {
        &self.storage
    }

    pub async fn get_page(&self, page_id: PageId) -> Result<PageGuard> {
        // 1. Lock-free cache hit check
        if let Some(frame) = self.pages.get(&page_id) {
            return Ok(PageGuard::new(frame.clone()));
        }

        // 2. Cache miss path: acquire miss permit to bound in-flight IO loads.
        // The permit is held for the entire miss path (including eviction)
        // and released at scope end (success or error).
        let permit = self
            .miss_sem
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| StorageError::SemaphoreClosed)?;

        // 3. Per-page load serialization. DashMap doesn't provide a global
        // write lock, so multiple threads can pass the double-check below and
        // all call storage.read_page. We need a per-page mutex to ensure
        // exactly one thread loads each page (correctness for R1/E1).
        //
        // Acquire ordering: miss_sem → loading_lock → pages → clock_hand.
        // loading_lock is per-page, so different pages load in parallel.
        // clock_hand is a short synchronous critical section, never held across
        // .await (M13).
        let loading_lock = self
            .loading_locks
            .entry(page_id)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        let _load_guard = loading_lock.lock().await;

        // 4. Double-check under per-page lock — another thread may have
        // loaded the page in the gap between step 1 and the load lock.
        if let Some(frame) = self.pages.get(&page_id) {
            return Ok(PageGuard::new(frame.clone()));
        }

        // 5. Capacity check + eviction
        if self.pages.len() >= self.capacity {
            self.evict_one().await?;
        }

        // 6. Load from storage (storage errors propagate; permit still released by Drop)
        let page = self.storage.read_page(page_id).await?;
        let frame = Arc::new(std::sync::Mutex::new(PageFrame::new(page)));

        // 7. Insert into cache (DashMap shard-locked; no global lock)
        self.pages.insert(page_id, frame.clone());
        self.clock_hand.lock().unwrap().push(page_id);

        drop(permit);

        Ok(PageGuard::new(frame))
    }

    /// M20: Zero-copy page data accessor (closure-based API).
    ///
    /// Returns a `&[u8]` view (4096 bytes) to the page data without copying.
    /// The closure receives the slice, may construct a `SlottedPageRef` to
    /// read slots, and the page lock is released when the closure returns.
    ///
    /// Why a closure (not `Result<PageDataGuard<'_>>`): the `MutexGuard`
    /// inside `PageDataGuard` borrows from the page frame, so the borrow
    /// cannot be extended beyond the function call scope in safe Rust
    /// (E0505). The closure keeps the borrow scope local — a Rust async
    /// + lock standard pattern. See `learned/spec.md` L022 for the
    ///   3 failed attempts that led to this design.
    ///
    /// SAFETY:
    /// - Closure must NOT call `.await` (the page lock is `std::sync::Mutex`,
    ///   not `Send`, cannot cross await boundary).
    /// - Closure must NOT recursively call other `BufferPool` methods
    ///   (deadlock — `BufferPool` acquires other locks).
    pub async fn with_page_data<F, R>(&self, page_id: PageId, f: F) -> Result<R>
    where
        F: FnOnce(&[u8]) -> Result<R>,
    {
        let guard = self.get_page(page_id).await?;
        let data_guard = guard.page_data();
        f(&data_guard)
    }

    async fn evict_one(&self) -> Result<()> {
        let max_attempts = {
            let clock_hand = self.clock_hand.lock().unwrap();
            clock_hand.len() * 2
        };
        let mut attempts = 0;

        while attempts < max_attempts {
            let candidate_id = {
                let mut clock_hand = self.clock_hand.lock().unwrap();
                if clock_hand.is_empty() {
                    return Err(StorageError::BufferPoolFull);
                }
                clock_hand.remove(0)
            };
            attempts += 1;

            // Lock-free lookup on DashMap (per-shard RwLock).
            let frame = match self.pages.get(&candidate_id) {
                Some(entry) => entry.value().clone(),
                None => continue,
            };

            enum EvictChoice {
                Defer,
                RemoveClean,
                Write(Page),
            }

            let choice = {
                let mut frame_guard = frame.lock().unwrap();

                // 引用中与写入在途都不能移出池：在途页的脏标记已被清掉，
                // 但写盘还没返回，按干净页 remove 会丢掉尚未落盘的新内容。
                if frame_guard.ref_count > 0 || frame_guard.write_in_flight {
                    EvictChoice::Defer
                } else if frame_guard.clock_bit {
                    frame_guard.clock_bit = false;
                    EvictChoice::Defer
                } else if frame_guard.dirty {
                    let page = frame_guard.page.clone();
                    frame_guard.write_in_flight = true;
                    frame_guard.dirty = false;
                    EvictChoice::Write(page)
                } else {
                    EvictChoice::RemoveClean
                }
            };

            match choice {
                EvictChoice::Defer => {
                    self.clock_hand.lock().unwrap().push(candidate_id);
                    continue;
                }
                EvictChoice::RemoveClean => {
                    self.pages.remove(&candidate_id);
                    return Ok(());
                }
                EvictChoice::Write(page_copy) => {
                    let handle = spawn_evict_write(
                        Arc::clone(&self.pages),
                        Arc::clone(&self.clock_hand),
                        Arc::clone(&self.storage),
                        candidate_id,
                        page_copy,
                    );
                    let removed = await_evict_write(
                        handle,
                        &self.pages,
                        &self.clock_hand,
                        candidate_id,
                    )
                    .await?;
                    if removed {
                        return Ok(());
                    }
                    continue;
                }
            }
        }

        Err(StorageError::BufferPoolFull)
    }

    /// Flush all dirty pages to storage.
    ///
    /// M31: DashMap iteration holds a per-shard read lock (not a global lock).
    /// We collect dirty pages into a Vec first, drop all DashMap shard locks
    /// (iteration scope ends), then issue async writes without holding any
    /// page lock. This avoids `await_holding_lock` and allows concurrent
    /// `get_page` from other shards.
    pub async fn flush_all(&self) -> Result<()> {
        // Phase 1: collect dirty pages while holding per-shard locks briefly.
        let mut to_write: Vec<(PageId, Page)> = Vec::new();
        for entry in self.pages.iter() {
            if let Some(page) = claim_dirty_for_write(entry.value()) {
                to_write.push((*entry.key(), page));
            }
        }

        self.flush_claimed(to_write).await
    }

    /// change 2026-10-13 T3 (design D4): flush the given pages in the given
    /// order; non-dirty pages are skipped. Same per-page discipline as
    /// `flush_all` — the frame lock is held only to copy the page and clear
    /// the dirty bit, never across the storage write await (M17).
    pub async fn flush_pages(&self, page_ids: &[PageId]) -> Result<()> {
        for &page_id in page_ids {
            let page_copy = self
                .pages
                .get(&page_id)
                .and_then(|entry| claim_dirty_for_write(entry.value()));
            if let Some(page) = page_copy {
                // change 2026-10-24-open-defect-batch-storage-ddl-legacy-evidence
                // Iteration 004 (RDP R1): a failed write must hand the dirty
                // bit back — the page keeps its content pending instead of
                // being treated as already persisted.
                let handle = spawn_flush_write(
                    Arc::clone(&self.pages),
                    Arc::clone(&self.storage),
                    vec![page],
                );
                await_flush_write(handle, &self.pages, &[page_id]).await?;
            }
        }
        Ok(())
    }

    /// change 2026-10-13 T3 (design D4): flush every dirty page except those
    /// in `exclude`. Same two-phase collect-then-write discipline as
    /// `flush_all`.
    pub async fn flush_all_except(
        &self,
        exclude: &std::collections::HashSet<PageId>,
    ) -> Result<()> {
        // Phase 1: collect dirty pages while holding per-shard locks briefly.
        let mut to_write: Vec<(PageId, Page)> = Vec::new();
        for entry in self.pages.iter() {
            if exclude.contains(entry.key()) {
                continue;
            }
            if let Some(page) = claim_dirty_for_write(entry.value()) {
                to_write.push((*entry.key(), page));
            }
        }

        self.flush_claimed(to_write).await
    }

    /// 认领之后按页号升序切出相邻页号差为 1 的最大段。长度大于等于 2 的段
    /// 调用 `write_page_run`，单页仍调用 `write_page`。
    ///
    /// 脏位在认领时已经清掉。尚未发出的段由 `PendingClaims` 守卫在取消或
    /// 提前返回时恢复脏位并清 `write_in_flight`；已发出的段在独立写盘 task
    /// 内按结果收尾。当前段失败时，段内所有页及其后还没尝试的页都会重新
    /// 变脏，更早已经成功的段保持清洁。
    async fn flush_claimed(&self, mut claimed: Vec<(PageId, Page)>) -> Result<()> {
        claimed.sort_by_key(|(page_id, _)| *page_id);
        let mut pending = PendingClaims::new(Arc::clone(&self.pages), claimed);
        while !pending.is_empty() {
            let segment_len = pending.contiguous_prefix_len();
            let segment = pending.take_prefix(segment_len);
            let segment_ids: Vec<PageId> = segment.iter().map(|page| page.id).collect();
            let handle = spawn_flush_write(
                Arc::clone(&self.pages),
                Arc::clone(&self.storage),
                segment,
            );
            await_flush_write(handle, &self.pages, &segment_ids).await?;
        }
        Ok(())
    }

    /// MS18-T01: read-only probe — is any cached page dirty (not yet flushed
    /// to storage)?
    ///
    /// Same DashMap iteration discipline as `flush_all` Phase 1 (per-shard
    /// read lock, no global lock), but it neither clears nor sets the dirty
    /// bit and returns as soon as one dirty frame is seen. Used by the
    /// checkpoint zero-work guard, where "no WAL appends and no dirty pages"
    /// means there is nothing to flush, write or truncate.
    pub fn has_dirty_pages(&self) -> bool {
        self.pages
            .iter()
            .any(|entry| entry.value().lock().unwrap().dirty)
    }

    /// Read only the version header from a data page (M10, M20 closure form)
    ///
    /// Zero-copy: only the 8-byte `VersionHeader` is materialized, the
    /// tuple payload slice is dropped.
    pub async fn read_version_header(&self, row_id: RowId) -> Result<VersionHeader> {
        crate::storage::read_tuple_from_data_page(self, row_id, |vh, _bytes| Ok(vh)).await
    }

    /// Write commit transaction ID to version header (M10, M20 closure form)
    ///
    /// Needs owned `Vec<u8>` for the write path (WAL record, version
    /// chain update), so the closure calls `.to_vec()` inside the page lock.
    pub async fn write_commit_tx_id(&self, row_id: RowId, commit_tx_id: u64) -> Result<()> {
        let (version_header, tuple_bytes) =
            crate::storage::read_tuple_from_data_page(self, row_id, |vh, bytes| {
                Ok((vh, bytes.to_vec()))
            })
            .await?;
        let new_header = version_header.commit(commit_tx_id);
        crate::storage::update_version_header_in_data_page(self, row_id, new_header, &tuple_bytes)
            .await?;
        Ok(())
    }

    /// Traverse version chain to find first visible version (M20, closure-based).
    ///
    /// The closure receives the visible tuple's `&[u8]` (zero-copy) and
    /// must return `Result<R>` so deserialize errors propagate naturally.
    /// The page lock is held only inside the `with_page_data` closure;
    /// each version traversal acquires a fresh lock and releases it
    /// before the next iteration. Invisible versions only read the 8-byte
    /// `VersionHeader` (no payload copy).
    pub async fn find_visible_version<F, R>(
        &self,
        row_id: RowId,
        snapshot: &Snapshot,
        f: F,
    ) -> Result<Option<R>>
    where
        F: FnOnce(&[u8]) -> Result<R>,
    {
        // Internal enum: separates "visible (consume closure)" from
        // "invisible (continue traversal)" without leaking the closure
        // type out of the loop.
        enum VisibilityResult<R> {
            Visible(R),
            /// MS27 T4: the visible slot carries an overflow locator — the
            /// payload is assembled outside the page lock, then the closure
            /// consumes the assembled bytes.
            VisibleOverflow {
                total_len: u32,
                first_page: u32,
            },
            NotVisible(Option<RowId>),
            NotFound,
        }

        let mut f_opt = Some(f);
        let mut current_row_id = Some(row_id);

        // M21: Page-level visibility fast-path.
        // Check the visibility map before entering per-row version chain traversal.
        // If the page is all-invisible for this snapshot, return None immediately.
        //
        // MS69（T1）：`all_visible` 摘要由某个快照扫描时建立（只记录页上全部
        // 版本已提交，不记录快照的 high_water 与活跃集）；不同快照的可见性
        // 可能不同，因此这里不得用 `all_visible` 跳过本快照的逐行/版本链可见性
        // 判断。`set_all_visible` 仍由 DataScan 惰性登记（供 min_create 摘要与
        // all-invisible 快路径消费）。
        if let Some(vis_info) = self.get_visibility(PageId(row_id.page_id as u64)) {
            if vis_info.all_invisible_for(snapshot.high_water()) {
                return Ok(None);
            }
        }

        while let Some(current) = current_row_id {
            let visibility_result: VisibilityResult<R> = self
                .with_page_data(PageId(current.page_id as u64), |data| {
                    let current_page_id = PageId(current.page_id as u64);
                    let slotted = SlottedPageRef::new(data);
                    // MS37 T17: 页头槽数越界 ⇒ 明确错误（取槽**之前**判；否则
                    // 槽目录定位下溢 ⇒ 越界切片 panic ⇒ 进程 abort）。
                    if slotted.slot_count_exceeds_capacity() {
                        return Err(corrupted_data_page_slot_count_error(
                            current_page_id.0,
                            slotted.slot_count(),
                        ));
                    }
                    let (slot, slot_index) = match slotted.get_slot_by_logical_id(current.slot_id) {
                        Some(s) => s,
                        None => return Ok(VisibilityResult::<R>::NotFound),
                    };
                    // MS37 T3: 越界槽 / 过短负载 ⇒ 明确错误（今天短负载 panic）。
                    let slot_data = slotted.get_slot_data_checked(&slot).ok_or_else(|| {
                        corrupted_data_page_slot_error(current_page_id.0, slot_index, &slot)
                    })?;
                    if slot_data.len() < VersionHeader::SIZE {
                        return Err(short_data_page_slot_error(
                            current_page_id.0,
                            slot_index,
                            &slot,
                        ));
                    }
                    let version_header =
                        match VersionHeader::from_bytes(&slot_data[..VersionHeader::SIZE]) {
                            Some(vh) => vh,
                            None => return Ok(VisibilityResult::<R>::NotFound),
                        };
                    let tuple_bytes = &slot_data[VersionHeader::SIZE..];

                    let create_tx = version_header.create_tx_id();
                    let commit_tx = version_header.commit_tx_id();
                    let visible = snapshot.is_visible(create_tx, commit_tx)
                        || snapshot.is_visible_self(create_tx, commit_tx);

                    if visible {
                        // MS27 T4: overflow slots exit the page lock with
                        // their locator; the closure is consumed after the
                        // payload is assembled (below).
                        if overflow::is_overflow_ref(tuple_bytes) {
                            let (total_len, first_page) = overflow::decode_locator(tuple_bytes)
                                .ok_or_else(|| {
                                    StorageError::Io(std::io::Error::new(
                                        std::io::ErrorKind::InvalidData,
                                        "malformed overflow locator",
                                    ))
                                })?;
                            return Ok(VisibilityResult::VisibleOverflow {
                                total_len,
                                first_page,
                            });
                        }
                        // f_opt.take() consumes f exactly once across all iterations.
                        // f returns Result<R> so deserialize errors propagate via `?`.
                        let f = f_opt.take().expect("closure should be available");
                        let result = f(tuple_bytes)?;
                        Ok(VisibilityResult::Visible(result))
                    } else {
                        Ok(VisibilityResult::NotVisible(version_header.next_version()))
                    }
                })
                .await?;

            match visibility_result {
                VisibilityResult::Visible(result) => return Ok(Some(result)),
                VisibilityResult::VisibleOverflow {
                    total_len,
                    first_page,
                } => {
                    let bytes = overflow::read_overflow_chain(self, first_page, total_len).await?;
                    let f = f_opt.take().expect("closure should be available");
                    return Ok(Some(f(&bytes)?));
                }
                VisibilityResult::NotVisible(next) => current_row_id = next,
                VisibilityResult::NotFound => return Ok(None),
            }
        }

        // All versions invisible
        Ok(None)
    }

    pub async fn free_page(&self, page_id: PageId) -> Result<()> {
        // M31: DashMap atomic remove (per-shard lock, not global).
        self.pages.remove(&page_id);
        {
            let mut hand = self.clock_hand.lock().unwrap();
            hand.retain(|id| *id != page_id);
        }
        self.storage.free_page(page_id).await
    }

    /// MS35（`free-page-lifecycle` R3）：释放操作的完成标记——本次释放的
    /// 锚点写已经发出。释放点必须在锚点写发出**之后**调用它：释放的页在
    /// 此之前不得进入可分配集合。
    pub fn complete_free_release(&self, pages: &[PageId], anchors: &[PageId]) {
        self.storage.complete_free_release(pages, anchors);
    }

    /// Get the current visibility info for a page. Returns None if no entry exists
    /// (meaning: no optimization hint available — fall back to per-row checks).
    pub fn get_visibility(&self, page_id: PageId) -> Option<PageVisibilityInfo> {
        self.vis_map.get(&page_id).map(|r| *r)
    }

    /// Mark a page as all-visible (all rows committed).
    /// Called lazily by scan paths when they discover every row is committed.
    pub fn set_all_visible(&self, page_id: PageId) {
        self.vis_map
            .entry(page_id)
            .and_modify(|info| info.all_visible = true)
            .or_insert(PageVisibilityInfo {
                all_visible: true,
                min_create_tx_id: u64::MAX,
            });
    }

    /// Clear the all_visible flag for a page.
    /// Called by INSERT/DELETE/UPDATE/COMMIT paths.
    ///
    /// The first-build records the [`MIN_CREATE_UNKNOWN`]
    /// sentinel instead of `Default`'s `0`: the write path always follows with
    /// `update_visibility_on_insert`, whose `min()` merge must see UNKNOWN —
    /// not 0 — or the real writer id would be pinned to 0 forever and the
    /// all-invisible fast path could never fire (MS17-T02 close-out).
    pub fn clear_all_visible(&self, page_id: PageId) {
        self.vis_map
            .entry(page_id)
            .and_modify(|info| info.all_visible = false)
            .or_insert(PageVisibilityInfo {
                min_create_tx_id: MIN_CREATE_UNKNOWN,
                all_visible: false,
            });
    }

    /// Update visibility info after a new row is inserted on this page.
    /// Update min_create_tx_id and clear all_visible (new row is uncommitted).
    pub fn update_visibility_on_insert(&self, page_id: PageId, create_tx_id: u64) {
        self.vis_map
            .entry(page_id)
            .and_modify(|info| {
                info.min_create_tx_id = info.min_create_tx_id.min(create_tx_id);
                info.all_visible = false;
            })
            .or_insert(PageVisibilityInfo {
                min_create_tx_id: create_tx_id,
                all_visible: false,
            });
    }

    /// Check if all rows on a page are visible to the given snapshot.
    ///
    /// Returns true if every slot satisfies three conditions:
    /// 1. Committed (commit_tx_id is Some and not a delete sentinel)
    /// 2. Created not after the snapshot's visibility high-water mark
    ///    (create_tx_id <= snapshot.high_water())
    /// 3. Not from an active transaction at snapshot time
    ///
    /// Used by DataScan to lazily set `all_visible` after scanning a page.
    pub async fn check_page_all_visible(&self, page_id: PageId, snapshot: &Snapshot) -> bool {
        self.with_page_data(page_id, |data| -> Result<bool> {
            let slotted = SlottedPageRef::new(data);
            // MS37 T17: 页头槽数越界 ⇒ 降级为安全值（非「全可见」）⇒ 走慢
            // 路径，错误由随后的实际取行处抛出（布尔辅助自身不报页损坏）。
            if slotted.slot_count_exceeds_capacity() {
                return Ok(false);
            }
            for i in 0..slotted.slot_count() {
                let slot = match slotted.get_slot(i) {
                    Some(s) => s,
                    None => continue,
                };
                // MS37 T3: 越界槽 ⇒ 安全值（非「全可见」）⇒ 走慢路径，
                // 错误由随后的实际取行处抛出（布尔辅助自身不报页损坏）。
                let slot_data = match slotted.get_slot_data_checked(&slot) {
                    Some(d) => d,
                    None => return Ok(false),
                };
                if slot_data.len() < VersionHeader::SIZE {
                    return Ok(false);
                }
                let vh = match VersionHeader::from_bytes(&slot_data[..VersionHeader::SIZE]) {
                    Some(v) => v,
                    None => return Ok(false),
                };
                // Condition 1: must be committed (not uncommitted, not deleted)
                if vh.commit_tx_id().is_none() || vh.is_deleted() {
                    return Ok(false);
                }
                // Condition 2: created not after the snapshot's visibility
                // high-water mark (mirrors `is_visible` rule 2; under
                // `Snapshot::new` the mark equals the reader's own id and
                // self-created rows fail condition 1 first, so RR behavior
                // is unchanged)
                if vh.create_tx_id() > snapshot.high_water() {
                    return Ok(false);
                }
                // Condition 3: not from an active transaction
                if snapshot.contains_active_tx(vh.create_tx_id()) {
                    return Ok(false);
                }
            }
            Ok(true)
        })
        .await
        .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::FileStorage;
    use async_trait::async_trait;
    use std::collections::{HashMap, VecDeque};
    use std::future::Future;
    use std::sync::Mutex;
    use tempfile::tempdir;

    /// 写盘进入后停住，放行时返回 `Io` 且不改已持久化的字节。
    /// 只存在于本模块的测试里，用来卡住「清脏之后、写盘返回之前」。
    struct GatedWriteStorage {
        persisted: Mutex<HashMap<PageId, Page>>,
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    }

    #[async_trait]
    impl AsyncStorage for GatedWriteStorage {
        async fn read_page(&self, page_id: PageId) -> Result<Page> {
            Ok(self
                .persisted
                .lock()
                .unwrap()
                .get(&page_id)
                .cloned()
                .unwrap_or_else(|| Page::new(page_id)))
        }

        async fn write_page(&self, _page_id: PageId, _page: &Page) -> Result<()> {
            if let Some(tx) = self.entered.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let release = self.release.lock().unwrap().take();
            if let Some(rx) = release {
                let _ = rx.await;
            }
            Err(StorageError::Io(std::io::Error::other(
                "injected write failure",
            )))
        }

        async fn allocate_page(&self) -> Result<PageId> {
            Ok(PageId(0))
        }

        async fn free_page(&self, _page_id: PageId) -> Result<()> {
            Ok(())
        }

        async fn sync(&self) -> Result<()> {
            Ok(())
        }

        fn page_count(&self) -> u64 {
            self.persisted.lock().unwrap().len() as u64
        }
    }

    fn setup() -> (BufferPool, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let storage = Arc::new(FileStorage::open(&dir.path().join("vis-test.db")).unwrap());
        let pool = BufferPool::new(10, storage).unwrap();
        (pool, dir)
    }

    /// MS17-T02 T5 (MAX poison): `set_all_visible` on an entry-less page
    /// first-builds `{u64::MAX, true}`; a later write clears `all_visible`
    /// without touching `min_create_tx_id`. The stale `{UNKNOWN, false}` entry
    /// must fall back to per-row checks, not report the whole page invisible.
    #[test]
    fn cleared_page_after_set_all_visible_never_reports_all_invisible() {
        let (pool, _dir) = setup();
        let page = PageId(0);
        pool.set_all_visible(page);
        pool.clear_all_visible(page);
        let info = pool.get_visibility(page).expect("summary entry exists");
        assert!(
            !info.all_invisible_for(0),
            "stale UNKNOWN min_create must fall back to per-row checks"
        );
    }

    /// MS17-T02 T5 (0 poison): the write path builds the summary entry via
    /// `clear_all_visible` before `update_visibility_on_insert` — the
    /// first-build must use the UNKNOWN sentinel so the subsequent min() merge
    /// records the real writer id instead of pinning 0 forever.
    #[test]
    fn insert_after_first_build_records_real_min_create() {
        let (pool, _dir) = setup();
        let page = PageId(0);
        pool.clear_all_visible(page);
        pool.update_visibility_on_insert(page, 7);
        let info = pool.get_visibility(page).expect("summary entry exists");
        assert_eq!(info.min_create_tx_id, 7, "real writer id must be recorded");
        assert!(!info.all_visible);
        // Merged real value keeps strict-greater semantics (S1 scenario THEN).
        assert!(info.all_invisible_for(6));
        assert!(!info.all_invisible_for(7));
    }

    /// 刷盘已取走页内容、写盘尚未返回时，再取另一页迫使驱逐。
    /// 写盘失败后原页仍在池内，字节仍是这次要写的新内容，错误上抛。
    #[tokio::test]
    async fn failed_flush_then_evict_keeps_the_new_bytes() {
        const OLD: u8 = 0x11;
        const NEW: u8 = 0xAB;
        let resident = PageId(1);
        let intruder = PageId(2);

        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let mut old = Page::new(resident);
        old.data.fill(OLD);
        let storage = Arc::new(GatedWriteStorage {
            persisted: Mutex::new(HashMap::from([(resident, old)])),
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(Some(release_rx)),
        });
        let pool = Arc::new(BufferPool::new(1, storage.clone() as Arc<dyn AsyncStorage>).unwrap());

        {
            let guard = pool.get_page(resident).await.unwrap();
            guard.modify_page(|page| page.data.fill(NEW));
        }

        let flushing = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.flush_all().await })
        };
        entered_rx.await.expect("write_page entered");

        // 迫使驱逐。变更前这一步会把已清脏的页移出池；变更后在途页留在池内，
        // 这一步可能因池满失败。断言不看这一步的结果。
        let _ = pool.get_page(intruder).await;

        let _ = release_tx.send(());
        let flush_result = flushing.await.unwrap();
        assert!(
            flush_result.is_err(),
            "flush_all must surface the write error"
        );

        let guard = pool.get_page(resident).await.unwrap();
        assert!(
            guard.page_data().iter().all(|byte| *byte == NEW),
            "after the failed write the pool must still hold the new bytes"
        );
        let persisted = storage.persisted.lock().unwrap();
        let on_storage = persisted.get(&resident).expect("seeded page");
        assert!(
            on_storage.data.iter().all(|byte| *byte == OLD),
            "the injected write must not update storage"
        );
    }

    /// 默认实现在段内第二页失败：不覆盖 `write_page_run`，第一次 `write_page`
    /// 成功，第二次返回 `Io` 且不更新该页。
    struct PrefixThenFail {
        calls: Mutex<usize>,
        persisted: Mutex<HashMap<PageId, Page>>,
    }

    #[async_trait]
    impl AsyncStorage for PrefixThenFail {
        async fn read_page(&self, page_id: PageId) -> Result<Page> {
            Ok(self
                .persisted
                .lock()
                .unwrap()
                .get(&page_id)
                .cloned()
                .unwrap_or_else(|| Page::new(page_id)))
        }

        async fn write_page(&self, page_id: PageId, page: &Page) -> Result<()> {
            let call = {
                let mut calls = self.calls.lock().unwrap();
                *calls += 1;
                *calls
            };
            if call == 1 {
                self.persisted.lock().unwrap().insert(page_id, page.clone());
                Ok(())
            } else {
                Err(StorageError::Io(std::io::Error::other(
                    "injected write failure",
                )))
            }
        }

        async fn allocate_page(&self) -> Result<PageId> {
            Ok(PageId(0))
        }

        async fn free_page(&self, _page_id: PageId) -> Result<()> {
            Ok(())
        }

        async fn sync(&self) -> Result<()> {
            Ok(())
        }

        fn page_count(&self) -> u64 {
            self.persisted.lock().unwrap().len() as u64
        }
    }

    /// 覆盖 `write_page_run`：第一次成功并记下页号，第二次返回 `Io` 且不记下。
    struct RunThenFail {
        run_calls: Mutex<usize>,
        recorded: Mutex<Vec<PageId>>,
        write_page_ids: Mutex<Vec<PageId>>,
    }

    #[async_trait]
    impl AsyncStorage for RunThenFail {
        async fn read_page(&self, page_id: PageId) -> Result<Page> {
            Ok(Page::new(page_id))
        }

        async fn write_page(&self, page_id: PageId, _page: &Page) -> Result<()> {
            self.write_page_ids.lock().unwrap().push(page_id);
            Ok(())
        }

        async fn write_page_run(&self, pages: Vec<Page>) -> Result<()> {
            let call = {
                let mut calls = self.run_calls.lock().unwrap();
                *calls += 1;
                *calls
            };
            if call == 1 {
                self.recorded
                    .lock()
                    .unwrap()
                    .extend(pages.iter().map(|page| page.id));
                Ok(())
            } else {
                Err(StorageError::Io(std::io::Error::other(
                    "injected run failure",
                )))
            }
        }

        async fn allocate_page(&self) -> Result<PageId> {
            Ok(PageId(0))
        }

        async fn free_page(&self, _page_id: PageId) -> Result<()> {
            Ok(())
        }

        async fn sync(&self) -> Result<()> {
            Ok(())
        }

        fn page_count(&self) -> u64 {
            0
        }
    }

    fn frame_state(pool: &BufferPool, id: u64) -> (bool, bool) {
        let frame = pool
            .pages
            .get(&PageId(id))
            .expect("page stays in the pool");
        let guard = frame.value().lock().unwrap();
        (guard.dirty, guard.write_in_flight)
    }

    /// 当前段失败时，该段每一页和尚未尝试的页重新为脏；更早成功的段保持清洁。
    #[tokio::test]
    async fn failed_run_restores_every_page_in_the_run() {
        let storage = Arc::new(PrefixThenFail {
            calls: Mutex::new(0),
            persisted: Mutex::new(HashMap::new()),
        });
        let pool = BufferPool::new(8, storage.clone() as Arc<dyn AsyncStorage>).unwrap();
        for id in 0..3u64 {
            let guard = pool.get_page(PageId(id)).await.unwrap();
            guard.mark_dirty();
        }
        let flush_result = pool.flush_all().await;
        assert!(flush_result.is_err(), "the second page write must fail the flush");
        for id in 0..3u64 {
            assert_eq!(
                frame_state(&pool, id),
                (true, false),
                "page {id} must be dirty and not in flight"
            );
        }
        let persisted = storage.persisted.lock().unwrap();
        assert!(persisted.contains_key(&PageId(0)));
        assert!(
            !persisted.contains_key(&PageId(1)),
            "the failing write_page must not update that page"
        );
        drop(persisted);

        let storage = Arc::new(RunThenFail {
            run_calls: Mutex::new(0),
            recorded: Mutex::new(Vec::new()),
            write_page_ids: Mutex::new(Vec::new()),
        });
        let pool = BufferPool::new(8, storage.clone() as Arc<dyn AsyncStorage>).unwrap();
        for id in [0u64, 1, 3, 4, 6] {
            let guard = pool.get_page(PageId(id)).await.unwrap();
            guard.mark_dirty();
        }
        let flush_result = pool.flush_all().await;
        assert!(flush_result.is_err(), "the second run must fail the flush");
        for id in [0u64, 1] {
            assert_eq!(
                frame_state(&pool, id),
                (false, false),
                "page {id} was in the run that succeeded"
            );
        }
        for id in [3u64, 4, 6] {
            assert_eq!(
                frame_state(&pool, id),
                (true, false),
                "page {id} must be dirty and not in flight"
            );
        }
        assert_eq!(
            storage.recorded.lock().unwrap().as_slice(),
            &[PageId(0), PageId(1)]
        );
        assert!(
            !storage.write_page_ids.lock().unwrap().contains(&PageId(6)),
            "page 6 must not be written after the previous run failed"
        );
    }

    /// 取消测试用可控存储：`write_page`/`write_page_run` 共用调用序号，
    /// 按 `outcomes` 队列返还成功或失败（耗尽后默认成功）；`gate_call`
    /// 指定的第 N 次调用先发 entered 再等 release 放行。成功才记录字节。
    struct ControlledWriteStorage {
        persisted: Mutex<HashMap<PageId, Page>>,
        write_calls: Mutex<Vec<PageId>>,
        run_calls: Mutex<Vec<Vec<PageId>>>,
        next_call: Mutex<usize>,
        gate_call: Option<usize>,
        outcomes: Mutex<VecDeque<bool>>,
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    }

    impl ControlledWriteStorage {
        fn new(gate_call: Option<usize>, outcomes: &[bool]) -> Arc<Self> {
            Arc::new(Self {
                persisted: Mutex::new(HashMap::new()),
                write_calls: Mutex::new(Vec::new()),
                run_calls: Mutex::new(Vec::new()),
                next_call: Mutex::new(0),
                gate_call,
                outcomes: Mutex::new(outcomes.iter().copied().collect()),
                entered: Mutex::new(None),
                release: Mutex::new(None),
            })
        }

        fn arm_gate(
            &self,
        ) -> (
            tokio::sync::oneshot::Receiver<()>,
            tokio::sync::oneshot::Sender<()>,
        ) {
            let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
            let (release_tx, release_rx) = tokio::sync::oneshot::channel();
            *self.entered.lock().unwrap() = Some(entered_tx);
            *self.release.lock().unwrap() = Some(release_rx);
            (entered_rx, release_tx)
        }

        fn begin_call(&self) -> (bool, bool) {
            let call = {
                let mut next = self.next_call.lock().unwrap();
                *next += 1;
                *next
            };
            let succeed = self.outcomes.lock().unwrap().pop_front().unwrap_or(true);
            (succeed, self.gate_call == Some(call))
        }

        async fn wait_gate(&self, gated: bool) {
            if !gated {
                return;
            }
            let entered = self.entered.lock().unwrap().take();
            if let Some(tx) = entered {
                let _ = tx.send(());
            }
            let release = self.release.lock().unwrap().take();
            if let Some(rx) = release {
                let _ = rx.await;
            }
        }
    }

    #[async_trait]
    impl AsyncStorage for ControlledWriteStorage {
        async fn read_page(&self, page_id: PageId) -> Result<Page> {
            Ok(self
                .persisted
                .lock()
                .unwrap()
                .get(&page_id)
                .cloned()
                .unwrap_or_else(|| Page::new(page_id)))
        }

        async fn write_page(&self, page_id: PageId, page: &Page) -> Result<()> {
            self.write_calls.lock().unwrap().push(page_id);
            let (succeed, gated) = self.begin_call();
            self.wait_gate(gated).await;
            if succeed {
                self.persisted
                    .lock()
                    .unwrap()
                    .insert(page_id, page.clone());
                Ok(())
            } else {
                Err(StorageError::Io(std::io::Error::other(
                    "injected write failure",
                )))
            }
        }

        async fn write_page_run(&self, pages: Vec<Page>) -> Result<()> {
            let ids: Vec<PageId> = pages.iter().map(|page| page.id).collect();
            self.run_calls.lock().unwrap().push(ids);
            let (succeed, gated) = self.begin_call();
            self.wait_gate(gated).await;
            if succeed {
                let mut persisted = self.persisted.lock().unwrap();
                for page in pages {
                    persisted.insert(page.id, page);
                }
                Ok(())
            } else {
                Err(StorageError::Io(std::io::Error::other(
                    "injected run failure",
                )))
            }
        }

        async fn allocate_page(&self) -> Result<PageId> {
            Ok(PageId(0))
        }

        async fn free_page(&self, _page_id: PageId) -> Result<()> {
            Ok(())
        }

        async fn sync(&self) -> Result<()> {
            Ok(())
        }

        fn page_count(&self) -> u64 {
            self.persisted.lock().unwrap().len() as u64
        }
    }

    fn controlled_storage(
        gate_call: Option<usize>,
        outcomes: &[bool],
    ) -> (
        Arc<ControlledWriteStorage>,
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let storage = ControlledWriteStorage::new(gate_call, outcomes);
        let (entered_rx, release_tx) = storage.arm_gate();
        (storage, entered_rx, release_tx)
    }

    async fn dirty_page_with_byte(pool: &BufferPool, id: u64, byte: u8) {
        let guard = pool.get_page(PageId(id)).await.unwrap();
        guard.modify_page(|page| page.data.fill(byte));
    }

    async fn yield_background_finalize() {
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
    }

    fn persisted_has(storage: &ControlledWriteStorage, id: u64, byte: u8) -> bool {
        let persisted = storage.persisted.lock().unwrap();
        match persisted.get(&PageId(id)) {
            Some(page) => page.data.iter().all(|value| *value == byte),
            None => false,
        }
    }

    #[tokio::test]
    async fn flush_all_cancel_during_inflight_write_restores_dirty_and_rewrites_latest() {
        // 成功分支：在途期间再改脏，旧写成功只落旧副本，后续 flush 写出最新字节。
        let (storage, entered_rx, release_tx) = controlled_storage(Some(1), &[true]);
        let pool = Arc::new(
            BufferPool::new(8, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        dirty_page_with_byte(&pool, 1, 0x11).await;

        let flushing = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.flush_all().await })
        };
        entered_rx.await.expect("write_page entered");
        assert_eq!(frame_state(&pool, 1), (false, true));
        assert!(pool.pages.contains_key(&PageId(1)));

        pool.flush_all().await.unwrap();
        assert_eq!(
            storage.write_calls.lock().unwrap().len(),
            1,
            "in-flight page must not be written concurrently"
        );

        let guard = pool.get_page(PageId(1)).await.unwrap();
        guard.modify_page(|page| page.data.fill(0x22));
        drop(guard);
        assert_eq!(frame_state(&pool, 1), (true, true));

        flushing.abort();
        assert!(
            flushing.await.unwrap_err().is_cancelled(),
            "flush future must be cancelled"
        );
        assert_eq!(
            frame_state(&pool, 1),
            (true, true),
            "cancellation must leave the in-flight write ownership intact"
        );

        let _ = release_tx.send(());
        yield_background_finalize().await;
        assert_eq!(
            frame_state(&pool, 1),
            (true, false),
            "completed success clears in-flight and keeps the page dirty when re-dirtied"
        );
        assert!(
            persisted_has(&storage, 1, 0x11),
            "the in-flight write persists the claimed copy"
        );

        pool.flush_all().await.unwrap();
        assert!(persisted_has(&storage, 1, 0x22));
        assert_eq!(frame_state(&pool, 1), (false, false));
        assert_eq!(storage.write_calls.lock().unwrap().len(), 2);

        // 失败分支：放行失败后页恢复脏位并清在途，后续 flush 写出最新字节。
        let (storage, entered_rx, release_tx) = controlled_storage(Some(1), &[false]);
        let pool = Arc::new(
            BufferPool::new(8, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        dirty_page_with_byte(&pool, 2, 0x33).await;
        let flushing = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.flush_all().await })
        };
        entered_rx.await.expect("write_page entered");
        flushing.abort();
        assert!(flushing.await.unwrap_err().is_cancelled());

        let _ = release_tx.send(());
        yield_background_finalize().await;
        assert_eq!(
            frame_state(&pool, 2),
            (true, false),
            "failed in-flight write restores dirty and clears in-flight"
        );
        assert!(pool.pages.contains_key(&PageId(2)));
        assert!(!storage.persisted.lock().unwrap().contains_key(&PageId(2)));

        pool.flush_all().await.unwrap();
        assert!(persisted_has(&storage, 2, 0x33));
        assert_eq!(frame_state(&pool, 2), (false, false));
    }

    #[tokio::test]
    async fn flush_pages_cancel_restores_unwritten_and_inflight_pages() {
        // 成功前缀页 0 保持清洁；页 1 在途被取消；页 2 尚未发出。
        let (storage, entered_rx, release_tx) = controlled_storage(Some(2), &[true, true]);
        let pool = Arc::new(
            BufferPool::new(8, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        for (id, byte) in [(0u64, 0x40u8), (1, 0x41), (2, 0x42)] {
            dirty_page_with_byte(&pool, id, byte).await;
        }

        let flushing = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move {
                pool.flush_pages(&[PageId(0), PageId(1), PageId(2)]).await
            })
        };
        entered_rx.await.expect("page 1 write entered");
        assert_eq!(
            frame_state(&pool, 0),
            (false, false),
            "successful prefix page stays clean"
        );
        assert!(persisted_has(&storage, 0, 0x40));
        assert_eq!(frame_state(&pool, 1), (false, true));
        assert_eq!(
            frame_state(&pool, 2),
            (true, false),
            "unwritten page stays dirty and not in flight"
        );
        assert_eq!(
            storage.write_calls.lock().unwrap().as_slice(),
            &[PageId(0), PageId(1)],
            "page 2 must not be issued while page 1 is in flight"
        );

        flushing.abort();
        assert!(flushing.await.unwrap_err().is_cancelled());
        let _ = release_tx.send(());
        yield_background_finalize().await;
        assert_eq!(
            frame_state(&pool, 1),
            (false, false),
            "cancelled in-flight page completes clean after success"
        );
        assert!(persisted_has(&storage, 1, 0x41));
        assert_eq!(frame_state(&pool, 2), (true, false));
        assert!(!storage.persisted.lock().unwrap().contains_key(&PageId(2)));

        pool.flush_pages(&[PageId(0), PageId(1), PageId(2)])
            .await
            .unwrap();
        assert!(persisted_has(&storage, 2, 0x42));
        assert_eq!(frame_state(&pool, 2), (false, false));
        assert_eq!(
            storage.write_calls.lock().unwrap().as_slice(),
            &[PageId(0), PageId(1), PageId(2)]
        );

        // 失败分支：页 1 在途写失败恢复脏位，页 2 未写出且保持脏。
        let (storage, entered_rx, release_tx) = controlled_storage(Some(1), &[false]);
        let pool = Arc::new(
            BufferPool::new(8, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        dirty_page_with_byte(&pool, 1, 0x51).await;
        dirty_page_with_byte(&pool, 2, 0x52).await;
        let flushing = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.flush_pages(&[PageId(1), PageId(2)]).await })
        };
        entered_rx.await.expect("write_page entered");
        flushing.abort();
        assert!(flushing.await.unwrap_err().is_cancelled());
        let _ = release_tx.send(());
        yield_background_finalize().await;
        assert_eq!(frame_state(&pool, 1), (true, false));
        assert_eq!(frame_state(&pool, 2), (true, false));
        assert!(!storage.persisted.lock().unwrap().contains_key(&PageId(1)));
        assert!(!storage.persisted.lock().unwrap().contains_key(&PageId(2)));

        pool.flush_pages(&[PageId(1), PageId(2)])
            .await
            .unwrap();
        assert!(persisted_has(&storage, 1, 0x51));
        assert!(persisted_has(&storage, 2, 0x52));
        assert_eq!(frame_state(&pool, 1), (false, false));
        assert_eq!(frame_state(&pool, 2), (false, false));

        // 无取消时成功前缀与后续页都保持清洁。
        let storage = ControlledWriteStorage::new(None, &[]);
        let pool = Arc::new(
            BufferPool::new(8, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        dirty_page_with_byte(&pool, 1, 0x61).await;
        dirty_page_with_byte(&pool, 2, 0x62).await;
        pool.flush_pages(&[PageId(1), PageId(2)]).await.unwrap();
        assert!(persisted_has(&storage, 1, 0x61));
        assert!(persisted_has(&storage, 2, 0x62));
        assert_eq!(frame_state(&pool, 1), (false, false));
        assert_eq!(frame_state(&pool, 2), (false, false));
    }

    #[tokio::test]
    async fn flush_all_except_run_cancel_restores_claimed_run_pages() {
        let exclude = std::collections::HashSet::from([PageId(9)]);

        // 取消后阻塞 run 失败：已完成段清洁，失败段与未发出页恢复脏。
        let (storage, entered_rx, release_tx) = controlled_storage(Some(2), &[true, false]);
        let pool = Arc::new(
            BufferPool::new(16, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        for (id, byte) in [
            (0u64, 0x10u8),
            (1, 0x11),
            (3, 0x13),
            (4, 0x14),
            (6, 0x16),
            (9, 0x19),
        ] {
            dirty_page_with_byte(&pool, id, byte).await;
        }
        let flushing = {
            let pool = Arc::clone(&pool);
            let exclude = exclude.clone();
            tokio::spawn(async move { pool.flush_all_except(&exclude).await })
        };
        entered_rx.await.expect("second run write entered");
        assert_eq!(frame_state(&pool, 0), (false, false));
        assert_eq!(frame_state(&pool, 1), (false, false));
        assert!(persisted_has(&storage, 0, 0x10));
        assert!(persisted_has(&storage, 1, 0x11));
        assert_eq!(frame_state(&pool, 3), (false, true));
        assert_eq!(frame_state(&pool, 4), (false, true));
        assert_eq!(frame_state(&pool, 9), (true, false));

        flushing.abort();
        assert!(flushing.await.unwrap_err().is_cancelled());
        assert_eq!(
            frame_state(&pool, 6),
            (true, false),
            "claimed-but-unsent page is restored by the drop guard"
        );
        assert!(storage.write_calls.lock().unwrap().is_empty());
        assert_eq!(
            storage.run_calls.lock().unwrap().as_slice(),
            &[vec![PageId(0), PageId(1)], vec![PageId(3), PageId(4)]]
        );
        assert_eq!(frame_state(&pool, 3), (false, true));
        assert_eq!(frame_state(&pool, 4), (false, true));

        let _ = release_tx.send(());
        yield_background_finalize().await;
        assert_eq!(frame_state(&pool, 3), (true, false));
        assert_eq!(frame_state(&pool, 4), (true, false));
        assert!(!storage.persisted.lock().unwrap().contains_key(&PageId(3)));
        assert!(!storage.persisted.lock().unwrap().contains_key(&PageId(4)));

        pool.flush_all_except(&exclude).await.unwrap();
        for (id, byte) in [(0u64, 0x10u8), (1, 0x11), (3, 0x13), (4, 0x14), (6, 0x16)] {
            assert!(persisted_has(&storage, id, byte));
            assert_eq!(frame_state(&pool, id), (false, false));
        }
        assert_eq!(frame_state(&pool, 9), (true, false));
        assert!(!storage.persisted.lock().unwrap().contains_key(&PageId(9)));
        pool.flush_all().await.unwrap();
        assert!(persisted_has(&storage, 9, 0x19));
        assert_eq!(frame_state(&pool, 9), (false, false));

        // 取消后阻塞 run 成功：在途段清洁，未发出页恢复脏并在下一次 flush 写出。
        let (storage, entered_rx, release_tx) = controlled_storage(Some(2), &[true, true]);
        let pool = Arc::new(
            BufferPool::new(16, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        for (id, byte) in [
            (0u64, 0x20u8),
            (1, 0x21),
            (3, 0x23),
            (4, 0x24),
            (6, 0x26),
            (9, 0x29),
        ] {
            dirty_page_with_byte(&pool, id, byte).await;
        }
        let flushing = {
            let pool = Arc::clone(&pool);
            let exclude = exclude.clone();
            tokio::spawn(async move { pool.flush_all_except(&exclude).await })
        };
        entered_rx.await.expect("second run write entered");
        flushing.abort();
        assert!(flushing.await.unwrap_err().is_cancelled());
        assert_eq!(frame_state(&pool, 6), (true, false));
        assert!(storage.write_calls.lock().unwrap().is_empty());

        let _ = release_tx.send(());
        yield_background_finalize().await;
        assert_eq!(frame_state(&pool, 3), (false, false));
        assert_eq!(frame_state(&pool, 4), (false, false));
        assert!(persisted_has(&storage, 3, 0x23));
        assert!(persisted_has(&storage, 4, 0x24));
        assert_eq!(frame_state(&pool, 6), (true, false));

        pool.flush_all_except(&exclude).await.unwrap();
        for (id, byte) in [(0u64, 0x20u8), (1, 0x21), (3, 0x23), (4, 0x24), (6, 0x26)] {
            assert!(persisted_has(&storage, id, byte));
            assert_eq!(frame_state(&pool, id), (false, false));
        }
        assert_eq!(frame_state(&pool, 9), (true, false));
        pool.flush_all().await.unwrap();
        assert!(persisted_has(&storage, 9, 0x29));
        assert_eq!(frame_state(&pool, 9), (false, false));
    }

    #[tokio::test]
    async fn evict_one_cancel_requeues_candidate_and_releases_clock() {
        // 取消后放行成功：候选干净完成驱逐并移出池，clock 不再持有。
        let (storage, entered_rx, release_tx) = controlled_storage(Some(1), &[true]);
        let pool = Arc::new(
            BufferPool::new(1, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        dirty_page_with_byte(&pool, 1, 0xA1).await;
        let evicting = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.evict_one().await })
        };
        entered_rx.await.expect("evict write entered");
        {
            let mut free = std::pin::pin!(pool.free_page(PageId(99)));
            let waker = std::task::Waker::noop();
            let mut cx = std::task::Context::from_waker(waker);
            assert!(
                matches!(
                    free.as_mut().poll(&mut cx),
                    std::task::Poll::Ready(Ok(()))
                ),
                "clock_hand must not be held across await (free_page must progress)"
            );
        }
        assert!(pool.pages.contains_key(&PageId(1)));
        assert_eq!(frame_state(&pool, 1), (false, true));

        evicting.abort();
        assert!(evicting.await.unwrap_err().is_cancelled());
        let _ = release_tx.send(());
        yield_background_finalize().await;
        assert!(!pool.pages.contains_key(&PageId(1)));
        assert!(persisted_has(&storage, 1, 0xA1));

        // 取消后放行成功但期间再改脏：页留在池内回 clock，下一次驱逐写出最新字节。
        let (storage, entered_rx, release_tx) = controlled_storage(Some(1), &[true]);
        let pool = Arc::new(
            BufferPool::new(1, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        dirty_page_with_byte(&pool, 1, 0xB1).await;
        let evicting = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.evict_one().await })
        };
        entered_rx.await.expect("evict write entered");
        let guard = pool.get_page(PageId(1)).await.unwrap();
        guard.modify_page(|page| page.data.fill(0xB2));
        drop(guard);
        assert_eq!(frame_state(&pool, 1), (true, true));
        evicting.abort();
        assert!(evicting.await.unwrap_err().is_cancelled());
        let _ = release_tx.send(());
        yield_background_finalize().await;
        assert_eq!(frame_state(&pool, 1), (true, false));
        assert!(pool.pages.contains_key(&PageId(1)));
        assert!(persisted_has(&storage, 1, 0xB1));

        pool.evict_one().await.unwrap();
        assert!(!pool.pages.contains_key(&PageId(1)));
        assert!(persisted_has(&storage, 1, 0xB2));

        // 非取消失败：错误上浮，候选恢复脏并回到 clock，下一次驱逐成功。
        let storage = ControlledWriteStorage::new(None, &[false]);
        let pool = Arc::new(
            BufferPool::new(1, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        dirty_page_with_byte(&pool, 1, 0xC1).await;
        assert!(pool.evict_one().await.is_err());
        assert!(pool.pages.contains_key(&PageId(1)));
        assert_eq!(frame_state(&pool, 1), (true, false));
        pool.evict_one().await.unwrap();
        assert!(!pool.pages.contains_key(&PageId(1)));
        assert!(persisted_has(&storage, 1, 0xC1));

        // 取消后放行失败：候选恢复脏并回 clock，后续驱逐成功。
        let (storage, entered_rx, release_tx) = controlled_storage(Some(1), &[false]);
        let pool = Arc::new(
            BufferPool::new(1, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        dirty_page_with_byte(&pool, 1, 0xD1).await;
        let evicting = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.evict_one().await })
        };
        entered_rx.await.expect("evict write entered");
        evicting.abort();
        assert!(evicting.await.unwrap_err().is_cancelled());
        let _ = release_tx.send(());
        yield_background_finalize().await;
        assert_eq!(frame_state(&pool, 1), (true, false));
        assert!(pool.pages.contains_key(&PageId(1)));
        assert!(!storage.persisted.lock().unwrap().contains_key(&PageId(1)));
        pool.evict_one().await.unwrap();
        assert!(!pool.pages.contains_key(&PageId(1)));
        assert!(persisted_has(&storage, 1, 0xD1));
    }

    #[tokio::test]
    async fn redirty_during_inflight_write_blocks_concurrent_write_and_preserves_latest() {
        let (storage, entered_rx, release_tx) = controlled_storage(Some(1), &[true]);
        let pool = Arc::new(
            BufferPool::new(8, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        dirty_page_with_byte(&pool, 1, 0x51).await;
        let flushing = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.flush_all().await })
        };
        entered_rx.await.expect("write_page entered");
        assert_eq!(frame_state(&pool, 1), (false, true));

        let guard = pool.get_page(PageId(1)).await.unwrap();
        guard.modify_page(|page| page.data.fill(0x52));
        drop(guard);
        assert_eq!(frame_state(&pool, 1), (true, true));

        pool.flush_all().await.unwrap();
        assert_eq!(
            storage.write_calls.lock().unwrap().as_slice(),
            &[PageId(1)],
            "in-flight page must block a concurrent second write"
        );

        let _ = release_tx.send(());
        assert!(flushing.await.unwrap().is_ok());
        assert_eq!(frame_state(&pool, 1), (true, false));
        assert!(persisted_has(&storage, 1, 0x51));

        pool.flush_all().await.unwrap();
        assert!(persisted_has(&storage, 1, 0x52));
        assert_eq!(frame_state(&pool, 1), (false, false));
        assert_eq!(
            storage.write_calls.lock().unwrap().as_slice(),
            &[PageId(1), PageId(1)]
        );
    }

    #[tokio::test]
    async fn cancel_before_dispatch_restores_dirty_without_write_call() {
        let (storage, entered_rx, release_tx) = controlled_storage(Some(1), &[false]);
        let pool = Arc::new(
            BufferPool::new(16, Arc::clone(&storage) as Arc<dyn AsyncStorage>).unwrap(),
        );
        dirty_page_with_byte(&pool, 0, 0x60).await;
        dirty_page_with_byte(&pool, 1, 0x61).await;
        dirty_page_with_byte(&pool, 3, 0x63).await;

        let flushing = {
            let pool = Arc::clone(&pool);
            tokio::spawn(async move { pool.flush_all().await })
        };
        entered_rx.await.expect("run write entered");
        assert_eq!(frame_state(&pool, 0), (false, true));
        assert_eq!(frame_state(&pool, 1), (false, true));
        assert_eq!(frame_state(&pool, 3), (false, true));

        flushing.abort();
        assert!(flushing.await.unwrap_err().is_cancelled());
        assert_eq!(
            frame_state(&pool, 3),
            (true, false),
            "claimed-but-unsent page is restored without a write call"
        );
        assert!(storage.write_calls.lock().unwrap().is_empty());
        assert_eq!(
            storage.run_calls.lock().unwrap().as_slice(),
            &[vec![PageId(0), PageId(1)]]
        );

        let _ = release_tx.send(());
        yield_background_finalize().await;
        assert_eq!(frame_state(&pool, 0), (true, false));
        assert_eq!(frame_state(&pool, 1), (true, false));

        pool.flush_all().await.unwrap();
        for (id, byte) in [(0u64, 0x60u8), (1, 0x61), (3, 0x63)] {
            assert!(persisted_has(&storage, id, byte));
            assert_eq!(frame_state(&pool, id), (false, false));
        }
        assert_eq!(storage.write_calls.lock().unwrap().as_slice(), &[PageId(3)]);
        assert_eq!(
            storage.run_calls.lock().unwrap().as_slice(),
            &[vec![PageId(0), PageId(1)], vec![PageId(0), PageId(1)]]
        );
    }
}
