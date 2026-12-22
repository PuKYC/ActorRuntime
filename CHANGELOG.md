# Changelog

ActorRuntime 的 package version 目前固定为 `0.1.0`；下表记录 crate 版本与内部架构里程碑的对应关系。公开发布前会再决定 semver 策略。

## v2.3.3 — Settlement Scan Cleanup (crate `0.1.0`)

- `AttributeSet::recalculate()` 不再在 dirty 路径克隆 `FixedBitSet`：使用实例内可复用的 scratch 位集承载待结算快照，结算 `Stat` 时把资源依赖写入 `dirty`，再把剩余 `Resource` 一次性移入 scratch 遍历，移除 Resource 阶段逐个重建 `ones()` 的重复扫描；清洁路径仍立即返回。
- `try_consume()` 文档明确其动态上限取当前已结算的 `max_attribute`：若同一 Tick 待结算的上限降低需要立即影响可支付性，应先调用 `recalculate()`。新增同 Tick 上限降低、待结算溢出池截断与扣除边界测试。

## v2.3.2 — Settlement Semantics & Data-layer Performance (crate `0.1.0`)

- 属性结算改为两阶段：先按属性 ID 遍历并结算所有 dirty `Stat`，再结算所有 dirty `Resource`，包括 Stat 结算过程中新标记的资源依赖。每个阶段只遍历一次 dirty 位，不再每结算一个属性就从头重建 `ones()` 搜索；无 dirty 时仍为立即返回的清洁快速路径。
- `TagSet::grant` / `withdraw_explicit` 直接借用注册表中的祖先切片更新计数与位集，移除每次授予/撤销时的临时 `Vec<TagId>` 分配。
- 明确资源同 Tick 语义：`consume` / `restore` 是对待结算 `base` 的批量延迟修改，同一结算周期内的增减先合并、到 `recalculate()` 时统一按上下限和 `max_attribute` 截断一次；需要有序即时截断时应在操作之间结算。新增 `AttributeSet::try_consume`：先按当前已结算的 `max_attribute` 将待结算资源池截断，再检查扣除后不低于下界（显式 `min`，未声明时为 `0`），成功才写入 `base` 并标记 dirty，否则返回新增的 `AttributeError::InsufficientResource` 且不修改状态。资源上限下降后仍不会自动补回已截断的量。
- 明确同来源多修饰器表达方式：`(source, attribute)` 唯一性保持不变，一个来源可同时修饰多个属性，但同一属性只保留一个修饰器；后续 Gameplay Effect 若需要等效来源对同一属性施加多个修饰器，应在 Effect 层为每个修饰器分配独立子来源/来源 token 并分别追踪撤销，或合并为一个 `ModifierOp`。`AttributeModifier` 文档已说明该约定。
- 新增 `examples/data_perf.rs` 专项压测：10,000 个同时携带 `AttributeSet` 与 `TagSet` 的实体、1,024 个层级标签、每实体 8 个来源标签，通过计数分配器报告 TagSet 实际堆占用，并测量生成、授予/撤销标签、应用修饰器、两阶段结算与撤销来源耗时。实测保留连续计数数组方案（每实体 8,448 B 载荷加约 128 B 结构开销），结果与复现命令记录在 `PERFORMANCE.md`。
- 新增测试覆盖同 Tick 批量资源语义、`try_consume` 原子失败与下界/动态上限检查、Stat 先于 Resource 的两阶段结算顺序，以及单来源跨属性修饰与同属性覆盖行为。

## v2.3.1 — Resource Semantics & Sparse Settlement (crate `0.1.0`)

- 明确资源语义：`Resource` 只作为资源池，通过 `base`、`consume` / `restore` 与上下限（含动态 `max_attribute`）结算；百分比、乘法、覆盖等修饰器只能作用于 `Stat`（例如用 `MaxHealth` 控制生命上限）。对 `Resource` 调用 `apply_modifier` 或传入资源的 `calculate_attribute` 会返回 `AttributeError::NotStat`，避免截断后回写 `base` 造成数值漂移。
- 资源池截断始终把截断后的值写回 `base` 与 `current`，重复结算和重复设置不会累积误差；上限降低后再提高不会自动恢复已消耗的生命。
- 稀疏结算优化：`AttributeSet::recalculate()` 在无脏位时立即返回；有更新时只遍历实际置位的 dirty 属性，并在同一次结算中处理依赖动态上限的资源，不扫描全部属性。`AttributePlugin` 通过变更检测只对发生修改的组件调用结算，避免每 Tick 对全部空闲实体做可变访问。
- 属性计算运行时直接消费 `AttributeSet` 中已按 `(attribute, priority, source)` 排序的连续修饰器切片，不再分配临时 `Vec` 或重复排序；仅公开的无序 `calculate_attribute` 保留排序逻辑。
- 新增资源拒绝修饰器/截断幂等、重复来源操作、随机属性与标签参考模型差分测试；补齐 `attributes` / `tags` / `assets-json` 独立 feature 组合的测试门控。

## v2.3 — Gameplay Data Foundation (crate `0.1.0`)

- 新增可选 `tags` 模块：强类型 `TagId`、构建期自动补全父级并校验层级的只读 `TagRegistry`、支持多来源与继承的 `TagSet`、编译期 `TagQuery`，以及 `TagPlugin`。提供 `tags.json` 加载器并接入 manifest 的 `tag_files`（同样接受单路径）。
- 新增可选 `attributes` 模块：强类型 `AttributeId`、`AttributeKind::{Stat, Resource}`、只读 `AttributeRegistry`、Rust `AttributeRegistryBuilder`、`AttributeSet`、确定性修饰器管线（Base → Add → AddPercent → Multiply → Override → Clamp）、脏标记与合并后的 `AttributeChanged` 消息。
- 属性计算按 `(priority, SourceToken)` 稳定排序；同优先级 Override 由较大的来源 token 胜出；NaN/Infinity 在 API 边界拒绝，溢出饱和到有限 `f32`。资源支持消耗/恢复、动态 `max_attribute` 上限及上限降低后的当前值截断。
- `ActorBuilder` 可通过 `.attributes(..)` / `.tags(..)` 挂载注册表；`ActorRuntime` 暴露 `attribute_registry()` / `attribute_id()` / `tag_registry()` / `tag_id()`。JSON manifest 支持 `attribute_files` / `tag_files`，并新增独立加载器 `load_attribute_registry` / `load_tag_registry`。
- 新增 `AttributePlugin`（在 `ActorSet::PostEffects` 结算脏属性并合并通知）与 `TagPlugin`；`assets/demo` 加入 `attributes.json` / `tags.json`，并新增综合验收示例 `examples/gameplay_data.rs`。
- `default` 与 `full` feature 包含 `attributes`、`tags`；关闭任一 feature 时核心与另一模块仍可独立编译。

## v2.2.1 — Extension API Stabilization (crate `0.1.0`)

- Builder 文档示例补齐 `actor.die` / `actor.revive` 生命周期转换，并纳入文档测试。
- 保留事件名称（`attack`、`attack.heavy`、`action.finished`、`capabilities.changed`）在公共编译阶段于声明处统一校验；JSON 与 Builder 行为一致。
- 明确 JSON 集合式声明（`capabilities`、`events`）幂等重复与定义式声明（状态、转换、技能、原型）唯一性的差异；Builder 拒绝所有重复名称。
- 新增 `ActorProducer`，为每个逻辑生产者维护单调 `sequence` 并生成 `ActorOrder`。
- 新增 `SourceTokenAllocator` 与 `ExtensionIdAllocator::allocate_source_token_allocator()`，为运行时动态权限来源提供互不相交且与系统调度顺序无关的 token 命名空间。
- 文档化同阶段插件使用 Bevy `SystemSet` / `.chain()` / `.before()` / `.after()` 的排序规范。
- 明确并测试 Actor 生命周期时序：Tick 内创建的 Actor 初始通知在下一 Tick 发布，创建当 Tick 的消息延后到同一批且排在初始通知之后；覆盖 ApplyEffects 销毁、隔离、死亡/复活和 `ActorInstance` 移除时扩展数据语义。
- 新增随机事件序列不变量测试、随机串行/并行差分测试、Builder/JSON 差分测试、多插件组合测试和冰冻插件验收样例。
- 文档测试、`cargo doc -D warnings`、可运行示例和最低 Rust 版本（1.95.0）检查进入 CI。

## v2.2 — Extension API (crate `0.1.0`)

- 引入 `ActorSet` 固定 Tick 阶段、`ActorEffects` 结果视图、扩展消息、权限来源协调与并行分发。
- `ActorSet` 标记为 `#[non_exhaustive]`；旧代码对它的无通配符穷举 `match` 需要补 `_ =>`。
- 拆分可选 `assets-json` / `parallel-dispatch` feature，加入公开 Rust Builder 与扩展 API。
