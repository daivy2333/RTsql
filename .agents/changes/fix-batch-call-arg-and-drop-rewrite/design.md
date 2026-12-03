# design — fix-batch-call-arg-and-drop-rewrite

## 背景

两个已确证缺陷（详见 `.agents/issues/` 同名条目与两份分析文档，正文不在此复制）：

- ISS60：`build_call` 实参白名单只接受裸 `Expr::Value`，负数字面量（`UnaryOp{Minus, Value}`）落 0A000 拒绝臂，与 MS60 A9 合同及四处折叠先例错位（`src/parser/planner/mod.rs` `build_call`）。
- ISS61：`apply_column_drop` 安装块中途失败后，登记驱动的重跑以「目录列数相等」为唯一幂等判据，对「改写已发生、列数未下调」盲；`rewrite_column_rows_drop` 本体非幂等（按序号删行+平移），重跑损坏目录列定义（`src/storage/catalog.rs` / `src/storage/data/table_manager.rs` / `src/wal/recovery.rs`）。

证据 revision：master `b51d6b9`（本分支基点，产品代码与登记时一致）。

## 目标与非目标

目标：R1 负数字面量折叠；R2 发布重跑幂等收敛；R3 确定性复现注入点（proposal）。

非目标：见 proposal「明确不做」。

## 决定

### D1（ISS60）：拒绝臂前增 `Minus + 数值 Value` 折叠臂

采纳分析文档处置建议。`build_call` 实参匹配段在 `_ =>` 拒绝臂之前增一臂：`Expr::UnaryOp{op: Minus, expr: inner}` 且 `inner` 为 `Expr::Value(SqlValue::Number(_))` 时，经 `value_from_sqlparser` 转换后取负（`Value::Int(-n)` / `Value::Float(-f)`）；其余一切 `UnaryOp` 形态（非数值操作数、占位符操作数、`Plus`）维持既有 `UnsupportedStatement("CALL ARGUMENT …")` 拒绝臂，消息文本不变。

- 与四先例（`build_expression`、`extract_insert_values`、`extract_default_value`、`literal_for_column`）同形；差异点：非数值操作数不产 `UnsupportedValue` 而落 CALL ARGUMENT 拒绝——CALL 面错误语义以实参合同为主，消息断言面（`message.contains("argument")`）稳定，非实质实现选择（先例同构写法可由 Act 取舍）。
- 被替代方案 1：白名单放宽到 `build_expression` 安全常量子集——不取：`CallNode.args: Vec<Value>` 是字面量直传合同（plan.rs），引入表达式编译层改变合同形状且无验收需求。
- 被替代方案 2：不改代码只改文档措辞——不取：需改 SNAPSHOT/milestone 既有措辞且与四先例面持续不一致，留下词汇分裂。
- doc comment（`build_call` 上方）同步一句折叠说明。
- 兼容性：唯一既有 0A000 见证测试不含 UnaryOp 形态；错误文本不变；`-(i64::MIN)` 溢出面与四先例同现状（正数字面量文本 `9223372036854775808` 不解析为 i64，先落 Float，现路径不可达 Int 溢出）。

### D2（ISS61）：采纳「改写幂等化」方向，并推翻 ms37 对 `rewrite_column_rows_drop` 本体的冻结

采纳分析文档处置选项 1（推荐方向），扩展两点（见 D4/D5）。改写本体从「按序号删行+按序号平移、幂等性由调用方在改写之前保证」改为「按被删列名过滤、按名字去重、按位置规范重排序号、内容已符合目标的行跳过写」：任意部分中间状态（跨页部分平移、页内 add 残留双副本、Pass 1 未执行/已执行）下重跑收敛到同一终态；干净状态单次执行的最终页内容与旧实现逐字节一致（删除同一行、平移同一批行、跳过写不触页）。

**推翻 ms37 冻结决定的记录**（长期选择及理由，替代 `git show eddffdc:openspec/changes/archive/2026-10-25-ms37-defect-ledger-closure/` design.md 的「幂等性由调用方保证，不改它本身」）：

1. ms37 冻结的前提是「调用方判据（目录列数，改写之前判定）足以保证幂等」。ISS61 证明该判据对「改写已发生、列数未下调」状态盲：判据读取的是池内/磁盘单点标量，而被防护的失败面是「改写逐页推进的多步中间态」——判据与失败面错位不是实现瑕疵，是「调用方保证」模型的固有缺口：调用方不可能用改写前可读取的单值判据区分改写后的各中间态。
2. 「不改它本身」迫使每个未来调用方各自重建幂等性论证（checkpoint 通道、恢复通道、以及 ISS28 补偿路径的邻近面），每次重建都是新的漏底机会；改写本体幂等化后，「先判据后改写」的顺序纪律可以退役为「先判据后改写或直接改写，均收敛」。
3. 备选的判据补强路线（分析选项 2）只覆盖部分状态（无法廉价识别跨页部分平移与页内双副本），留下必须记忆的残余窗口，违背本 change 的收敛目标。
4. 冻结的历史成本已兑现：ms37 时改写本体是 ISS21 依赖的共享机制、改写风险高；今天改写本体已有完整回归面（ddl_catalog_transactional / ddl_layout_publication / drop_persistence / ddl_crash_recovery / integrity），且正常路径字节一致性可验证（S2.1），改写风险可控。
5. A22「重复发布得到相同结果」从「由调用方顺序纪律保证」改为「由改写本体保证」——承诺不变，兑现层下沉。

### D3（ISS61）：被删列名经**新 WAL 记录类型 0x0E** 携带

幂等改写按列名过滤，重跑两侧（登记通道/恢复通道）都必须拿到被删列名。进程内登记（`CommittedNarrowing`）直接增字段（`PendingColumnDrop.removed_column: CatalogColumnRow` 已携带全定义）；跨重启必须随意图记录携带。

- 决定：新增 `WalRecordType::ColumnNarrowingV2 = 0x0E`，载荷 `tx_id(8) | table_name(str) | removed_column_index(4) | new_column_count(4) | dropped_column_name(str) | [存活 CHECK 清单尾段（可选，形状同 0x0A，rest≥2 才解析、严格满消费）]`。0x0A 旧记录解码与语义零改动（v1 解码面不动，帧嗅探以 CRC 为接受判据，合法类型域经 `TryFrom` 扩展自动生效，reader 注释的值域描述同步）。
- 为什么新类型而不是扩 0x0A：0x0A 尾段是隐式标记（`rest.len() >= 2` 即按 CHECK 清单解析），CHECK 清单节与列名节都以 u16 开头，追加第二可选段对旧字节无法无歧义解码；载荷前缀版本字节会破坏旧记录解码（首字节是 tx_id）。项目既有演进先例即「新类型追加，既有类型编码与语义零改动」（0x0B/0x0C/0x0D 三次先例）。
- 被替代方案：由 `scan_columns` 在门通过后按 removed_index 提取列名（不携带）——不可行：部分中间态下 removed_index 位可能已被平移列占据，且「改写已发生」的状态里被删列行已不存在，名字不可从目录恢复；这正是需要跨重启携带的原因。

### D4（ISS61）：发布流判据——改写收敛之前不下调列数，陈旧意图不改目录

`publish_column_narrowing`（通道 A 重跑与通道 B Step 1.5 共用入口）的决策序：

1. 列数相等门（现行）：目录列数 == 目标列数 ⇒ 早退不改页（S3 已发布）。
2. 改写：按 D2 幂等改写。删除目标 = 「序号 == removed_index 且（携带名时）列名 == 携带名」的行；去重 = 同名列保序号最小副本；重排 = 幸存行按现行序号排序后规范连续化，字节已符合目标的行跳过写。
3. **收敛门（新）**：改写后幸存列行数 ≠ 目标列数 ⇒ 不下调列数、不换活布局、不动约束节，直接返回成功。该门是幂等改写自身的正确性前提——「列数不得领先于列行」正是 ISS61 登记的损坏机制（列数页先于列行内容成立即损坏）；它的顺带效果是「意图已被后续合法 DDL 取代」的状态（发布成功后再 ADD/再 DROP 另一列，或表已被整表 DROP）不再被陈旧意图改坏（调查新发现：现状下列数门方向盲，重跑会把无辜列删掉并降/升列数，见 proposal S2.7）。
4. 收敛后按现行序执行：约束节更新（清单变化时，先于列数刷盘，MS63 D13 单发布点纪律不变）→ `publish_narrowed_table_row` 列数下调+刷盘 → 活布局切换。
5. 活布局切换按「本次是否发生了删行」二分：本次删行（干净态发布）⇒ 现行 `narrowed_meta(old, removed_index, checks)` 语义；本次未删行（部分态收敛）⇒ 列向量（columns/not_null/defaults/checks）从改写返回的收敛列定义推导，树/根/页链/互斥与自增单元等身份资源从既有 meta 携带，unique/secondary 序号按收敛定义以列名定位重算。理由：恢复通道 B 的 `old` 是 open_or_init 从**部分态磁盘**重建的布局（列行双副本或序号有洞），对其按位删除会得到错误宽度/错误列——调查确认 `get_table` 读内存 map，重放期不刷新。

`apply_column_drop`（语句提交点安装块）自身结构不变：列数相等门、捕获布局安装、失败 `keep_narrowing` 语句仍成功（S2.9 现行语义保持）；仅改写调用切换为按名入口（被删列名取 `pending.removed_column.column_name`）。

### D5（ISS61）：旧格式（0x0A）记录的 fallback

恢复通道收到无列名载荷的旧记录时：定位「序号 == removed_index 的列行」且行集处于干净态（行数 == 广告列数且序号恰为 0..count-1 连续）⇒ 该行即被删列（Pass 1 未执行的唯一可达形态），按名删除；其余一切状态 ⇒ 只做去重+规范重排+收敛门（不删行）。完整性论证：行在 removed_index 位且全目录序号连续 ⟺ 改写未开始；改写已开始的各中间态要么序号有洞/越位、要么行数不齐，落「只规范化」臂后由收敛门兜底。旧记录 + 部分态的组合收敛性质与 D2 相同；此 fallback 只服务历史 WAL，不引入新写入方。

### D6（R3）：注入点 = 独立模块「第 N 次数据页写失败」

新增测试支撑模块（`src/storage/` 下，先例形态：`add_column_count_flush_window.rs` 等）：按库路径布防一个写入计数阈值，该库数据页写入（`FileStorage::write_page` 系统调用前的既有注入点旁）第 N 次在任何字节落盘前失败，一次消费后自清除；默认不生效；句柄/布防只携带路径与阈值，不携带任何运行身份。

- 为什么不用既有 `IoFailPoint::DataWrite`：一次性「下一次写失败」在 W3b 序里恰好保护了列行页（目录页号最小、升序最先落盘），失败永远发生在任何目录页落盘之前 ⇒ 从干净状态单次改写，重开自愈——既有夹具无法确定性复现损坏（分析文档 W3b 行结论，本调查核实）。
- 为什么独立模块而不是扩展 `IoFailPoint` 枚举计数变体：`IoFailPointSlot` 是 `Option<IoFailPoint>` 一次性槽，计数变体需要槽结构附带计数器并改动既有消费逻辑；独立模块零触碰既有机制，与四个受控暂停点先例同构。
- W3b 确定性构造：布防阈值 N（固定夹具下写序确定：安装块刷盘按页号升序，列行页最前、列数页 0 排除到最后），失败后语句成功返回（keep_narrowing），`wal_buffer.shutdown()` + drop 不 close（runbook：in-process-crash-simulation）模拟进程死亡，reopen 观察 Step 1.5 重跑结局。N 的具体取值由 Act 按 RED 实跑钉住；固定夹具下写序确定，N 不随运行变化（若写序不稳定即触发 Cycle 停止条件）。
- W2 形态（约束节 append 分配页写零失败）不需要新注入点：既有一次性 `DataWrite` 即可确定性落在该写上（表行加长 + 链尾页满 + 分配页写零是首次数据写）。

## 风险

- 改写本体是共享机制（ISS21 提交点依赖）：以正常路径字节一致性（S2.1）+ 全量 DROP 回归兜底；验证分级见 tasks.md Iteration 001（触及 WAL 编码/恢复/目录改写跨模块公共面 ⇒ 全量分批收尾）。
- 收敛门掩盖未来其它「不该跳过的发布」：门只在「列行数 ≠ 目标」时跳过，正常发布路径列行数恒等于目标，不触发；风险记入 Act 自检关注点。
- legacy fallback 启发式只服务历史 WAL（无新写入方），误判面已被收敛门兜底（错删/漏删最终以列行数核对）。
- 注入点若使夹具写序不稳定：Cycle 停止条件（D6）。
- `-(i64::MIN)`、CHECK 求值、占位符计数等邻接面均有既有语义，本 change 不触及。

## 回滚

单分支演进，无数据迁移；WAL 0x0E 是追加类型，回滚到基点二进制后 0x0E 帧按 CRC 有效但类型未知拒绝——只影响「修复后写入、回滚后重开」的库，且仅在未 checkpoint 的 WAL 残留 0x0E 时发生；项目现状无在用库，回滚风险可接受。代码回滚 = 分支回退 merge-base。
