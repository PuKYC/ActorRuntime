# Actor Runtime v2

基于 Bevy 0.19 和 plusthree 0.1.9 的 Actor 状态机。一个 World 中的 Actor 共享同一份只读 Machine，各自持有 Snapshot；Alive 内的移动、动作、姿态是三个状态机并行区域。ECS 默认串行分发，可选择在不同 Actor 之间并行。

## 运行

当前 package version 为 `0.1.0`，对应内部架构里程碑 v2.6.1（Restoration Correctness & Hardening）；版本对应关系与变更记录见 [CHANGELOG.md](<CHANGELOG.md>)。

使用 Rust 1.95.0（由 [rust-toolchain.toml](<rust-toolchain.toml>) 指定）。示例无窗口，也不需要实时帧循环。依赖 `plusthree` 0.1.9 的发布清单声明 MSRV 1.98；[vendor](<vendor>) 中的本地副本只调整 MSRV 元数据并去掉下游不构建的示例/测试声明，内核源码保持不变，通过 [Cargo.toml](<Cargo.toml>) 的 `[patch.crates-io]` 启用。

```sh
cargo run --locked --example demo
cargo run --locked --example gameplay_abilities --features ability-gameplay
cargo run --locked --example gameplay_showcase --features ability-gameplay
cargo run --locked --release --example gameplay_perf --features ability-gameplay -- 1000 10
cargo test --locked
cargo test --locked --no-default-features
cargo test --locked --features parallel-dispatch
cargo test --locked --no-default-features --features parallel-dispatch
cargo test --locked --no-default-features --features effects
cargo test --locked --no-default-features --features ability-gameplay
cargo test --locked --all-features
cargo test --locked --doc
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
```

[demo.rs](<examples/demo.rs>) 从 [manifest.json](<assets/demo/manifest.json>) 加载一张图，在两个固定 Tick 中驱动三种 Actor：鸟飞行并攻击，玩家奔跑并重击，鱼游泳。`attack` 和 `heavy` 都是零时长 `Channel`：首次请求开始并保持，再次请求同一技能进入 `Recovering` 并完成；重击结束后，玩家的速度恢复到仍保持蹲伏时的倍率。typed Builder 原型和 JSON 版本运行[同一套行为测试](<tests/runtime.rs>)，其中包含 1,024 个 Actor 的权限隔离测试；这不是性能基准。实测延迟、内存、分配次数和复现命令见[本机 Release 压测](<PERFORMANCE.md>)。

## 扩展与无 JSON 构建

Attribute、Effect、Tags 等可选模块通过 Bevy 组件、资源和 [`ActorSet`](<src/dispatcher/plugin.rs>) 阶段接入，不需要修改核心调度器。固定 Tick 的完整时序、各阶段可见的数据、消息延迟规则、Actor 生命周期语义、同阶段插件的 Bevy `SystemSet` 排序方式，以及无 JSON 时的公开 Rust Builder 用法，见[扩展运行时](<EXTENDING.md>)。可直接运行的扩展示例是 [custom_plugin.rs](<examples/custom_plugin.rs>) 和验收用冰冻插件 [freeze_plugin.rs](<examples/freeze_plugin.rs>)；阶段顺序与反馈延迟由 [extensions.rs](<tests/extensions.rs>) 回归，生命周期时序由 [lifecycle.rs](<tests/lifecycle.rs>) 回归，多插件组合见 [composition.rs](<tests/composition.rs>)，随机事件序列及串并行差分见 [randomized.rs](<tests/randomized.rs>)。

扩展公共 API 的补充：`ActorProducer` 为每个逻辑生产者维护单调序号并直接生成 `ActorOrder`；`ExtensionIdAllocator::allocate_source_token_allocator()` 为需要在运行时动态创建权限来源的插件预留互不相交的 `SourceToken` 命名空间，插件只需持有自己的 `SourceTokenAllocator`，分配结果不依赖 Bevy 系统调度顺序。`ActorSet` 标记为 `#[non_exhaustive]`，旧代码若对它做无通配符的穷举 `match` 需要补 `_ =>`，作为 Bevy `SystemSet` 使用则不受影响。

默认启用 `assets-json`、`attributes`、`tags`；`effects`（依赖 `attributes` 与 `tags`）和 `ability-gameplay`（依赖 `attributes`、`tags` 与 `effects`）是独立可选模块，包含在 `full` 中但不进入 `default`。关闭默认 feature 后，JSON 加载器及其依赖不会编译，但 `ActorBuilder`、typed 图、`spawn_actor` 和 `ActorRuntimePlugin` 仍可用；[tests/builder.rs](<tests/builder.rs>) 覆盖这条路径，未启用 `ability-gameplay` 或未声明 Gameplay 定义的技能始终保持原有行为。

## Runtime Parts 与恢复（v2.6.1）

`actor_runtime::parts` 提供逻辑状态的只读访问和独立的 Rust 数据。宿主负责存储格式、版本迁移、稳定实体 ID 和定义版本匹配。运行时 ID 仅在相同编译定义下有意义；`machine_id` 相同并不能保证定义相同。无需开启 JSON 或 serde。

```rust
use actor_runtime::{prelude::*, prototype};
use bevy::prelude::*;

let setup = || {
    let mut app = App::new();
    app.insert_resource(prototype().unwrap()).add_plugins(ActorRuntimePlugin);
    app
};
let mut src = setup();
let player = src.world().resource::<ActorRuntime>().archetype_id("player").unwrap();
let old = spawn_actor(src.world_mut(), player).unwrap();
src.world_mut().write_message(ActorMessage {
    target: old,
    order: ActorProducer::new(8).next_order(),
    event: ActorEvent::Move,
});
src.world_mut().run_schedule(Last);
let parts = WorldParts::capture(src.world()).unwrap();
let saved = parts.try_map_entities(|e| (e == old).then_some(42_u64).ok_or(e)).unwrap();

let mut dst = setup();
let new = dst.world_mut().spawn_empty().id();
let mapped = saved.try_map_entities(|id| (id == 42).then_some(new).ok_or(id)).unwrap();
let plan = mapped.prepare(dst.world_mut()).unwrap();
assert_eq!(plan.apply().actors, 1);
dst.world_mut().run_schedule(FixedUpdate);
assert_eq!(dst.world().resource::<ActorEffects>().tick(), 1);
```

- 在 `FixedUpdate` 之外调用 `capture`，最好在 `Last` 收取消息后。未读取的请求返回 `PendingExternalMessages`，等待正常收取后再试。已收取的 Actor/权限消息按分发规则跳过已销毁或已移除 `ActorInstance` 的目标；仍有 Actor 的目标若收到无效事件或权限来源，捕获返回 `InvalidInbox`。进行中的技能授权、绑定回执及清理工作不能跨边界恢复。隔离 Actor 不支持导出。
- `try_map_entities` 只转换引用。分发按目标 `Entity` 排序；反向映射会改变跨 Actor 输出顺序，也可能影响依赖该顺序的结算。需要逐 Tick 复现时应保留目标的相对 `Entity` 排序，并保持宿主输入及顺序一致。
- 目标运行时需在 Tick 0，使用相同定义、插件顺序、固定步长及命名空间，且没有已安装的运行时组件。先创建所有目标实体（包括外部引用），再映射每个引用。`prepare` 独占借用 World，校验失败或丢弃计划不会写入。`apply` 期间宿主观察器不得销毁目标或修改运行时。可用 `restore` 合并这两步。
- 捕获包含已挂载的属性、标签、效果及技能组件，也包括非 Actor 目标。保留源令牌及计数器；宿主手动分配的令牌应避开插件保留区间。效果贡献只恢复一次，冷却由受保护的效果实例重建。不会重放技能费用、周期执行或上次 Tick 输出。`ActorInstance::from_parts` 只构造独立组件，安装定时器和跨实体绑定请使用完整的 World API。
- `cargo run --release --features full --example parts_perf -- 10000 30 10` 分别测量捕获、映射、准备与安装；第三个参数指定 Gameplay 每个 Actor 的效果总数（含冷却）。只有显式调用 Parts API 才会扫描 World。
- `cargo test --release --features full --test restoration -- --include-ignored` 包含 128 Actor / 10,000 Tick / 100 次恢复的固定种子差分测试。

## 持续性能基准

[GitHub Actions 性能工作流](<.github/workflows/performance.yml>)在 PR 中配对测试基线与候选版本，推送到 `main` 时记录该版本，也可手动触发。在 Actions → Performance 的 Summary 查看延迟与分配，下载 Artifact 查看每次运行的 CSV。[测试口径与本地复现](<PERFORMANCE.md#github-actions-持续性能基准>)。

[CI](<.github/workflows/ci.yml>)除多组 feature 组合（默认、无默认、并行、effects、ability-gameplay、ability-gameplay+parallel-dispatch、all-features）的测试与 Clippy 外，还运行文档测试（README 与 EXTENDING 中的可运行示例）、`cargo doc -D warnings`、可运行示例以及 Rust 1.95.0 最低版本检查。

## 接入 Bevy

1. 注册 Rust Action / Guard，然后用 `load_actor_runtime` 读取 JSON（或用 `prototype()` 直接创建演示图）。把返回的 `ActorRuntime` 插入 World，安装 `ActorRuntimePlugin`，用 `spawn_actor` 创建实例。
2. 在 `ActorSet::Collect` 中发送定向的 `CapabilityMessage` 和 `ActorMessage`。每个 Tick 内，同一实体、同一消息类型按 `(producer, sequence)` 升序处理；撞键的一组消息全部拒绝，不取先到的一条。宿主在构建 App 时从 `ExtensionIdAllocator` 为每个生产者分配固定的 `producer`，生产者自己维护单调 `sequence`。
3. 每个 Actor 先合并当 Tick 的权限更新，再处理到期定时器，最后处理普通事件。定时器同截止 Tick 按调度顺序处理，触发前复核代次。持续行为在 `ActorSet::Simulate` 读取 `ActorInstance` 的最终意图；一次性通知和诊断可在 `ActorSet::ApplyEffects` 读取 `ActorEffects`。从后两阶段发出的消息留到下一 Tick。动作生命周期通知明确区分四种语义：`ActionStarted` 表示新实例创建，`ActionPhaseChanged` 表示同一实例切换阶段，`ActionExecuted` 表示技能到达执行阶段且每个实例只报告一次，`ActionStopped` 表示实例终止并携带终止时的阶段。`Instant` 会在请求的同一 Tick 内依次发出开始、执行和终止通知，不再因为前后意图相同而丢失执行通知。实例 ID 在同一 Actor 上永不复用，过期的内部阶段或完成事件不会推进或结束新的动作实例。

装备或 Buff 各用自己的 `SourceToken`（由 `ExtensionIdAllocator::allocate_source_token()` 集中分配，或由宿主划分不相交范围）。移除一个来源不会撤销其他来源的禁止；活动状态与当前技能定义也只贡献自己的限制。可回退状态失去权限时，先更新 Snapshot 中的权限，再执行回退并重新计算；技能所需能力被撤销时，`executes_ability` 状态回退并释放该技能的阻断与修饰。若协调超限、内核报错或 Action 返回 `Err`，隔离该实例并取消其定时器，不影响其他 Actor。Action / Guard 的 `panic` 不在隔离保证内；库不捕获它，也不保证捕获后能安全继续分发。

`ActorRuntime` 是只读资源。移除（包括 `World::resource_scope` 临时移出）或替换它，会立即隔离其现有实例，清理 Snapshot、定时器及未发布的初始通知。即使插回同一个 Runtime，旧实例仍保持 `fault()`，不再处理消息；需要重新调用 `spawn_actor` 创建实例。`take::<ActorInstance>()` 视为卸载，取出的实例即使插回原实体也不能恢复运行。不要用可变组件借用直接交换实例；`ActorEffects` 由插件维护，宿主应只读，不应移除或替换。

### 启用跨 Actor 并行

在依赖中加入 `features = ["parallel-dispatch"]`，然后在装插件时或之后设置：

```rust
# use bevy::prelude::*;
# use actor_runtime::{ActorDispatchMode, ActorRuntimePlugin};
#
# let mut app = App::new();
# #[cfg(feature = "parallel-dispatch")]
# {
// app 已安装宿主插件，也已插入 ActorRuntime。
app.add_plugins(ActorRuntimePlugin)
    .insert_resource(ActorDispatchMode::Parallel { min_actors: 1_000 });
# }
```

- 使用宿主的 Bevy `ComputeTaskPool`（常规 `DefaultPlugins` / `MinimalPlugins` 已安装）。没有池、少于两个池线程，或本 Tick 不同收件目标数小于阈值（至少两个）时走串行；阈值不按 World 里生成的 Actor 数计。Wasm 保留串行。`ActorEffects::parallel_tasks()` 是本 Tick 提交的任务块数，0 表示未走并行分支。
- 同一 Actor 内仍顺序执行权限、定时器和事件。不同 Actor 共用只读 Machine，不共用 Snapshot；工作线程暂存输出，合并时按串行的实体顺序提交 Effect、诊断和定时器操作。自定义 Action / Guard 不得依赖跨 Actor 回调次序、线程身份或可变全局状态；跨 Actor 交互应在 Bevy 系统中通过消息协调。
- `parallel-dispatch` 会启用 Bevy 的多线程 Cargo feature，但插件不替换宿主的 executor。无数据冲突的其他 `FixedUpdate` 系统仍可由多线程 executor 调度并行；读本 Tick Actor 结果的系统仍应进入 `ApplyEffects` 或 `Simulate`。阈值请按自己的负载压测，不建议给稀疏 Tick 强制开启。

## 技能与共享执行状态

当技能直接映射为状态节点时，技能数量的增长会同步增加状态图规模、转换定义和维护成本。`ActorRuntime` 将技能内容移入独立注册表，通过共享执行状态管理互斥关系，通过模板管理时间行为，使状态图复杂度与技能内容数量解耦。该设计适用于具有相似生命周期的技能；拥有独立复杂控制流的行为仍可通过专用状态图表达。

- 技能内容存放在 `AbilityDef` 注册表（`spec`、`requires`、`blocks`、`modifiers`），不按技能数量扩展状态节点。状态图只保留一份共享执行状态（demo 中为 `actor.action.executing`，通过 `executes_ability: true` 标记）；该状态必须是原子状态并配置回退目标，增加技能只增加注册表条目，不增加状态节点。
- 公共请求事件统一为 `ActorEvent::RequestAbility(AbilityId)`；通过 `ActorRuntime::request_ability("name")` 在 API 边界解析名称。技能执行期间，当前 `ActionIntent` 携带技能 ID、实例 ID 和阶段，技能的 `blocks` / `modifiers` 只在该动作存活期间参与权限协调。
- 共享阶段为 `Preparing` → `Executing` → `Recovering`，阶段策略集中在 `AbilitySpec`（初始阶段、阶段时长、下一阶段、是否无限持续、重复请求转移），Adapter 只负责修改执行状态与调度定时器。模板决定行为：
  - `Instant`：请求后在同一 Tick 内立即完成。
  - `Cast`：按 `preparation` / `execution` / `recovery` 时长自动推进阶段；零时长阶段跳过。
  - `Charge`：从 `Preparing` 开始（零时长阶段跳过）；在 `Preparing` 再次请求同一技能会取消准备计时并进入 `Executing`，随后按时长自动推进。
  - `Channel`：进入 `Executing` 后保持；`execution` 为零时无限持续，直到再次请求同一技能进入 `Recovering`；非零时长会按 `execution` 自动进入 `Recovering`。
  - `Toggle`：进入 `Executing` 后保持，直到再次请求同一技能进入 `Recovering`。
- 重复请求仅在 `Charge/Preparing`、`Channel/Executing`、`Toggle/Executing` 生效；`Instant` / `Cast` 以及非释放阶段的重复请求会被忽略，也不能用另一个技能的请求替换当前技能。
- 零时长阶段不会创建定时器，会在同一宏步内立即推进；阶段推进仍按发生顺序发出 `ActionPhaseChanged`，若随后直接完成也会在同一 Tick 发出 `ActionStopped`。进入 `Executing` 时发出一次 `ActionExecuted`，准备阶段被中断的技能不会发出执行通知。
- 阶段推进与完成使用私有内核事件 `AbilityPhase` / `AbilityFinish` 和内部命名定时器；`ActorEvent` 不提供对应变体，也不能通过 `custom_event` 或 `Custom` 事件伪造。死亡、卸载或回退会取消技能计时器并清理动作意图。

## Gameplay Data Foundation（v2.3.3）

`attributes` 与 `tags` 是两个独立可选的数据模块，不侵入状态机内核，也不强制每个 Actor 挂载组件。二者在构建阶段解析名称并完成引用校验，运行时只使用强类型 ID。

- **Gameplay Tags**：`TagRegistry` 在构建期自动补全点分层级（`Damage.Magic.Fire` 会注册 `Damage` 与 `Damage.Magic`）。`TagSet` 区分显式标签与继承标签，维护每个来源的贡献计数：两个来源授予同一标签时，移除其中一个来源不会撤销标签；只有最后一个来源移除后标签才消失。授予与撤销直接借用注册表祖先切片，不产生临时列表分配。查询通过预编译的 `TagQuery` 完成。
- **Attributes**：`AttributeRegistry` 区分 `Stat` 与 `Resource`。`Stat` 使用固定修饰器管线 `Base → Add → AddPercent → Multiply → Override → Clamp`，修饰器按 `(priority, SourceToken)` 稳定排序，同优先级 Override 由较大的来源 token 胜出；`Resource` 只作为资源池，通过 `consume` / `restore`、上下限与动态 `max_attribute`（必须引用 Stat）结算，不接受修饰器（`apply_modifier` 返回 `AttributeError::NotStat`），需要用 `MaxHealth` 这类 Stat 影响上限。非有限值被拒绝，溢出饱和到有限 `f32`。同一来源对同一属性的重复设置会覆盖，`remove_source` 幂等；后续 Effect 若需同一逻辑来源对同一属性施加多个修饰器，应为每个修饰器分配独立子来源并分别撤销。`recalculate()` 无脏位时立即返回，有更新时分两阶段用可复用 scratch 位集先结算 dirty `Stat` 再结算 dirty `Resource`，不克隆 dirty 位集且每个阶段只遍历一次 dirty 位；上限降低时截断资源，之后提高上限不会自动补回。资源 `consume` / `restore` 是延迟批量修改，同一结算周期内的增减合并后在 `recalculate()` 统一截断一次；需要有序即时截断时应在操作之间结算，技能消耗判定应使用原子的 `try_consume`（不足时返回 `AttributeError::InsufficientResource` 且不修改状态；动态上限取当前已结算值，若同一 Tick 的待结算上限变更需立即参与判定，应先 `recalculate()`）；多资源原子提交使用 `try_consume_batch`，全部预检通过后一次性写入，任一失败不产生部分扣减。
- **Bevy 集成**：`AttributePlugin` 在 `ActorSet::PostEffects` 结算发生变更的脏组件并输出合并后的 `AttributeChanged` 消息；`TagPlugin` 提供标签模块入口。`ActorRuntime` 可携带两份注册表，也可把 `AttributeRegistry` / `TagRegistry` 单独作为只读 Resource 使用。纯数据 API 不依赖 Bevy 调度即可独立运行。
- **JSON 与示例**：manifest 支持 `attribute_files` / `tag_files`，对应 [attributes.json](<assets/demo/attributes.json>) 与 [tags.json](<assets/demo/tags.json>)；也可用 `load_attribute_registry` / `load_tag_registry` 单独加载。综合验收示例见 [gameplay_data.rs](<examples/gameplay_data.rs>)（v2.4 起使用 JSON Gameplay Effect 定义驱动装备攻击、双来源冰冻、叠加毒与解除），覆盖属性、标签、权限与生命周期协作；万实体属性与标签专项压测见 [data_perf.rs](<examples/data_perf.rs>)，结果见 [PERFORMANCE.md](<PERFORMANCE.md>)。

## Gameplay Effect System（v2.4.8）

`effects` 是建立在 `attributes` 与 `tags` 之上的可选持续效果模块（`effects = ["attributes", "tags"]`，不进入 `default`）：它把时长、周期执行、独立来源、叠加策略、效果标签、权限限制、净化与生命周期清理统一到数据驱动的 Effect 定义中，不需要为每种 Buff/Debuff/装备编写专门 Rust 系统。`EffectPlugin` 可自动安装缺失的 `AttributePlugin` / `TagPlugin`，从 `ActorRuntime` 或独立 `EffectRegistry` 资源读取构建期已解析为强类型 ID 的定义，并预留自己的来源 token 命名空间。

- **定义与实例**：`EffectDefinition` 使用 `id`、`ownership: EffectOwnership::{Public, Protected}`（默认 `Public`；`Protected` 跳过 `Dispel` / `Clear`，仍允许显式 `Remove` 与生命周期清理）、`DurationPolicy::{Instant, Duration { ticks }, Infinite}`、可选 `PeriodPolicy { ticks, execute_on_apply, failure_policy }`、`ExecutionScaling::{Fixed, PerStack}`、`EffectModifier`（复用属性模块的 `ModifierOp` 管线）、`EffectExecution::{Consume, Restore}`、`StackingPolicy::{Independent, Refresh, Replace, Stack { max_stacks, refresh_duration }}`、`StackScope::{ByTarget, ByInstigator}`、`EffectRequirements`、`EffectPermissions` 与 `EffectCleanup`。`effect_tags` 用于识别/净化效果，`granted_tags` 才是授予目标的标签；每条活跃实例保存在 `ActiveEffects` 组件中，记录唯一 `EffectInstanceId`、来源 token、`start_tick`、`expire_tick`、`next_period_tick` 与代次。
- **确定性时序**：插件系统进入 `ActorSet::PreCollect` 与 `ActorSet::ApplyEffects`，每 Tick 顺序为：清理失效/死亡/失去施加者的效果 → 自然到期 → 周期执行 → 按 `(target, ActorOrder)` 处理请求 → 更新可逆贡献 → 在 `PostEffects` 结算属性。生命周期为半开区间 `[start_tick, expire_tick)`，到期 Tick 不执行周期；新 Apply 在本 Tick 即生效。Refresh/重复施加保持 Override 排序稳定并物理替换活跃截止项（v2.4.7 起按 `(target, instance, kind)` 维护增量索引，v2.4.8 起以槽位与桶复用原地重排，高频刷新通常不积累失效代次）；代次校验继续作为处理截止项前的安全屏障，`EffectSchedule::compact` 仅在外部插入或旧状态残留失效项时兜底，按实例、代次与 Tick 自适应压缩。同一目标上重复 `(target, ActorOrder)` 的请求组会整体拒绝，Apply 请求按确定性顺序收到 `Rejected(EffectError::DuplicateOrder)`，结果不受到达顺序影响。
- **可逆修饰与永久执行**：Modifier 是持续的可逆贡献，每个修饰器使用独立子 `SourceToken`，移除/到期/替换/净化时完整撤销并恢复属性；`Consume` / `Restore` 执行的是已经发生的永久属性变化，清理时不会回滚；`ExecutionScaling::PerStack` 按当前层数缩放执行量（Instant 为 1，execute_on_apply 为叠层后的层数，周期执行为当前层数），非有限缩放值会被原子拒绝；`Instant` 只执行一次且不产生持久修饰器、标签或权限。周期执行失败按 `PeriodFailurePolicy::{Remove, SkipAndContinue}` 处理：均发布 `Rejected`，`Remove`（默认）以 `Cleanup` 移除实例，`SkipAndContinue` 跳过本次并在到期前继续调度下一周期且不发布 `PeriodExecuted`。属性/标签与权限仍使用主 `SourceToken`，多来源不会互相撤销。
- **叠加、标签与权限**：`Refresh` 只刷新到期（默认不重置周期节奏）；`Replace` 先移除旧实例再应用新实例；`Stack` 受上限约束，`Add` / `AddPercent` 按层数线性缩放，`Multiply` 按层数次幂，`Override` 不缩放，标签/权限只贡献一次；叠层时先按目标层数预检修饰器与执行，执行失败会回滚修饰器变化且不更新层数。权限通过核心 `CapabilityMessage` 写入并在下一 Tick `Dispatch` 生效；单 Tick 控制效果在 `PreCollect` 过期时延迟到本 Tick 的 `ApplyEffects` 再撤销权限，确保至少获得一次受限的分派机会。
- **请求、事件与原子校验**：宿主发送 `EffectRequest { target, order, command }`，命令为 `Apply` / `Remove` / `Dispel` / `Clear`；每个被调度器处理的请求都会产生唯一一条 `EffectReceipt`（携带 `target` / `order` / `tick` / `effect` / `instance` 与最终结果，包括重复键拒绝），生命周期变化则由独立的 `EffectEvent` / `EffectEventKind` 发布（与核心每 Tick 的 `ActorEffects` 结果视图区分）。未知 EffectId、目标/施加者缺失、缺少组件、目标已死亡或隔离、需求不满足等会以 `Rejected(EffectError)` 原子拒绝，不产生部分修饰器、标签或权限；`Remove` 对已不存在实例幂等。目标 despawn 或直接移除 `ActiveEffects` 组件都会通过丢弃钩子立即撤销该实体全部修饰器来源、授予标签、权限来源、调度截止与延迟权限条目；死亡、失去施加者和施加者 despawn 可按效果的 `on_death` / `on_instigator_lost` 策略配置 `Remove` 或 `Keep`。
- **JSON 与示例**：manifest 支持 `effect_files`，字段名在加载期解析并校验；周期支持 `failure_policy`（`Remove` / `SkipAndContinue`），效果支持 `execution_scaling`（`Fixed` / `PerStack`）。演示定义位于 [effects.json](<assets/demo/effects.json>)，效果识别标签位于 [effect_tags.json](<assets/demo/effect_tags.json>)（`freeze`：180 Tick 独立来源、授予 `State.Frozen`、禁止 walk/attack 并覆盖移速；`poison`：300 Tick、每 60 Tick 消耗生命、按施加者独立叠加至 5 层、可净化；`flame_sword`：无限穿戴，两条可逆攻击修饰器）。完整 JSON 验收场景见 [gameplay_data.rs](<examples/gameplay_data.rs>)：`cargo run --locked --example gameplay_data --features effects`。效果模块专测见 [tests/effects.rs](<tests/effects.rs>)，性能场景与基线见 [effect_perf.rs](<examples/effect_perf.rs>) 和 [PERFORMANCE.md](<PERFORMANCE.md>)（含 500/1000 与 10,000/500 采样、配对 A/B 与分阶段数据）；可选 `perf-effects` feature 启用 `EffectPerfStats` 分阶段耗时与 `EffectCounters` 操作计数，未启用时计时标记不产生开销。

版本演进：v2.4.0 注册表/Instant/时长/无限/Apply/Remove；v2.4.1 来源 token、修饰器、标签与权限；v2.4.2 周期、截止调度与代次；v2.4.3 叠加；v2.4.4 需求过滤/免疫、净化与死亡清理；v2.4.5 JSON 定义、完整验收示例、随机参考模型与串并行差分测试，以及性能基线与热路径优化；v2.4.6 直接移除组件撤销、重复 ActorOrder 原子拒绝、周期失败策略、按层执行缩放、截止队列自适应压缩与万实体压测；v2.4.7 分阶段效果 profiling 与分配计数、运行时模块拆分与缓冲复用、增量截止记账、事件驱动生命周期清理/施加者反向索引/实体批量移除、差分压力测试与万实体性能报告；v2.4.8 槽位化截止调度与刷新原地重排、借用式权限校验去重、`TagContribution` 内联标签存储、基准场景修正（周期毒同步/错峰、长时刷新/空闲拆分、分阶段列）与同主机配对 A/B 脚本。详细 API、JSON schema 与默认值见 [EXTENDING.md](<EXTENDING.md>) 的 Gameplay Effect System 章节。

## Gameplay Ability Layer（v2.5.11）

`ability-gameplay`（`ability-gameplay = ["attributes", "tags", "effects"]`，不进入 `default`、包含在 `full` 中）在现有状态机技能生命周期之上接入属性、标签、效果、权限与确定性调度，不引入第二套技能生命周期，也不复制已有存储或队列。源码位于 [src/ability_gameplay/](<src/ability_gameplay/>)，公共类型同时从 `actor_runtime::ability_gameplay`、crate 根与 `prelude`（feature 开启时）导出。

- **插件与构建**：宿主安装 `ActorRuntimePlugin` 与 `GameplayAbilityPlugin`（可自动补装缺失的 `AttributePlugin` / `TagPlugin` / `EffectPlugin`）。`GameplayAbilityRegistry` 与 fluent `GameplayAbilityBuilder` 在构建期把定义绑定到已有 `AbilityId` 并校验所有引用；`ActorBuilder::gameplay_ability(..)` / `gameplay_abilities(..)` 挂接到 `ActorRuntime`，JSON manifest 通过 `gameplay_ability_files`（别名 `gameplay_files` / `ability_gameplay`）或片段内 `gameplay_abilities` 声明，名称解析、校验与 Rust Builder 一致。未声明定义的技能保持旧的 v2.4 行为；`GameplayAbilityState` 仅惰性附加到发起过 Gameplay 请求的 Actor。
- **请求、事件与失败**：`GameplayAbilityRequest { actor, ability, order, target, expires_tick }`（可用构造器设置目标与过期 Tick）按 `(actor, order)` 确定性处理；`GameplayAbilityEventKind` 发布 `Rejected(AbilityFailureReason)`、`Started`、`Executed`、`PhaseChanged`、`Finished`、`Interrupted(AbilityInterruptReason)`、`CostCommitted`、`CooldownStarted`、`EffectTriggered` 与 `InternalError(AbilityInternalError)`。失败原因细化到 `UnknownAbility`、`ActorUnavailable`、`AbilityNotGranted`、`StateNotAllowed`、`MissingRequiredTag`、`BlockedTag`、`AttributeRequirementNotMet`、`ResourceInsufficient`、`OnCooldown`、`GlobalCooldown`、`InvalidTarget`、`TargetExpired`、`RequestExpired` 与 `DuplicateOrder`；打断原因包括 `Cancelled`、`Death`、`ResourceDepleted`、`TargetLost`、`CooldownBlocked`、`InternalError`、`StateLost` 与 `Replaced`。同一 Actor 同一 Tick 的多条新请求按顺序确定性处理，重复 `(actor, order)` 给出结构化拒绝；串行与并行分派结果一致。
- **新释放与控制请求（v2.5.1）**：新释放统一检查标签（`required_all` / `required_any` / `blocked`，继承层级由现有 `TagSet` 提供）、属性阈值（`AtLeast` / `GreaterThan` / `AtMost` / `LessThan`，支持 `percent_of_max` 按有效上限百分比）、权限与状态机状态、目标策略（`required` / `allow_self` / `require_alive`）与资源/冷却。施法者已持有同一活跃技能且该技能允许重复（充能释放、引导停止、开关关闭）时，请求视为控制请求，绕过冷却、消耗、标签、属性与目标检查；控制/引导/开关的重复请求经现有 `Recovering` 阶段完成，普通技能活跃期间的新释放被拒绝为 `StateNotAllowed`。
- **消耗与预留（v2.5.2）**：每个技能可声明多条资源消耗（`AttributeId`、数量、`CostTiming::{Start, Execute, Periodic, End}`）。创建施法时对 `Start` / `Execute` / `End` 消耗做预留；`Periodic` 消耗不在创建时预留或计入 `reserved()` / `committed()`，而是在每次周期到来时另行校验并支付（每次支付发布 `CostCommitted`）。`GameplayAbilityState::reserved(attribute)` 汇总未提交的非周期预留，`available()` 返回 `current - reserved`（下限 0），`committed()` 汇总已提交的非周期消耗。提交前重新校验资源，`Start` / `Execute` / `Periodic` / `End` 均聚合多资源并通过原子 `AttributeSet::try_consume_batch` 一次性提交，失败不产生部分扣减，并用本 Tick 已花记录避免同 Tick 超支。失败、打断、死亡、despawn、隔离会释放未提交预留；已被打断或死亡取消的技能不会自动退款已提交消耗。周期消耗在周期效果前支付，支付失败则按 `ResourceDepleted` 打断并执行清理。
- **执行提交一致性（v2.5.3 P0-2）**：`ActionExecuted` 只在动作实例仍有效、目标复核通过、`Execute` 资源与适用冷却复核通过并原子提交消耗后才发布 `Executed`、创建冷却/执行效果请求并初始化周期；提交前失败只打断并释放预留，不发布成功事件。重复或过期的动作实例通知按 `ActionInstanceId` 幂等忽略；支付成功后的目标免疫或效果拒绝保留已提交消耗与已确认冷却。效果请求与冷却请求均由 `EffectReceipt` 回执确认：冷却仅在回执 `Applied` 后发布 `CooldownStarted`，回执 `Rejected` 时报告 `InternalError` 并保留消耗后打断恢复。
- **冷却（v2.5.3）**：支持独立（`Independent`）、按标签共享（`Shared`）、类别（`Category`）与全局（`Global`）冷却，单个技能可声明多条同时存在的冷却规则，开始时机为 `CooldownStartTiming::{Start, Execute, End}`；打断保留已开始的冷却，未到时的冷却不会误触发；执行复核排除本施法已确认冷却，但期间出现的外部冷却会阻断执行。冷却实现为 `EffectOwnership::Protected` 的受保护时长效果（名称前缀 `__actor_runtime.ability_gameplay.cooldown.*`），显式 `Remove` 仍可移除，`Dispel` / `Clear` 会跳过受保护效果；同 Tick 多请求、冷却竞争与效果顺序保持确定性。
- **生命周期效果绑定与清理**：`AbilityEffectBinding` 在 `Start` / `Execute` / `Recover` / `End` / `Stop` / `Interrupt` / `Periodic` 触发点向施法者或目标施加 Effect，可选 `remove_on_end` 在技能结束时按稳定 `BindingId` 精确移除对应实例。`Interrupt` 只在非正常结束时触发一次（与 `Stop` 独立）；`remove_on_end` 仅允许 `Independent` 叠加策略，`Refresh`/`Replace`/`Stack` 的共享所有权在构建期拒绝，避免撤销时误删其他贡献。绑定通过 `GameplayBindingIndex` 的正向/实例反向索引维护，即时效果与已拒绝效果即时解除绑定，效果到期/外部移除/驱散/替换/目标销毁通过 `EffectEvent` 释放绑定；组件移除/despawn 通过 `GameplayAbilityState` 丢弃钩子清理，不再每 Tick 全量扫描。打断原因扩充为 `Cancelled`、`Death`、`ResourceDepleted(AttributeId)`、`TargetLost`、`CooldownBlocked(CooldownKind)`、`PermissionRevoked`、`InternalError`、`StateLost`、`Isolation`、`Despawned`、`Replaced`。
- **权威激活与重复订单（v2.5.3 P0-3/P1-1）**：只有经 `GameplayAbilityRequest` / `GameplayAbilityTargetRequest` 完整校验后生成的 `(actor, order, ability)` 一次性授权才能通过核心底层启动边界（串行与并行共用），直接 `ActorMessage` 无法绕过资源、冷却、标签与目标校验；授权按原始 `ActorOrder` 与 Tick 消费，不按 `(actor, ability)` 猜测，控制请求使用独立的 `Control { action }` 授权且不重复扣费/预留。同 Tick 同 `(actor, order)` 的 Gameplay 请求整组拒绝为 `DuplicateOrder`，与底层 `ActorMessage` 撞键时也整组拒绝且无业务副作用；未消费授权在 Tick 结束后清理。
- **完整目标与多目标（v2.5.5）**：新增 `AbilityTargetKind::{SelfTarget, Entity, Entities, Position, Direction}`、`AbilityTargeting`、`AbilityTargets` 与独立消息 `GameplayAbilityTargetRequest`（原单目标 `GameplayAbilityRequest` 保持兼容）；支持目标存在/组件（`TypeId`）/存活/隔离/自身/必需与禁止标签/最小最大数量/自定义验证函数，请求、执行、充能释放、周期与延迟效果阶段都复用目标复核。失效策略为 `Cancel` / `SkipInvalid` / `AllowEmpty` / `KeepPosition`，不合法组合（如 SelfTarget+SkipInvalid、Entity max>1、Position min>0）构建期拒绝。多目标按 Entity bits 稳定排序去重并过滤，只支付一次资源/冷却，每个目标独立产生效果请求与回执；位置/方向数据只做有限值/非零方向校验，不引入物理或渲染依赖。
- **事务与结束原因（v2.5.6）**：统一复用原子资源提交、执行前复核与 `EffectReceipt`；提交前失败只打断释放预留，提交后免疫/拒绝保留消耗与冷却。各生命周期阶段幂等：重复 `ActionExecuted`/`ActionStarted`/`ActionStopped` 不会重复扣费、冷却、效果或触发；旧实例通知不影响新实例。控制请求、Toggle 关闭和 Channel 停止不因当前冷却/普通条件失效；死亡、despawn、隔离、权限撤销分别映射为 `Death`/`Despawned` 或 `StateLost`/`Isolation`/`PermissionRevoked`。
- **查询与冷却管理（v2.5.7）**：新增只读 `GameplayAbilityQuery`（`availability`、`can_cast`、`resources`、`status`、`active_abilities`、`bound_effect_instances`、`cooldowns`）和 `CooldownQuery`（`is_on_cooldown`、独立/共享/类别/全局剩余、`entries`、`status`、`total_remaining`、`earliest_usable_tick`），查询复用正式校验但无预留、消耗、冷却或消息副作用；`GameplayCooldownIndex` 增量维护冷却记录并通过 `GameplayCooldownRequest`/`CooldownCommand` 提供确定性 Reset/SetRemaining/AdjustRemaining（含分类批量修改），`retime_effect_expiry` 原地重排受保护 Effect 调度并发布 `CooldownChanged`，普通 `Dispel`/`Clear` 仍跳过受保护冷却。配置校验补充未知引用、非有限值、重复冷却键、Instant 不兼容周期/Recover 触发、不可撤销共享绑定与非法目标策略组合。
- **稀疏调度与性能（v2.5.8）**：新增 `GameplayActivityIndex`（活跃/待处理/已花费 Actor 集合与按 `(due_tick, actor, action)` 排序的周期截止队列）和 `GameplayCooldownIndex`，消除每 Tick 全量扫描拥有 `GameplayAbilityState` 的空闲 Actor、全量周期 Job 遍历、全量冷却 Effect 遍历与全量绑定扫描；即时/已结束绑定不保留，长周期绑定随效果生命周期释放；修复 Effect 与 Gameplay scratch 资源每 Tick `remove_resource`/`insert_resource` 造成的持续内存增长，改为资源内缓冲复用。`examples/gameplay_perf.rs` 提供 10,000 实体规模可调专项基准（P50/P95/P99/max、每 Tick 分配调用/字节、活跃/待处理/失效截止、100,000 Tick 内存稳定性），`PERFORMANCE.md` 记录同机测量方法与当前结果。
- **稳定性验收（v2.5.9）**：`tests/ability_gameplay.rs` 新增随机操作不变量测试（技能启动/取消、资源变化、冷却修改、标签变化、效果施加、实体销毁重建）与串行/并行随机差分测试；`examples/gameplay_showcase.rs` 提供火球术、冲刺、持续治疗、格挡、蓄力攻击五个可运行示例。
- **最终验证与稳定化（v2.5.11）**：补充 TimerQueue、EffectSchedule 与 GameplayActivityIndex 周期堆的随机参考模型差分测试，新增跨 HashMap 随机种子的重复确定性测试、24 Actor / 1,500 Tick 长期混合负载测试与 128 Actor / 10,000 Tick `long_mixed_10k` 性能场景；新增内存布局报告测试（`memory_layout_report`），重跑 Effect / Dispatcher / Data 专项基准并与 v2.5.9 配对记录；未改变公开字段类型，冷却控制命令实现从 `plugin.rs` 拆分到 `cooldown.rs`。结果见 [PERFORMANCE.md](<PERFORMANCE.md>)。
- **性能正确性与热路径（v2.5.10）**：修正 `gameplay_perf` 的计时/预热/过期断言与双 Tick 口径，新增 game 与 harness 分配拆分、`ops/tick` 与 `game_alloc/op`、错峰/到期后冷却场景及 100,000 Tick 四段切片；`sync_actions` 生命周期后缀扫描改为每批 O(1) 预索引，冷却规则/Effect 索引在构建期预编译，请求/对账/回执/事件等缓冲复用 scratch 且不再克隆 `ActorEffects`；活动/冷却/绑定/截止索引改为保留容量 HashMap + 有序 `SmallVec`/索引最小堆与池化桶，关键存储内联 `SmallVec`，并移除稳定排序临时分配。同机配对 A/B 与 100–20,000 Actor 规模结果、剩余 `plusthree` 转换分配说明见 [PERFORMANCE.md](<PERFORMANCE.md>)。
- **JSON 与示例**：独立验收数据位于 [assets/gameplay/](<assets/gameplay/>)（`manifest.json`、`states.json`、`archetypes/`、`attributes.json`、`tags.json`、`effects.json`、`gameplay.json`），演示属性条件、共享/类别冷却、周期消耗与效果、目标策略和受保护效果清理；JSON 目标配置新增 `kind`（`entity`/`self_target`/`entities`/`position`/`direction`）、`min_targets`、`max_targets`、`invalidation`（`cancel`/`skip_invalid`/`allow_empty`/`keep_position`）、`required_tags`、`blocked_tags`，效果触发新增 `interrupt`。运行 `cargo run --locked --example gameplay_abilities --features ability-gameplay` 查看原 JSON 流程，`cargo run --locked --example gameplay_showcase --features ability-gameplay` 运行五种技能示例。专项测试见 [tests/ability_gameplay.rs](<tests/ability_gameplay.rs>)，覆盖构建校验、JSON/Builder 等价、旧技能兼容、确定性串/并行与随机差分、消耗预留提交回滚、周期顺序、多冷却与保护、冷却查询与修改、权威激活与重复订单、多目标与失效策略、效果所有权与绑定生命周期、打断触发、清理与控制请求，以及随机不变量回归。
- **版本演进**：v2.5.0 插件、注册表/构建与按 `ActionInstanceId` 绑定的运行时及旧技能兼容；v2.5.1 统一释放校验、结构化失败原因、新释放与控制请求区分；v2.5.2 多资源消耗、四类时机、预留/提交复验/回滚与周期顺序；v2.5.3 四类冷却、多冷却并存、三类冷却开始时机、打断保留已开始冷却与受保护冷却效果；v2.5.3 修正版 P0-2 执行提交一致性、多资源原子批量消耗、冷却回执确认与内部错误恢复、P0-3 权威激活与 P1-1 重复订单整组拒绝；v2.5.4 效果所有权与绑定生命周期；v2.5.5 完整目标系统与目标失效策略；v2.5.6 统一生命周期事务与结束原因；v2.5.7 查询、冷却修改与五技能示例；v2.5.8 稀疏调度与内存/分配性能专项；v2.5.9 随机模型、串并行差分与最终回归；v2.5.10 性能测量口径修正、生命周期/冷却/索引热路径去分配与规模/分段验证；v2.5.11 随机参考模型、确定性/长期混合回归、内存布局报告、基准配对复测与插件职责收尾。


## 扩展 JSON

- Manifest 的 `schema_version` 为 `1`。按列表顺序合并片段，支持跨文件引用，不支持覆盖同名状态、转换、能力、技能或原型。`capabilities` / `events` 是集合式声明，重复出现幂等并保留首次 ID；Rust Builder 则拒绝所有命名空间的重复声明。同一源状态的同一触发条件，优先级高的候选先试；同优先级取声明顺序。
- [基础状态](<assets/demo/states/base.json>) 定义根和生命周期；[飞行片段](<assets/demo/states/flight.json>) 展示可选状态、入口权限及撤销回退。[bird.json](<assets/demo/archetypes/bird.json>) 同时授予飞行能力和可选状态。目标及其可选祖先都要获准；隐式默认入口始终可用。
- JSON 的 `abilities` 定义技能：`id`、`template`（`instant` / `cast` / `charge` / `channel` / `toggle`，默认 `cast`）、`preparation_ms` / `execution_ms` / `recovery_ms`、`requires` / `blocks` 能力列表及 `modifiers`。状态通过 `executes_ability: true` 标记共享执行状态；`ability.request` / `ability.phase` / `ability.finish` 是内建事件名，可声明但不能构造为自定义事件；旧名称 `attack`、`attack.heavy`、`action.finished`、`capabilities.changed` 在 JSON 与 Builder 共用的编译校验阶段于事件声明处统一拒绝。
- 转换支持事件、`type: "always"` 和 `type: "after"`（`delay_ms`）。JSON 只能引用已注册的 Rust 回调，不执行脚本；加载失败时返回文件及 JSON 路径，不发布部分构建的 Machine。

目前不支持热重载、history、动态或多目标转换；普通转换不允许跨状态机并行区域。
