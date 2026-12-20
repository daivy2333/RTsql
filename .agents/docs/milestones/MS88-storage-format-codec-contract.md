# MS88 存储格式与编解码契约

- Status: planned
- Outcome: MOD05 storage 的格式与编解码契约具有 Lean 模型与定理：元组编解码往返与边界、槽页槽不变量与零副作用失败、溢出定位符与分块页校验、Key 32 字节定长序与等价类、文件头 64 字节验证矩阵、目录行编解码与 generation 尾段、目录链环检测与存储错误分类；以 MS73 畸形输入边界与 MS74 格式代际合同为基线。
- Rationale: 存储模块格式/编解码与 BTree 抽象模型/页可见性是两个可独立验收的结果；格式编解码依赖 MS73/MS74 冻结的畸形输入与格式代际合同，先验收格式面，再在其上建立 BTree 与页可见性模型。
- Dependencies: MS82, MS73, MS74
- Scope: `Formal.Storage` 格式与编解码部分：`tuple_codec_roundtrip_and_bounds`、`slotted_page_slot_invariants`、`overflow_locator_and_chunk_plan`、`key_fixed32_order_and_encoding_contract`、`file_header_validation_matrix`、`catalog_row_roundtrip_and_generation_tail`；Key 左对齐尾零等价类与全序、文件头 magic/版本/flag/页大小/KDF 参数/保留字段校验、目录行 generation 尾段缺省规则、目录页链环终止/显式错误合同（以 MS73 后行为为准）、存储错误变体分类接口（供管道 SQLSTATE 映射）。对齐 `tests/structural_property_test.rs`（元组部分）、`tests/file_header_test.rs`、`tests/legacy_compat_test.rs`、`tests/overflow_page_test.rs`、`tests/write_path_slot_bounds_test.rs`、`tests/data_page_bounded_read_test.rs` 与目录相关测试。
- Non-goals: BTree 抽象多重映射与页可见性（MS93）；BufferPool/文件 I/O/fsync、实际加解密与 KDF 资源限制、页布局持久化崩溃行为；`tests/index_key_encoding_evaluation_test.rs` 设计评估材料不作生产 oracle；MS73/MS74 的实现与格式升级工具；Rust 产品行为修改（对齐发现的缺陷按 M20 流程另行登记与承载）。
- Stable result: 存储格式与编解码边界稳定可验证，MS93 的 BTree/页可见性及管道错误映射可依赖该格式契约。
- Exit criteria: 六组定理全部证明，无 `sorry`/`admit`/未批准 `axiom`，损坏/截断/越界拒绝路径有独立定理与边界向量，Key 等价类与目录尾段容错规则明确记录为假设或契约；固定向量/属性测试与对应 Rust 测试通过，且 MS73/MS74 合同已作为基线；README 记录 MS73/MS74 后的错误/格式假设及不可声称范围。验证：受影响目标局部构建 `lake build Formal.Storage`（本阶段覆盖格式导入面）；完整 `lake build` 属全量验证，执行前取仓库级锁 `<git-common-dir>/full-test.lock` 并按项目 Runbook 等待策略执行；Rust 侧差分/属性对齐测试按 M19 分批、每批 `--test-threads=1`、批间串行。
- Related changes: None
- Consumes: None
- Split signals: 若 MS73/MS74 改变格式/错误合同需重定基线，等待其收尾后再冻结；若目录链错误合同与对象格式分离成独立稳定结果，可拆出目录模型；若单个格式面无法在本机内存内构建，缩小导入面并回报，不跳过局部构建。
