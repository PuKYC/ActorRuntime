# Changelog

ActorRuntime 的 package version 目前固定为 `0.1.0`；下表记录 crate 版本与内部架构里程碑的对应关系。公开发布前会再决定 semver 策略。

## v2.6.1 — Restoration Correctness & Hardening (crate `0.1.0`)

- 捕获 Inbox 时跳过已失去 Actor 的目标，仍有 Actor 的非法事件或权限来源返回 `CaptureError::InvalidInbox`。恢复继续严格检查目标引用。
- 新增反向实体映射、连续恢复、串并行随机差分及损坏数据拒绝测试。明确跨 Actor 输出顺序依赖目标 `Entity`，未引入稳定身份或排序 API。
- `parts_perf` 支持指定每个 Gameplay Actor 的效果总数。

## v2.6 — Runtime Parts & Restoration API (crate `0.1.0`)

- 新增 `parts` 模块，支持在固定 Tick 之间导出逻辑状态、映射实体、校验并恢复到宿主准备好的新 World。恢复时重建权限、定时器及可选模块的索引，保留尚未发布的初始化通知和已收取的消息。
- 属性、标签、效果和 Gameplay 技能沿用各自的 feature。新增 `parts_perf` 示例，分别计量捕获、映射、校验与安装。

## v2.5.11 — Final Verification & Stabilization (crate `0.1.0`)

- 新增新索引结构的随机参考模型差分测试：`TimerQueue` 覆盖调度/替换/取消/实体取消/按截止与代次批量提取及消费、`EffectSchedule` 覆盖插入/原地重排/实例取消/实体批量移除/压缩/到期提取与清空重建（含相同截止 Tick、相同排序键与反复取消重排）、`GameplayActivityIndex` 周期索引最小堆覆盖更新/移除/到期弹出/Actor 清理与堆不变量；全部按固定随机种子与独立有序参考模型逐步比对。
- 新增 `randomized_gameplay_is_deterministic_across_hash_map_seeds`，同一随机混合场景重复运行 12 次并比较事件序列、属性/状态与冷却快照，以覆盖不同 `HashMap` 随机种子下的确定性；新增 `long_mixed_gameplay_load_keeps_state_and_indexes_bounded`（24 Actor / 1,500 Tick，混合请求/取消/冷却/标签/效果/despawn 重建并周期检查状态与索引有界）。
- 新增 `memory_layout_report` 单元测试与 [PERFORMANCE.md](PERFORMANCE.md) 内存布局表，记录 `ActorInstance`、`GameplayAbilityState`、`ActiveAbilityRuntime`、`ActiveEffects`、`AttributeSet`、`EffectSchedule`、`TimerQueue`、Gameplay 索引与临时缓冲的字节大小（含 `SmallVec` 内联容量影响）；复核公开类型兼容性：v2.5.10 的 `ActiveAbilityRuntime::costs`/`bound_effects` 存储类型变更是唯一公开字段类型变化，v2.5.11 未新增破坏性公开接口变化。
- [examples/gameplay_perf.rs](examples/gameplay_perf.rs) 新增 `long_mixed_10k`（128 Actor / 10,000 Tick 混合负载，复用混合战斗驱动器并输出四段切片）；补充 1,000/10,000 Actor 100–200 采样尾延迟参考数据（P95/P99/Max）与配对基准记录。
- 重跑原有 Effect、Dispatcher 与 Data 专项基准并与 `412decd` 同机配对（Effect 1,000 Actor / 100 采样正反向共 6 轮、10,000 Actor / 30 采样 3 轮；Dispatcher 与 Data 各多次配对）：静态 Buff/空闲/集中到期无回退，Effect 分配全面下降（刷新 1.03→0.03 calls/Tick、长刷新 1→0、混合战斗请求字节 589→417 kB/Tick，10k 规模同样下降）；非插桩 1k 运行中 `high_frequency_refresh`/`long_refresh` 约 +10%、`mixed_combat` 约 +8%，而 `perf-effects` 分阶段构建下高频刷新与混合战斗更快，差异登记为 `ActiveEffects` 内联容量带来的缓存折中而非回滚；Dispatcher 分发核心持平、`timers` 约 -31%，`perf-alloc` 分配记账与 v2.4.8 一致；Data 属性修改更快、world 估算堆占用 +0.6%，均无功能回退。详细数据与口径见 [PERFORMANCE.md](PERFORMANCE.md)。
- 将 `plugin.rs` 中的冷却控制命令查找/修改/事件实现拆分到 `cooldown.rs`，保持公开行为与系统调度不变，未引入架构调整。

## v2.5.10 — Performance Correctness & Hot Path Optimization (crate `0.1.0`)

- 修正 `examples/gameplay_perf.rs` 测量口径：移除计时区间内的 `actor_ids.clone()`，区分 game 与 harness 分配并分别报告；修正 `cooldown_expiry`/`cooldown_wait` 断言并新增 `cooldown_staggered`、`cooldown_after_expiry`；修正 `preparing_cancel` 预热；断言每个采样恰好执行 1 个模拟 Tick；统计 `ops/tick` 与 `game_alloc/op`；`long_channel_100k` 在全部 100,000 Tick 累计分配并按四个时间窗口切片采样延迟/分配。
- 消除 `sync_actions` 中的 O(N²) 生命周期后缀扫描（批量预索引 `ActionStopped` 与最后 `ActionStarted`）；构建期预编译 `EffectId ↔ CooldownRule` 直接索引，冷却启动/复核/回执捕获不再线性扫描规则或全部 `ActiveEffects`；`sync_actions` 不再每批克隆 `ActorEffects`，请求、冷却命令、生命周期映射、对账/待处理/已花费 Actor、回执/事件/移除/恢复缓冲全部复用 scratch 容量；即时效果跳过临时绑定跟踪。
- 用保留容量 HashMap + 有序 `SmallVec` 桶/记录替换 `GameplayActivityIndex`、`GameplayCooldownIndex`、`GameplayBindingIndex`、`InstigatorIndex` 的 BTreeMap/BTreeSet；周期任务、Effect 截止桶、TimerQueue live 定时器改为可复用索引最小堆/池化桶/内联 `SmallVec`；运行时成本/绑定、`ActiveEffects`、`AttributeSet.modifiers` 与批次临时量改用内联 `SmallVec`；键唯一的热路径排序改用 `sort_unstable`，并移除 `EffectSchedule::take_due_into` 稳定排序的每 Tick 临时缓冲分配。需要外部可观察遍历顺序的 HashMap 路径按实体 bits/键排序保持确定性。
- 新增同主机配对 A/B（同一修正 harness 运行 `412decd` 与 v2.5.10）：1,000 Actor / 20 采样下 `instant_burst` P50 6.61 ms → 4.16 ms（game 分配 12,345 → 0 calls/Tick），`continuous_channel` 2.73 ms → 2.06 ms（8,677 → 0），`repeated_interrupt` 9.83 ms → 4.02 ms（8,174 → 0.10），`mixed_combat` 4.57 ms → 2.96 ms（8,272 → 42.6），`long_channel_100k` 5.5 µs → 4.6 µs（14 → 0）；10,000 Actor / 5 采样中大多数场景达到 0 game 分配/Tick 且长引导四段切片均为 0/`live_delta = 0 B`。`mixed_combat` 剩余分配主要来自 vendored `plusthree` 状态机转换临时分配与早期容量增长，已在 [PERFORMANCE.md](PERFORMANCE.md) 中如实记录。
- 更新 [PERFORMANCE.md](PERFORMANCE.md) 的 v2.5.10 测量口径、10,000 Actor 结果、100–20,000 Actor 规模扫描、四段长跑结果、配对 A/B 与剩余分配说明；`ActiveAbilityRuntime::costs`/`bound_effects` 的公开存储类型改为 `SmallVec`（直接赋值/类型标注的调用方需迁移）。
- 全部 feature 组合测试、文档测试、`cargo fmt --check`、Clippy `-D warnings` 与 `cargo doc -D warnings` 通过（all-features 211 passed / 1 ignored）。

## v2.5.9 — Stability, Randomized Models & Final Acceptance (crate `0.1.0`)

- 新增随机操作不变量测试（技能启动/取消、资源变化、冷却修改、标签变化、效果施加、实体销毁与重建）与串行/并行随机差分测试，比较 Snapshot 阶段、事件、属性、效果数量、冷却剩余与活动技能；失败输出随机种子与步骤。
- 完成 feature 组合、文档测试、Clippy 与示例回归；新增/更新可运行示例 `gameplay_showcase` 与专项性能基准 `gameplay_perf`，文档、JSON 示例与公开行为对齐。
- 测试补充 Interrupt 触发只触发一次且与 End 独立、目标 despawn 后绑定即时释放、多目标确定性与失效策略、冷却查询/修改、权威激活与重复订单无副作用。

## v2.5.8 — Sparse Scheduling, Allocation & Memory Stabilization (crate `0.1.0`)

- 新增 `GameplayActivityIndex`：只维护存在活跃/待处理/本 Tick 已花费状态的 Actor 集合，周期任务进入按 `(due_tick, actor_bits, action)` 排序的截止队列；消除每 Tick 全量扫描 `GameplayAbilityState`、全量周期遍历、全量冷却 Effect 扫描与全量绑定扫描（改为 `GameplayAbilityState` 丢弃钩子）。
- 冷却校验与查询改用增量 `GameplayCooldownIndex`（由 `EffectReceipt` / `EffectEvent` 更新），避免请求与查询遍历全部 `ActiveEffects`。
- 修复长期运行内存增长：Effect 与 Gameplay 独占系统不再每 Tick `remove_resource`/`insert_resource` scratch 资源，改为在资源内取/还缓冲；100,000 Tick 持续引导场景观测 `live_delta=0B`。
- 新增 `examples/gameplay_perf.rs`，覆盖 10 类场景（未使用角色、使用后空闲、冷却到期、瞬发爆发、准备取消、持续引导、高频冷却刷新、反复打断、混合战斗、100,000 Tick 长引导），报告 P50/P95/P99/max、每 Tick 分配调用/字节、活跃实例、待处理、失效截止与 live heap delta。测量条件与结果见 [PERFORMANCE.md](PERFORMANCE.md)。

## v2.5.7 — Queries, Cooldown Controls & Data-Driven Examples (crate `0.1.0`)

- 新增公开只读 `GameplayAbilityQuery`（`availability` / `can_cast` / `resources` / `status` / `active_abilities` / `active_for` / `bound_effect_instances` / `cooldowns`）与 `AbilityResourceQuery`、`AbilityStatusView`；查询复用正式校验但无预留、消耗、冷却或消息副作用。
- 新增 `CooldownQuery`（`entries` / `status` / `is_on_cooldown` / `independent_remaining` / `shared_remaining` / `category_remaining` / `global_remaining` / `total_remaining` / `earliest_usable_tick`）及 `CooldownInfo`、`CooldownStatus`。
- 新增 `GameplayCooldownRequest` / `CooldownCommand::{Reset, SetRemaining, AdjustRemaining}` / `CooldownTarget::{Ability, Shared, Category, Global}` 与 `GameplayAbilityEventKind::CooldownChanged`；修改通过 `effects::retime_effect_expiry` 原地重排受保护 Effect，`Dispel`/`Clear` 保护不变。
- 配置校验完善：未知属性/标签/效果引用、非有限浮点、非法消耗/周期、重复冷却键、Instant 不兼容周期或 Recover 触发、共享 `remove_on_end` 不可安全撤销、非法目标类型/失效策略/数量组合，均带技能与原因。
- 新增 `examples/gameplay_showcase.rs`（火球术、冲刺、持续治疗、格挡、蓄力攻击）与 JSON target/`interrupt` 字段支持。

## v2.5.6 — Unified Lifecycle & Commit Coordination (crate `0.1.0`)

- 统一提交边界与失败语义：提交前失败只打断并释放未提交预留；提交后目标免疫或效果拒绝保留已提交消耗与冷却；重复/过期动作通知幂等。
- 补齐独立的 `AbilityEffectTrigger::Interrupt`（非正常结束时与 `Stop` 独立触发一次，JSON `interrupt`）；扩充 `AbilityInterruptReason::{PermissionRevoked, Isolation, Despawned}` 并区分死亡、despawn、运行时隔离、状态丢失、权限撤销与替换；正常结束仍只发布 `Finished`。
- 明确五类模板控制语义：Instant 同 Tick 完整生命周期；Cast 准备期打断回滚预留；Charge 释放复用同一实例；Channel 周期先付费后效果；Toggle 关闭绕过冷却/普通释放条件并完整清理依附效果与周期任务。

## v2.5.5 — Deterministic Gameplay Ability Targeting (crate `0.1.0`)

- 新增 `AbilityTargetKind::{SelfTarget, Entity, Entities, Position, Direction}`、`AbilityTargeting`、`AbilityTargetInvalidation::{Cancel, SkipInvalid, AllowEmpty, KeepPosition}`、`AbilityTargetValidator`、`AbilityTargets` 与独立消息 `GameplayAbilityTargetRequest`；原 `GameplayAbilityRequest` 单目标路径保持兼容，`GameplayAbilityDefinition` 保持原字段并通过 `GameplayAbilityRegistry::targeting()` 访问扩展配置。
- 支持目标组件（`TypeId`）、必需/禁止标签、存活/隔离/自身策略、最小/最大数量、自定义校验；多目标按 Entity bits 排序去重、先过滤后截断、一次资源/冷却支付、每目标独立效果与回执；请求、执行、充能释放、周期阶段均复核目标（升级 P0-2 逻辑）。位置/方向仅校验有限值与非零方向，不引入物理/渲染依赖。
- `ActiveAbilityRuntime` 新增 `targets`/`position`/`direction`（保留 `target` 主目标兼容字段）；构建期拒绝非法目标策略组合；JSON `target` 与 Builder 等价校验。
- 目标在准备期间丢失时技能按 `Cancel` 打断或按 `SkipInvalid`/`AllowEmpty` 继续，实体代次变化/ID 复用不会误命中旧目标。

## v2.5.4 — Effect Ownership & Binding Lifecycle (crate `0.1.0`)

- `remove_on_end` 仅允许 `Independent` 叠加策略，构建期拒绝 `Refresh`/`Replace`/`Stack` 共享实例（贡献级撤销未实现前禁止不安全的撤销）；每绑定实例基于稳定 `BindingId` 精确跟踪，不误删其他施法者/技能/外部实例。
- `ActiveAbilityRuntime::bound_effects` 改为 `Vec<BoundEffectRuntime>` 并移除追加时的整片复制；不要求结束时撤销的绑定不再长期保存，Instant 效果、被拒绝效果、自然到期/外部移除/驱散/替换/层数变化/目标销毁都通过 `EffectReceipt` / `EffectEvent` 及时解除绑定，长时间周期技能绑定记录有界；`GameplayBindingIndex` 改为有序正向 + 实例反向索引并幂等清理。
- `ActiveEffects` 丢弃钩子发出 `EffectEvent::Removed(Cleanup)`，使目标 despawn/组件移除后绑定可立即释放；`GameplayAbilityState` 丢弃钩子清理该 Actor 的绑定/冷却/活动索引。

## v2.5.3 P0-3/P1-1 修正版 — Authoritative Activation & Atomic Duplicate Orders (crate `0.1.0`)

- 新增一次性 `AbilityActivationGrant`：经 Gameplay 完整校验的 `(actor, ActorOrder, ability, tick)` 授权在核心底层 `RequestAbility` 启动边界消费（串行/并行共用），`Start` 要求无当前动作，`Control` 绑定当前 `ActionInstanceId`；直接 `ActorMessage` 无法绕过资源、冷却、标签、目标校验，也无法抢占/冒用同 Tick 合法授权；授权仅可消费一次，未消费/过期/失败后清除。
- 重复 `(actor, order)` Gameplay 请求（含 legacy 与扩展目标消息混合）整组拒绝为 `DuplicateOrder`，不保留第一条、不依赖输入/能力/目标/线程顺序；与直接 `ActorMessage` 共享排序空间撞键时整组拒绝并回传 `DuplicateOrder`，确认无预留、消耗、冷却、效果、周期或成功事件副作用。
- 未消费启动失败只释放预留；控制请求不重复创建授权预记录或支付；未声明 Gameplay 定义的基础技能行为不变。

## v2.5.3 P0-2 修正版 — Gameplay Ability Execution Commit Consistency (crate `0.1.0`)

- 新增 `AttributeSet::try_consume_batch`：先按与 `try_consume` 相同的待结算截断池/下界规则校验全部资源并合并重复属性，再一次性写入所有 `base` 与 dirty 位；任一资源不足、非资源或非法数量时完全不修改状态。`Start` / `Execute` / `Periodic` / `End` 技能消耗统一改为聚合、预检并原子提交，不再逐项写入后失败留下部分扣减。
- 修正 `ActionExecuted` 处理顺序：定位活跃实例 → 校验当前动作实例仍有效（重复/过期实例直接忽略）→ 复核目标策略 → 复核资源与适用冷却（排除本施法已确认的冷却实例）→ 原子提交 `Execute` 消耗并发布 `CostCommitted` → 创建冷却请求 → 创建 `Execute` 效果请求 → 设置 `executed_tick` → 发布 `Executed` → 初始化周期调度。提交前失败只打断并释放预留，不发布 `Executed`、不启动冷却、不触发执行效果、不初始化周期。
- 冷却确认改由 `EffectReceipt` 驱动：只有冷却 Apply 回执为 `Applied` 后才发布 `CooldownStarted`；回执 `Rejected` 时发布 `InternalError`（`AbilityInternalError::CooldownRejected { kind, error }`），保留已提交消耗并打断清理，不再静默假装冷却已生效。新增 `AbilityInterruptReason::{TargetLost, CooldownBlocked(CooldownKind), InternalError}`、`AbilityInternalError::{CooldownEffectMissing, CooldownRejected}` 与 `GameplayAbilityEventKind::InternalError`。
- 执行处理按 `ActionInstanceId` 幂等：重复 `ActionExecuted` 不重复扣费/冷却/效果/`Executed`/周期设置；被打断或失败的实例不会被过期 `ActionStarted` / `ActionExecuted` 通知重新激活，也不影响当前新实例。支付成功后目标免疫或效果被拒绝时保留已提交消耗与已确认冷却。
- 回归测试覆盖：准备期 Mana 耗尽、多资源任一不足、批量写入失败无残留、准备期目标销毁、重复 `ActionExecuted`、过期实例通知、支付后目标免疫/效果拒绝、支付后冷却请求拒绝的内部错误与恢复、周期消耗失败无周期效果、开始冷却不阻塞自身执行、外部冷却阻断执行、五个现有模板兼容，以及串行/并行分派事件与状态一致。

## v2.5.3 修正版 — Effect Request Correlation & Receipts (crate `0.1.0`)

- 新增独立 `EffectReceipt` / `EffectReceiptOutcome` / `EffectApplyChange` 消息：每个被 Effect 调度器处理的 `EffectRequest`（包括重复 `(target, ActorOrder)` 整组拒绝中的每个命令）都产生且只产生一条最终回执，携带 `target`、`order`、`tick`、`effect`、`instance` 与结果；`EffectEvent` 继续只表达生命周期变化，`EffectRequest` 与 `EffectEvent` 公开结构保持源码兼容。
- Gameplay 技能绑定改用 `(target, ActorOrder)` 直接索引匹配 `EffectReceipt`，不再按 `(target, effect)` 线性猜测；同一目标上多个施法者或同一技能连续施加相同效果时绑定到各自的精确实例，请求被拒绝时清理待绑定记录，`remove_on_end` 的延迟移除仍精确绑定到对应实例。
- 回归测试覆盖回执与请求一一对应、成功/拒绝/重复键/移除结果、双施法者同目标同效果独立归属、单方结束后另一方效果保留，以及同一技能重新释放绑定新实例。

## v2.5.3 — Deterministic Cooldowns and Protection (crate `0.1.0`)

- 在既有 Gameplay Ability 运行时上完成 v2.5.3：新增独立、共享（按标签）、类别（按标签）与全局四类冷却，单技能可同时声明多条冷却规则，支持 `Start` / `Execute` / `End` 三种开始时机；打断保留已开始的冷却，未到时机不启动；`Global` 与其他技能的 `Global` 共享并以 `GlobalCooldown` 拒绝。
- 冷却复用既有 Effect 系统，以 `EffectOwnership::Protected` 的受保护时长效果实现（`__actor_runtime.ability_gameplay.cooldown.{ability}.{index}` 自动生成到 `EffectRegistry`），不新增冷却存储。`Dispel` / `Clear` 跳过受保护效果，显式 `Remove` 仍可移除，受保护定义可通过受保护贡献参与属性/标签/权限查询。
- 同 Tick 多请求、冷却竞争、周期/生命周期效果绑定与串行/并行分派保持确定性一致；补充共享/类别/全局多冷却与保护、`Start`/`Execute`/`End` 时机、打断保留及跨技能全局冷却测试。

## v2.5.2 — Costs, Reservations, Periodic Ordering and Rollback (crate `0.1.0`)

- 新增多资源消耗声明 `AbilityCost { attribute, amount, timing: CostTiming::{Start, Execute, Periodic, End} }`：创建施法时为 `Start` / `Execute` / `End` 消耗做预留，`Periodic` 消耗在每次周期触发时校验并支付（不进入创建预留）；`GameplayAbilityState::reserved` / `available` / `committed` 与 `ActiveAbilityRuntime` 提供只读视图，`available = current - reserved`；提交前重新校验资源并通过既有延迟 `AttributeSet::consume` 提交，本 Tick 已花记录避免同 Tick 超支。
- 失败、取消、打断、死亡、despawn 与隔离释放未提交预留并清理周期调度；已提交消耗不自动退还。周期技能 `PeriodicAbility` 先支付周期消耗，成功后再执行周期效果；消耗失败以 `ResourceDepleted(AttributeId)` 打断并清理。
- 生命期效果绑定 `AbilityEffectBinding` 支持 `Start` / `Execute` / `Recover` / `End` / `Stop` / `Periodic` 触发、施法者/目标选择与 `remove_on_end`，经内部绑定索引跟踪并通过 `EffectEvent` 更新/清理，覆盖孤立绑定与死亡/despawn/隔离清理。
- 补充消耗分层预留/提交/回滚、周期顺序与失败打断、绑定清理、死亡/despawn/隔离以及 `ActorEvent::CancelAbility` 映射测试。

## v2.5.1 — Unified Requirements, Failure Reasons and Control Requests (crate `0.1.0`)

- 统一新释放校验：标签要求（`required_all` / `required_any` / `blocked`，沿用 `TagSet` 继承）、属性阈值（`AtLeast` / `GreaterThan` / `AtMost` / `LessThan` 与 `percent_of_max`）、权限/状态机状态及目标策略（`required` / `allow_self` / `require_alive`）；失败以 `GameplayAbilityEventKind::Rejected(AbilityFailureReason)` 结构化发布，原因细分到 `MissingRequiredTag`、`BlockedTag`、`AttributeRequirementNotMet`、`ResourceInsufficient`、`OnCooldown`、`GlobalCooldown`、`InvalidTarget`、`TargetExpired`、`RequestExpired`、`DuplicateOrder` 等。
- 区分新释放与控制请求：施法者已持有同一活跃技能且现有状态机允许重复转移（充能释放、引导停止、开关关闭）时，控制请求绕过冷却、消耗、标签、属性与目标检查并走既有重复转移；引导/开关控制经 `Recovering` 正常完成。普通技能活跃期间的新请求以 `StateNotAllowed` 拒绝。
- 请求支持 `target` 与 `expires_tick`；同 Tick 多请求按 `(actor, order)` 确定性处理，重复 `(actor, order)` 原子拒绝。补充失败原因、目标策略、属性百分比、同 Tick 确定性与控制请求测试。

## v2.5.0 — Optional Gameplay Ability Layer (crate `0.1.0`)

- 新增可选 Cargo feature `ability-gameplay = ["attributes", "tags", "effects"]`（不进入 `default`，包含在 `full` 中）、`GameplayAbilityPlugin` 与 `src/ability_gameplay/` 模块；feature 关闭或技能未声明 Gameplay 定义时不产生行为与开销，既有技能保持兼容，`GameplayAbilityState` 仅惰性附加到发起过 Gameplay 请求的 Actor。
- 现有单一技能状态机与 `AbilityId` 直接关联 Gameplay 定义，不引入第二套技能生命周期；共享只读 `GameplayAbilityRegistry`，按 Actor/施法实例绑定 `ActionInstanceId` 维护运行时状态。Rust `GameplayAbilityBuilder` 经 `ActorBuilder::gameplay_ability(s)` 接入，JSON 支持 manifest `gameplay_ability_files`（别名 `gameplay_files` / `ability_gameplay`）与片段内 `gameplay_abilities`，两者解析/校验一致。
- 请求/事件模型 `GameplayAbilityRequest`、`GameplayAbilityEvent` / `GameplayAbilityEventKind`（`Started`、`Executed`、`PhaseChanged`、`Finished`、`Interrupted`、`CostCommitted`、`CooldownStarted`、`EffectTriggered`、`Rejected`）绑定动作实例，覆盖生命周期与控制结果；`ActorEvent::CancelAbility` 映射到活跃动作取消。
- 新增独立验收数据 [assets/gameplay/](assets/gameplay/) 与可运行示例 [examples/gameplay_abilities.rs](examples/gameplay_abilities.rs)（`cargo run --locked --example gameplay_abilities --features ability-gameplay`），以及 [tests/ability_gameplay.rs](tests/ability_gameplay.rs) 覆盖构建校验、JSON/Builder 等价、旧行为兼容、串行/并行确定性、即时/施法与冷却/效果/要求/控制流程。

## v2.4.8 — Dynamic Effect Scheduling Regression Fixes (crate `0.1.0`)

- 调度器热路径重构：`EffectSchedule` 改用槽位索引（`slots: Vec<Option<LiveSlot>>` + 空闲槽复用）、`buckets: BTreeMap<u64, Vec<usize>>`、槽位化的 `live_index`/`by_target` 与非加密 `FastMap` 哈希；桶向量经 `bucket_pool` 复用，`take_due_into` 直接按槽位修复索引并归还桶缓冲，`by_target` 在上一个目标项移除后删除空条目。新增内部 `reschedule`/`reschedule_all` 快速路径，刷新只更新槽位内截止 Tick/代次并移动桶项，保持 `live_index` 键、`by_target` 顺序及 `pending/live/stale` 记账不变。
- 刷新与权限校验去重：刷新路径改用 `reschedule_all`；权限校验改为借用 `EffectPermissions` 字段调用 `ActorRuntime::validate_permission_lists`，不再在验证阶段构造/克隆 `PermissionSource`，仅在提交 `CapabilityUpdate::Set` 时构造一次。
- 内存与分配：`TagContribution.tags` 改为内联 `SmallVec<[TagId; 2]>`（公开字段语义与切片访问保持不变）；延迟权限移除缓冲条目容量在冲刷后归还；无施加者实例移除不再查询施加者索引。
- 基准修正与配对测量：拆分 `poison_synchronized` 与 `poison_staggered`（不改变游戏周期定义）；修正原 `long_refresh` 只施加不刷新的缺陷，拆为真实刷新的 `long_refresh` 与空闲对照 `long_duration_idle`，长周期场景至少采样 10,000 Tick；CSV 增加基于 `EffectPerfStats` 的分阶段耗时列；新增 [scripts/effect_perf_ab.sh](scripts/effect_perf_ab.sh) 在同一主机交替执行 v2.4.6/v2.4.7/v2.4.8 Release 二进制并输出带 `rep,label` 前缀的配对 CSV。
- 回归测试：新增调度器槽位/桶/目标顺序不变量与 `reschedule` 行为单元测试、`TagContribution` 两个标签内联且第三个溢出的测试，以及 10,000 Tick `long_refresh` 下截止索引与待处理数量稳定的集成测试。万实体配对结果与分阶段归因见 [PERFORMANCE.md](PERFORMANCE.md)。

## v2.4.7 — Gameplay Effect Performance & Runtime Hardening (crate `0.1.0`)

- 性能观测：新增 `perf-effects = ["effects"]` feature、公开资源 `EffectPerfStats`（生命周期、截止处理、请求排序、校验、应用、移除、执行、权限、压缩与属性结算各阶段纳秒耗时）和 `EffectCounters`（应用/移除/刷新/叠层/周期/拒绝、生命周期扫描、截止处理与压缩次数）。未启用 `perf-effects` 时计时标记编译为空操作，资源类型仍可用于工具读取；示例压测可使用 `full` 或显式 feature 独立构建。
- 模块拆分：`src/effects/` 将权威运行时按职责拆为 `application`、`dispatch`、`validation`、`lifecycle`、`contribution`、`periodic`、`scratch`（与既有的 `scheduler` / `metrics` / `plugin` 并列），保持公开类型、事件、请求顺序与既有语义不变。
- 缓冲区复用：`ActiveEffect::modifier_sources` 改为内联 `ModifierSources = SmallVec<[SourceToken; 2]>`（crate 根与 prelude 导出）；`EffectScratch` 资源通过 `World::resource_scope` 复用请求、截止项、移除与目标缓冲；属性结算新增 `AttributeSet::recalculate_into(&mut Vec<AttributeChange>)` 并由插件用 `Local` 缓冲复用；多 `Execution` 原子提交改用 `ExecutionScratch` 记录资源写入并通过 `set_base` 一次提交，不再克隆整份 `AttributeSet`；`EffectSchedule::take_due_into` 复用到期缓冲。
- 增量截止记账：`EffectSchedule` 为每个 `(target, instance, kind)` 维护 `live_index` 并按实体维护 `by_target` 索引；刷新/重插物理替换旧活跃截止项、移除实例 O(1) 取消，`take_due_into`、`compact`、`remove_entity` 与新增 `remove_entities` 增量维护 `pending/live/stale`；新增公开 `pending()/live()/stale()` 与 `remove_entities`。`compact_effect_schedule_if_needed` 直接读取增量 `live()`，不再全扫 `ActiveEffects`；高频刷新不再在队列中积累失效代次（`stale_deadlines` 接近 0）。
- 批处理生命周期与实体移除：dispatcher 串行与并行提交统一收集本 Tick 死亡目标，经 `ActorEffects::take_deaths_into` 交给生命周期清理；`InstigatorIndex` 反向索引记录施加者到可移除效果实例的映射，施加者标记组件在 despawn 时入队丢失事件并确定性排序清理；`ActiveEffects` 插入钩子以精确 `(Entity, EffectInstanceId)` 排队校验，`PendingEffectCleanup` 记录实例级失效/丢失事件，支持直接移除并同 Tick 重插组件时不误删新实例；丢弃钩子改为 `take_instances` 搬移实例，保持 `ActiveEffects` 移除后立即清空 `EffectSchedule.pending()` 并完整撤销贡献。正常 Tick 不再全扫所有 `ActiveEffects`，仅在注册表替换/首次建立索引时兜底全量校验；清理顺序与缺失定义、死亡、施加者丢失策略保持既有语义。
- 差分与压测：`tests/effects.rs` 新增 `incremental_deadline_counts_match_full_scan`、`lifecycle_index_matches_reference_model`、`mass_despawn_leaves_no_schedule_references`、`reinsert_active_effects_preserves_new_instances`、`execution_scratch_matches_clone_reference` 与 `schedule_compaction_preserves_event_order` 回归测试；`examples/effect_perf.rs` 在原有 7 个场景外新增 `idle_permanent`、`sparse_updates`、`mass_despawn`、`mass_death`、`instigator_loss`、`multi_execution`、`long_refresh`、`mass_dispel` 与 `component_reinsert`，`stale_deadlines` 直接读取调度器增量统计。500/1000 与 10,000/500 Release 结果及分阶段数据记录见 [PERFORMANCE.md](PERFORMANCE.md)。

## v2.4.6 — Stability Fixes (crate `0.1.0`)

- 直接移除 `ActiveEffects` 组件时，丢弃钩子现在会完整撤销该实体全部效果贡献：移除每个修饰器子来源与标签/权限主来源、清理 `EffectSchedule` 中该实体的截止项与 `DeferredPermissionRemovals` 条目，并发送权限撤销消息，不再留下不可追踪的残留修饰器、标签或权限。新增 `removing_active_effects_revokes_all_contributions` 回归测试。
- 重复 `ActorOrder` 确定性拒绝：同一目标上相同 `(target, ActorOrder)` 的请求组整体跳过，Apply 请求按 `(effect, instigator)` 稳定排序并发布 `Rejected(EffectError::DuplicateOrder)`；新增 `EffectError::DuplicateOrder` 及不同到达排列一致性和同组 `Clear` 被跳过测试。
- 新增 `PeriodFailurePolicy { Remove, SkipAndContinue }`（默认 `Remove`）并挂到 `PeriodPolicy.failure_policy`；定时执行失败会发布 `Rejected(error)`：`Remove` 在 PreCollect 以 `Removed(Cleanup)` 移除实例，`SkipAndContinue` 推进 `next_period_tick` 并在到期前继续调度且不发布 `PeriodExecuted`。新增缺少 `AttributeSet` 后重新挂载的生命周期测试与 JSON `period.failure_policy` 配置（`Remove`/`SkipAndContinue` 及 snake_case 别名）。
- 新增 `ExecutionScaling { Fixed, PerStack }`（默认 `Fixed`）与 `EffectDefinition.execution_scaling` / Builder `.execution_scaling` / JSON `execution_scaling`（含 snake_case 别名）。`PerStack` 将 `Consume`/`Restore` 数量乘以层数：Instant 为 1，`execute_on_apply` 为叠层后的层数，周期执行为当前层数；构建期检查最大层数缩放有限，运行期拒绝非有限缩放值。叠层路径在修改前预检修饰器与执行，提交失败会回滚修饰器变化且不推进层数/刷新事件，并新增 Fixed/PerStack 周期与施加时伤害测试。
- 新增自适应截止队列压缩：`EffectSchedule::compact` 按实例、定义、代次与 Tick 保留活跃截止项；插件在 `pending > 4096 && pending > live_deadlines * 4` 时安全移出调度表并压缩。高频刷新长跑测试验证待处理项有界且效果语义不变；500 Actor/100 采样下 `high_frequency_refresh` 待处理/失效截止从 v2.4.5 的 55,500/55,000 降至 4,000/3,500，`mixed_combat` 从 57,000/55,000 降至 7,000/5,000。
- 新增 10,000 Actor/50 采样性能场景数据并记录于 [PERFORMANCE.md](PERFORMANCE.md)；新增同 Tick 多个 Apply/Replace/Dispel 全排列一致性测试、JSON 新字段验收测试与 `PerStack` 构建校验。生命周期事件驱动索引和 `plugin.rs` 子模块拆分当时作为 P3 后续优化项，已由 v2.4.7 完成。

## v2.4.5 — JSON, Acceptance & Effect Performance (crate `0.1.0`)

- manifest 新增 `effect_files`：模块 `src/assets/mod.rs` 解析效果定义并将属性、标签、能力、状态与权限名称在加载阶段解析为强类型 ID；时长/周期支持 Tick 与毫秒（向上取整且拒绝零），`stacking`、`scope`、`modifiers`、`executions`、`granted_tags`、`effect_tags`、`requirements`、`permissions` 与 `cleanup` 均带校验和路径化错误。
- 新增演示数据 `assets/demo/effects.json` 与 `assets/demo/effect_tags.json`（`freeze`、`poison`、`flame_sword`）；[examples/gameplay_data.rs](examples/gameplay_data.rs) 改为纯 JSON 效果驱动的完整验收场景：双来源冰冻与单元解除、毒叠加/净化、自然到期、装备卸下恢复与已造成伤害保留，不包含专用 Rust 效果系统。
- 扩展 [tests/effects.rs](tests/effects.rs)：JSON 验收、独立来源、同属性多修饰器、周期半开区间、刷新代次与旧截止忽略、叠层上限/作用域/刷新、层级净化、到期与移除同 Tick、死亡与施加者清理策略、目标 despawn、单 Tick 控制权限延迟移除、原子拒绝、构建校验、随机动作参考模型差分及串/并行分发一致性测试。
- 新增 [examples/effect_perf.rs](examples/effect_perf.rs) 基准，覆盖 baseline、permanent_gear、buffs、poison、same_tick_expirations、high_frequency_refresh 与 mixed_combat，报告 P50/P95/P99、每 Tick 分配次数/字节、活跃效果/来源/存储、待处理与惰性过期截止数量；基线与优化结果见 [PERFORMANCE.md](PERFORMANCE.md)。
- 热路径优化：移除 `AttributeSet::remove_source` 中每次调用的 `FixedBitSet` 临时分配；`EffectPlugin` 清理、截止处理、刷新、叠层匹配与移除路径不再克隆 `ActiveEffect`/定义/整份实例集合，减少热路径 `Vec` 分配，单执行与校验增加无克隆快速路径，并只为早于到期的周期安排截止项。v2.4 baseline 与优化后采样均记录在 `PERFORMANCE.md`。

## v2.4.4 — Filtering, Dispel & Lifecycle Cleanup (crate `0.1.0`)

- 增加 `EffectRequirements`（`required_tags` / `blocked_tags`）在应用时过滤与免疫；不满足时以 `Rejected(RequirementsNotMet)` 原子拒绝。
- `Dispel { query }` 使用 `effect_tags` 做层级匹配（命中效果标签或其祖先标签即可净化），`Clear` 移除全部活跃效果；`effect_tags` 与 `granted_tags` 分离，前者用于识别/净化，后者通过主 `SourceToken` 授予目标标签。
- 统一清理路径覆盖自然到期、手动移除、净化、替换、目标死亡、施加者丢失与目标 despawn；`EffectCleanup { on_death, on_instigator_lost }` 可按效果配置 `Remove` / `Keep`（默认 `Remove`），分别产生 `TargetDied` / `InstigatorLost` 原因；`ActiveEffects` 丢弃钩子清理调度与延迟权限。

## v2.4.3 — Stacking (crate `0.1.0`)

- 实现 `StackingPolicy::{Independent, Refresh, Replace, Stack { max_stacks, refresh_duration }}` 与 `StackScope::{ByTarget, ByInstigator}`。
- Refresh 仅刷新到期并保持周期节奏；Replace 先移除匹配实例再应用；Stack 按上限封顶，`Add`/`AddPercent` 按层数线性缩放、`Multiply` 按层数次幂、`Override` 不缩放，标签与权限只贡献一次。
- 叠层变化原地更新每个修饰器子来源，避免重复标签/权限并保持 Override 排序稳定；发出 `Refreshed` / `StackChanged` / `Removed(Replaced)` 事件。

## v2.4.2 — Periodic Execution, Deadlines & Generations (crate `0.1.0`)

- 实现 `PeriodPolicy` 与 `EffectSchedule` 截止队列（按 Tick 分桶，`Expire` 先于 `Period`，按 `(target, instance)` 稳定排序）；半开区间 `[start_tick, expire_tick)`，到期 Tick 不执行周期。
- 每次刷新/替换递增实例代次，截止项携带代次并在处理前校验；旧截止项惰性忽略，仅在早于到期时调度下一周期；`Period` 执行 `EffectExecution::{Consume, Restore}` 并只在存续期间更新 `next_period_tick`。
- 明确同 Tick 确定性顺序：生命周期清理 → 自然到期 → 周期执行 → 有序请求 → 贡献更新 → 属性结算；新增 `EffectEventKind::{PeriodExecuted, Refreshed, ...}`。

## v2.4.1 — Source Tokens, Modifiers, Tags & Permissions (crate `0.1.0`)

- 每个活跃效果使用主 `SourceToken`（标签与权限）及每条修饰器独立的子 `SourceToken`（由 `ExtensionIdAllocator::allocate_source_token_allocator()` 分配的命名空间生成），移除或刷新单个效果不会撤销其他来源的贡献。
- `EffectModifier` 复用属性模块 `ModifierOp` 管线并保持 `(priority, source)` 顺序稳定；修饰器为可逆持续贡献，`Execution` 为不可回滚的永久变化。
- 标签与权限接入核心消息：`granted_tags` 通过 `TagSet` 主来源授予；`EffectPermissions` 生成权限来源并在下一 Tick `Dispatch` 生效；在 `PreCollect` 到期且 `now <= start_tick + 1` 的控制效果延迟权限移除到本 Tick `ApplyEffects`，保证至少一次受限分派。

## v2.4.0 — Gameplay Effect Registry & Core Lifecycle (crate `0.1.0`)

- 新增可选 feature `effects = ["attributes", "tags"]`，包含在 `full` 中但不进入 `default`；新增 `src/effects/{id,definition,builder,registry,instance,active,request,execution,stacking,scheduler,plugin,error}.rs` 模块与根/prelude 导出。
- 引入 `EffectId`、`EffectInstanceId`、`EffectDefinition`、`EffectRegistry` / Builder、`ActiveEffect` / `ActiveEffects`、`DurationPolicy::{Instant, Duration { ticks }, Infinite}`、`EffectModifier`、`EffectExecution`、`StackingPolicy`、`StackScope`、`EffectRequest` / `EffectCommand::{Apply, Remove, Dispel, Clear}`、`EffectEvent` / `EffectEventKind`、`EffectError` 等类型。
- `EffectPlugin` 接入 `ActorSet::PreCollect` / `ApplyEffects`，自动补装 `AttributePlugin` / `TagPlugin`、登记消息与调度资源并预留来源命名空间；`ActorBuilder::effects(..)` 与 `ActorRuntime::effect_registry()` / `effect_id(..)` 支持运行期访问。
- 构建期校验与原子应用/移除、幂等 `Remove`、未知 ID 与缺失组件拒绝；`Instant` 单次执行且不创建持久实例；`ActiveEffects` 组件与现有 `ActorEffects` 结果视图保持独立。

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
