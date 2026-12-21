# Changelog

ActorRuntime 的 package version 目前固定为 `0.1.0`；下表记录 crate 版本与内部架构里程碑的对应关系。公开发布前会再决定 semver 策略。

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
