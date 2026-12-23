# 扩展 ActorRuntime

`ActorRuntime` 的核心只有两件事：编译一张只读状态图，以及按固定 Tick 顺序分派每个 Actor 的 Snapshot。Attribute、Effect、Tags 等模块通过 Bevy 的组件、资源和 `ActorSet` 阶段接入，不需要修改 `dispatch.rs`、`reconcile.rs` 或内核代码。

## 固定 Tick 时序

插件在 `FixedUpdate` 中配置了以下顺序。`begin_tick` 不在任何公开集合内，但它固定运行在 `ActorSet::PreCollect` 之前。

| 顺序 | 阶段 | 谁在这里运行 | 本 Tick 可见的数据 |
| ---: | --- | --- | --- |
| 0 | `begin_tick`（内部） | 插件 | Tick 加一；清空上一 Tick 的 Effect 和诊断；把上一 Tick 生成 Actor 的初始通知放入收件箱 |
| 1 | `ActorSet::PreCollect` | 宿主或扩展模块 | 新 Tick 已开始；上一 Tick 的 `ActorEffects` 已清空；可以推进 Buff、冷却、属性回复 |
| 2 | `ActorSet::Collect` | 输入、AI、任务系统 | 写 `ActorMessage` / `CapabilityMessage`；这些消息会在本 Tick 被读取 |
| 3 | `ActorSet::UpdateCapabilities` | 核心插件 | 核心的 `collect` 读取消息，`prepare_work` 合并到期定时器并排序。扩展系统不要依赖这里的相对顺序 |
| 4 | `ActorSet::Dispatch` | 核心插件 | 串行或并行执行状态图、权限协调、Effect 暂存 |
| 5 | `ActorSet::ApplyEffects` | 扩展模块 | 读取本 Tick 的 `ActorEffects` 和 `ActorInstance`；这里写出的消息留到下一 Tick |
| 6 | `ActorSet::PostEffects` | 扩展模块 | 在 Effect 消费后做结算；写出的消息同样留到下一 Tick |
| 7 | `ActorSet::Simulate` | 物理、战斗、移动 | 读取 Actor 的最终意图；写出的消息留到下一 Tick |
| 8 | `ActorSet::PostSimulate` | 表现、调试、快照 | 只读展示；写出的消息留到下一 Tick |

`Collect` 是推荐的生产者阶段。`ApplyEffects`、`PostEffects`、`Simulate` 和 `PostSimulate` 都在本 Tick 的 `Dispatch` 之后，消息游标已经读过本 Tick 的批次，因此从这些阶段写出的消息不会回头影响当前 Tick，而是在下一 Tick 生效。这个延迟是有意的：扩展模块读取结果时，不会在同一个 Actor 上制造未定义的分派顺序。

在 Tick 进行中（`PreCollect`、`Collect`、`ApplyEffects` 等阶段）新创建的 Actor，其初始通知固定在下一 Tick 发布；创建当 Tick 写给它的事件和权限消息也会延后到下一 Tick，并与初始通知一起按“初始通知 → 权限更新 → 定时器 → 普通事件”的顺序处理。这样不会出现行为通知先于初始通知、或初始通知在 Actor 已经变化后才到达的过期通知。详见 [Actor 生命周期与 Effect 时序](#actor-生命周期与-effect-时序)。

本 crate 的 `prelude` 只重导出运行时类型，不重导出 Bevy；使用方应显式同时引入 `bevy::prelude::*` 和 `actor_runtime::prelude::*`。

## API 兼容性

- `ActorSet` 是 `#[non_exhaustive]` 的公开枚举。如果旧代码对 `ActorSet` 写了不带通配符的穷举 `match`，升级到 v2.2 后需要补 `_ => ...` 分支；之后新增阶段不会迫使每个作为排序锚点使用的调用方改动。把 `ActorSet` 当作 Bevy `SystemSet` 使用（`.in_set(...)`、`.before(...)`、`.configure_sets(...)`）不受影响。
- 本版本没有继续增加核心 `ActorSet` 成员。插件内部的先后顺序请使用 Bevy `SystemSet`、`.before()`、`.after()` 或 `.chain()` 表达；这些关系可以随插件一起安装，不会修改核心调度器。
- 公开类型 `ActorOrder`、`SourceToken`、`ActorProducer`、`SourceTokenAllocator` 及消息结构保持字段/构造语义稳定；新增的运行时分配能力是增量 API。crate 的 package version 仍为 `0.1.0`，与内部架构里程碑的对应关系见 [CHANGELOG.md](<CHANGELOG.md>)。v2.4.7 起 `ActiveEffect::modifier_sources` 使用内联 `ModifierSources`（`SmallVec<[SourceToken; 2]>`，与 `Vec` 一样支持 `len`/索引/迭代/切片，并额外导出方便显式标注）；`EffectSchedule` 新增 `live()/stale()/remove_entities` 与增量记账字段，原有 `pending()/insert()/take_due()/compact()/remove_entity()/clear()` 保持可用。v2.4.8 起 `TagContribution.tags` 使用 `SmallVec<[TagId; 2]>`（最多两个标签内联、超出后溢出堆分配，公开字段与切片访问语义不变）。v2.5.10 起 `ActiveAbilityRuntime::costs` / `bound_effects` 分别使用 `SmallVec<[ReservedCost; 4]>` / `SmallVec<[BoundEffectRuntime; 2]>`（与 `Vec` 相同的切片访问语义，直接赋值或显式类型标注的调用方需迁移）；v2.5.11 完成公开类型兼容性复核，未再改变公开字段类型，新增测试与内存布局报告均为增量内容。

## Actor 生命周期与 Effect 时序

扩展对 Actor 生命周期的处理语义如下，回归测试见 [`tests/lifecycle.rs`](tests/lifecycle.rs)：

| 场景 | 行为 |
| --- | --- |
| 在 `PreCollect` 创建 Actor | Snapshot、定时器和初始意图立即安装；初始通知在下一 Tick 的 `Dispatch` 中发布，创建当 Tick 的 `ActorEffects` 不包含它 |
| 在 `Collect` 创建并立即发送消息 | 初始通知与消息都延后到下一 Tick；同一批内先发布初始通知，再执行消息产生的行为 Effect |
| 在 `ApplyEffects` 之后销毁 Actor | 丢弃钩子取消该实体的定时器，清除尚未发布的初始通知和本 Tick 结果；之后排队的消息找不到 Actor，不产生 Effect 或诊断 |
| Actor 被隔离（`fault()` 为 `Some`） | 核心停止为该 Actor 分派并清空 Snapshot、权限来源和定时器；实体和扩展组件仍在。扩展系统必须检查 `ActorInstance::fault().is_none()`（或监听诊断）后跳过，否则会继续看到并处理该实体的组件 |
| Actor 死亡 / 复活 | 实体、扩展组件和已设置的权限来源保留；动作实例与旧定时器失效。需要跨死亡保留的扩展数据可以放在普通 ECS 组件中，若不应保留则自行清理 |
| 移除 `ActorInstance` 或实体 | 核心清理运行时痕迹；扩展组件由宿主拥有。要卸载 Actor 时建议直接 despawn 实体，或用 `On<Remove, ActorInstance>` 观察者/`RemovedComponents<ActorInstance>` 清理扩展数据。查询带 `With<ActorInstance>` 的扩展系统会自然停止看到已卸载 Actor |

`ActorEffects` 是本 Tick 的结果视图；扩展在 `ApplyEffects` 写出的 `ActorMessage` / `CapabilityMessage` 下一 Tick 生效。不要在销毁 Actor 后假设残留消息会被迁移到新实体：消息目标是带代次的 `Entity`，旧代次不会命中新实例。

## 标识符与序号分配规范

扩展需要区分三类标识符：`EffectInstanceId` 由 v2.4 的 `EffectPlugin` 分配并在运行期唯一标识一个活跃效果实例：

| 标识符 | 分配时机 | 用途 |
| --- | --- | --- |
| Producer ID（经 `ActorProducer` 维护序号） | App 初始化 | 消息生产者；决定同一目标、同一消息类型的处理顺序 |
| `SourceToken` | 宿主静态设置，或插件运行时动态分配 | 一个活跃权限来源实例（Buff、装备、技能限制等） |
| `EffectInstanceId` | 运行时（`EffectPlugin`） | Gameplay Effect 持久实例；全局单调、永不复用 |

- `ActorOrder::producer` 按**逻辑生产者**分配，一经分配保持稳定。每个生产者持有自己的 `ActorProducer`，用 `next_order()` 生成单调递增的 `sequence`，不要手工拼接相同序号；同一 Tick 内每个目标、每种消息类型的 `(producer, sequence)` 必须唯一，重复键的一组消息会全部拒绝：

  ```rust
  use actor_runtime::prelude::*;

  let mut producer = ActorProducer::new(1);
  let order = producer.next_order();
  assert_eq!(order, ActorOrder { producer: 1, sequence: 0 });
  ```

- `SourceToken` 按**活跃权限来源实例**分配。同一 Actor 上两个独立来源共用 token 时，后写的 `CapabilityUpdate::Set` 会覆盖前者，`Remove` 只移除该 token；不同 Actor 可以使用相同的 token 数值。
- 静态来源可在构建 App 时用 `ExtensionIdAllocator::allocate_source_token()` 一次分配一个；**运行时动态产生**的来源（会创建/销毁的 Buff、冻结、持续效果）推荐每个插件在构建 App 时调用 `allocate_source_token_allocator()` 预留一个互不相交的命名空间，把返回的 `SourceTokenAllocator` 放进插件自己的资源或 `Local`：

  ```rust
  use actor_runtime::prelude::*;

  let mut allocator = ExtensionIdAllocator::default();
  let mut plugin_tokens = allocator.allocate_source_token_allocator();
  let first = plugin_tokens.allocate();
  let second = plugin_tokens.allocate();
  assert_ne!(first, second);
  ```

  每个命名空间有 2^32 个 token。插件只在自己的系统里、只从自己的 `SourceTokenAllocator` 分配，因此无关插件之间不存在资源竞争，Bevy 系统调度顺序不会影响 token 序列，串行与并行分发也得到相同的分配结果。
- `ExtensionIdAllocator` 是宿主资源，单调递增且不复用 ID。不要在调度系统中临时 `ResMut<ExtensionIdAllocator>` 分配，因为 Bevy 不保证竞争同一资源的无关系统顺序；手工 ID 与分配器混用时，宿主必须保证编号范围互不相交。需要按名称查找或跨插件发布时，再考虑引入注册表。

## 同阶段插件执行顺序

`ActorSet` 是粗粒度的固定 Tick 锚点，不是插件内部顺序表。当多个插件都注册在 `ApplyEffects`（例如 Damage → Shield → Healing → Death）时，用 Bevy 的 `SystemSet` 配合 `.chain()` / `.before()` / `.after()` 表达内部顺序：

```rust
use actor_runtime::prelude::*;
use bevy::prelude::*;

#[derive(SystemSet, Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum CombatPhases {
    Damage,
    Shield,
    Healing,
    Death,
}

# fn apply_damage() {}
# fn shield_absorb() {}
# fn apply_healing() {}
# fn death_check() {}

fn configure_combat(app: &mut App) {
    app.configure_sets(
        FixedUpdate,
        (
            CombatPhases::Damage,
            CombatPhases::Shield,
            CombatPhases::Healing,
            CombatPhases::Death,
        )
            .chain()
            .in_set(ActorSet::ApplyEffects),
    );
    app.add_systems(
        FixedUpdate,
        (
            apply_damage.in_set(CombatPhases::Damage),
            shield_absorb.in_set(CombatPhases::Shield),
            apply_healing.in_set(CombatPhases::Healing),
            death_check.in_set(CombatPhases::Death),
        ),
    );
}
```

这些自定义集合可以定义在插件 crate 中，不要求核心新增 `ActorSet` 成员。跨阶段顺序仍由 `ActorSet` 保证；同阶段内没有声明顺序的独立插件之间不要依赖执行次序。

## 重复声明与保留事件

- **保留事件**：旧名称 `attack`、`attack.heavy`、`action.finished`、`capabilities.changed` 在公共编译校验阶段被拒绝，错误指向事件声明本身，JSON 与 Rust Builder 行为一致。`ability.request` / `ability.phase` / `ability.finish` 是内部内建事件名：可以声明用于状态图转换，但不能通过 `custom_event` 构造为 `Custom` 事件。
- **JSON 重复声明**：`capabilities` 与 `events` 是集合式声明，跨片段或同一列表重复出现是幂等的，保留首次分配的 ID；`states`、`transitions`、`abilities`、`archetypes` 是唯一定义，重复会报错并同时指出首次声明位置。
- **Rust Builder 重复声明**：所有命名空间（包括 `event` 和 `capability`）都按顺序分配 ID，`ActorBuilder` 会拒绝重复名称。Builder 与 JSON 在名称解析、保留事件、未知引用、状态层级、转换和原型校验上共用同一套编译逻辑，重复标量声明上的这一差异是有意保留的：JSON 片段便于声明集合，Builder 要求显式唯一声明。

## 最小扩展插件

下面的插件只使用公开 API。它在 `ApplyEffects` 中读取本 Tick 的动作通知，并在第二次执行时通过 `CapabilityMessage` 请求撤权。撤权消息在下一 Tick 生效。

```rust
use bevy::prelude::*;
use actor_runtime::prelude::*;

#[derive(Component, Default)]
struct ActionCounter {
    executed: u64,
    restricted: bool,
}

#[derive(Resource, Clone, Copy)]
struct ActionCounterIds {
    producer: ActorProducer,
    source: SourceToken,
}

struct ActionCounterPlugin;

impl Plugin for ActionCounterPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, count_actions.in_set(ActorSet::ApplyEffects));
    }
}

fn count_actions(
    runtime: Res<ActorRuntime>,
    effects: Res<ActorEffects>,
    mut ids: ResMut<ActionCounterIds>,
    mut counters: Query<&mut ActionCounter>,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    for &(entity, effect) in effects.effects() {
        let ActorEffect::ActionExecuted(_) = effect else {
            continue;
        };
        let Ok(mut counter) = counters.get_mut(entity) else {
            continue;
        };
        counter.executed += 1;
        if counter.executed == 2 && !counter.restricted {
            counter.restricted = true;
            let attack = runtime.capability_id("attack").unwrap();
            capabilities.write(CapabilityMessage {
                target: entity,
                order: ids.producer.next_order(),
                update: CapabilityUpdate::Set(
                    ids.source,
                    PermissionSource {
                        block_capabilities: vec![attack],
                        ..Default::default()
                    },
                ),
            });
        }
    }
}
```

安装方式（`ActionCounterPlugin` / `ActionCounterIds` 即上文定义）：

```rust,ignore
app.add_plugins(ActorRuntimePlugin);

let ids = {
    let mut allocator = app.world_mut().resource_mut::<ExtensionIdAllocator>();
    ActionCounterIds {
        producer: ActorProducer::new(allocator.allocate_producer()),
        source: allocator.allocate_source_token(),
    }
};
app.insert_resource(ids);
app.add_plugins(ActionCounterPlugin);
```

完整可运行版本见 [`examples/custom_plugin.rs`](examples/custom_plugin.rs)，时序断言见 [`tests/extensions.rs`](tests/extensions.rs)。测试覆盖八个公开阶段按文档顺序运行、`begin_tick` 在 `PreCollect` 前完成、跨 Tick 清除 `ActorEffects`、`PreCollect` 权限更新同 Tick 生效、`ApplyEffects` / `PostEffects` / `PostSimulate` 反馈延迟到下一 Tick、多个插件按 `(producer, sequence)` 确定排序、Actor 销毁后的残留反馈清理，以及串行与并行分发下扩展行为一致。

## 三个可选模块的接入方式

这些模块不需要改动核心调度器。它们各自拥有组件和资源；只有需要改变 Actor 行为时，才通过消息或 Rust Builder 进入核心。

### Attribute

属性通常是宿主侧的纯数据，例如 `Health`、`Mana`、`Armor`。推荐做法：

- 用普通 ECS 组件保存当前值和上限。
- 在 `PreCollect` 推进回复、冷却或持续时间。
- 在 `ApplyEffects` 读取本 Tick 的伤害、消耗等 Effect，写入属性组件；如果要修改 Actor 的权限或状态，把 `CapabilityMessage` 留到下一 Tick。
- 在 `Simulate` 读取 `ActorInstance::movement()`、`action()`、`modifiers()` 和 `is_active()`，让属性影响物理或表现。

如果属性需要直接限制状态图，例如“护甲低于阈值时不能奔跑”，更稳妥的建模方式是把它表示为能力或状态权限，而不是在扩展系统里修改 Snapshot。用 `CapabilityMessage` 设置或移除 `PermissionSource`，核心会先更新权限、再执行回退。

### Effect

`ActorEffects` 是**本 Tick 的结果视图**，不是持久事件日志。它包含：

- `effects()`：本 Tick 每个 Actor 产生的 `ActorEffect`，包括移动、动作生命周期、自定义 Effect 等。
- `diagnostics()`：本 Tick 的隔离和错误诊断。
- `tick()`：当前逻辑 Tick。
- `parallel_tasks()`：本 Tick 提交给计算池的任务块数。
- `pending_timers(entity)`：该 Actor 尚未到期的定时器数量。

Effect 模块可以在 `ApplyEffects` 中消费这些结果，在 `PostEffects` 中做二次结算。若扩展产生新的持续效果，用自己的组件保存状态，并在 `PreCollect` 推进它；不要依赖 `ActorEffects` 跨 Tick 保留数据。v2.4 的通用持续效果请使用下文 `EffectPlugin` / `EffectRequest` / `EffectEvent`；`EffectEvent` 是独立消息，不要与 `ActorEffects` 混淆。

### Tags

Tags 可以只是 ECS 标记组件，例如 `Poisoned`、`Burning`、`Silenced`。在 `Simulate` 或 `PostSimulate` 中通过 `Query<&Tag>` 读取即可。

如果 Tag 需要影响状态机或权限，把它映射为能力/状态权限，并通过 `CapabilityMessage` 更新来源。这样同一个 Tag 可以参与权限协调、回退和并行分发，而不会绕过核心的不变量。

## 不启用 JSON 时使用 Rust Builder

关闭 `assets-json` 后，`load_actor_runtime`、`CallbackRegistry` 和 JSON 资源模块不会编译，但公开 Builder 仍然可用。Builder 与 JSON 加载器最终都调用同一套 `compile` 校验和 lowering，因此名称解析、重复 ID、未知引用、状态层级、转换和原型校验的行为一致。

```rust
use bevy::prelude::*;
use actor_runtime::prelude::*;

fn build() -> Result<ActorRuntime, BuildError> {
    ActorBuilder::new("demo")
        .event("move")
        .event("stop")
        .event("actor.die")
        .event("actor.revive")
        .capability("walk")
        .state(StateBuilder::compound("demo", "demo.alive"))
        .state(StateBuilder::parallel("demo.alive").parent("demo"))
        .state(StateBuilder::atomic("demo.dead").parent("demo"))
        .state(StateBuilder::compound("region", "idle").parent("demo.alive"))
        .state(StateBuilder::atomic("idle").parent("region"))
        .state(
            StateBuilder::atomic("run")
                .parent("region")
                .requires(["walk"])
                .fallback("idle"),
        )
        .transition(
            TransitionBuilder::event("move", "idle", "move").target("run"),
        )
        .transition(
            TransitionBuilder::event("stop", "run", "stop").target("idle"),
        )
        .transition(
            TransitionBuilder::event("die", "demo.alive", "actor.die").target("demo.dead"),
        )
        .transition(
            TransitionBuilder::event("revive", "demo.dead", "actor.revive").target("demo.alive"),
        )
        .archetype(
            ArchetypeBuilder::new("walker")
                .grant_capabilities(["walk"])
                .grant_states(["run"]),
        )
        .build()
}

let runtime = build().expect("builder example is valid");
assert_eq!(runtime.machine_id(), "demo");
assert_eq!(runtime.state_count(), 6);
```

名称按声明顺序解析为 typed ID。转换和原型可以引用状态、能力、事件和技能名称；未知名称、重复名称、保留事件名以及层级/转换校验失败都会返回 `BuildError`。保留事件名在事件声明处统一校验，JSON 与 Builder 的重复声明语义差异见上文“重复声明与保留事件”。Builder 还支持：

- `StateBuilder::entry` / `exit` / `blocks` / `modifiers` / `executes_ability` / `fallback`。
- `TransitionBuilder::always` / `after` / `priority` / `guard` / `action`。
- `AbilityBuilder` 与 `AbilitySpec`，用于声明共享技能模板。
- `ArchetypeBuilder`，用于声明初始权限来源。

已有的 typed 原型 [`prototype()`](src/prototype.rs) 就是用这个 Builder 构建的；[`tests/runtime.rs`](tests/runtime.rs) 中的 typed 与 JSON 双套行为测试是两者一致性回归。

## Feature 与验收

```toml
[features]
default = ["assets-json", "attributes", "tags"]
assets-json = ["dep:serde", "dep:serde_json", "dep:serde_path_to_error"]
attributes = []
tags = []
effects = ["attributes", "tags"]
ability-gameplay = ["attributes", "tags", "effects"]
perf-alloc = []
parallel-dispatch = ["bevy/multi_threaded", "dep:bumpalo"]
perf-sections = []
full = ["assets-json", "parallel-dispatch", "attributes", "tags", "effects", "ability-gameplay"]
```

常用组合：

```sh
# 默认：JSON + 串行
cargo test --locked

# 纯 Rust：无 JSON，Builder 和 typed 图仍可用
cargo test --locked --no-default-features

# 并行分发
cargo test --locked --features parallel-dispatch

# 无 JSON + 并行
cargo test --locked --no-default-features --features parallel-dispatch

# 仅启用属性/标签/效果模块（无 JSON、无并行）
cargo test --locked --no-default-features --features effects
cargo test --locked --no-default-features --features ability-gameplay

# 全部可选功能
cargo test --locked --all-features

cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
```

CI 在 `.github/workflows/ci.yml` 中覆盖 `default`、`--no-default-features`、`parallel-dispatch`、`--no-default-features --features parallel-dispatch`、`--no-default-features --features effects`、`--no-default-features --features ability-gameplay`、`--no-default-features --features ability-gameplay,parallel-dispatch` 和 `--all-features` 八组组合，并在每组上运行测试与 Clippy；另有文档 job 运行 `cargo test --locked --doc`、`cargo doc --locked --no-deps --all-features`（警告视为错误）和可运行扩展示例，以及固定 Rust 1.95.0 的最低 Rust 版本检查。

`demo` 和 `perf` 示例依赖 `assets-json`，因此分别声明了 `required-features = ["assets-json"]`；`gameplay_data` 与 `effect_perf` 声明 `required-features = ["assets-json", "attributes", "tags", "effects"]`；`gameplay_abilities` 声明 `["assets-json", "attributes", "tags", "effects", "ability-gameplay"]`；`gameplay_showcase` 与 `gameplay_perf` 声明 `["attributes", "tags", "effects", "ability-gameplay"]`；`data_perf` 声明 `["attributes", "tags"]`。`custom_plugin`、`freeze_plugin` 和 `tests/builder.rs` 不依赖 JSON，可在 `--no-default-features` 下运行。`freeze_plugin` 是验收样例：只使用公开 API、Bevy Plugin 和本指南实现一个具有持续时间、权限限制和自动解除功能的冰冻插件；[`tests/composition.rs`](tests/composition.rs) 验证它在串行与并行分发下结果一致。测试还包括随机事件序列不变量与串并行差分（[`tests/randomized.rs`](tests/randomized.rs)）以及 Builder/JSON 全量差分（[`tests/parity.rs`](tests/parity.rs)）。

## 扩展时必须保持的不变量

- `ActorRuntime` 是只读资源。不要移除、替换或临时移出它；这样做会隔离所有现有 Actor，即使之后插回同一个 Runtime 也不会恢复。
- 不要 `take::<ActorInstance>()` 或交换 `ActorInstance` 组件。要卸载 Actor，移除组件或实体；要改变行为，使用消息。
- 同一 Actor 的 Snapshot 只能由核心调度器修改。扩展系统在 `ApplyEffects` / `Simulate` 中只读 `ActorInstance`。
- 从 `ApplyEffects` 之后写出的消息在下一 Tick 处理。需要同 Tick 影响分派的生产者应放在 `Collect`。
- 启用 `parallel-dispatch` 时，自定义 Action / Guard 和并行路径不得依赖跨 Actor 的执行顺序、线程身份或可变全局状态。扩展系统应使用 Bevy 的资源/消息协调，而不是在工作线程中写共享状态。
- 未安装扩展时，插件不会为扩展创建任何 Actor 实例存储；核心只维护 Snapshot、权限来源和定时器。
- Action / Guard 的 `panic` 不在隔离保证内。核心隔离的是返回 `Err`、协调超限或内核错误。

## Gameplay Data Foundation

`attributes` 和 `tags` feature 提供两个独立数据层，默认启用。两者都采用“构建期解析名称、运行期只用强类型 ID”的方式：

- `TagRegistry` / `TagSet`：点分名称自动注册父级；`TagSet::has` 包含祖先，`has_exact` 只检查显式标签。`grant(SourceToken, TagId)` 按来源计数，重复授予幂等，`remove_source` 撤销该来源全部标签，其他来源仍可保持标签存在；授予/撤销直接借用注册表祖先切片，不分配临时列表。`TagQuery` 用于 `has_any` / `has_all` / `has_none`。`TagSet` 当前使用两份位集和两份稠密 `u32` 计数数组实现快速查询与多来源计数；1,024 标签时每实体约 8,576 B 堆占用（含结构开销），实际压测见 [PERFORMANCE.md](PERFORMANCE.md)。
- `AttributeRegistry` / `AttributeSet`：修改基值、修饰器或资源消耗只标记 dirty；在 `PostEffects`（或手动 `recalculate()`）结算。`Stat` 按 `Base → Add → AddPercent → Multiply → Override → Clamp` 计算，修饰器按 `(priority, SourceToken)` 升序稳定累加，最后一个 Override 胜出；`Resource` 只作为资源池处理 `base` / `consume` / `restore` 与上下限，不接受修饰器（对资源调用 `apply_modifier` 返回 `AttributeError::NotStat`，需要百分比/乘法效果时请修饰 `MaxHealth` 等 Stat）。`(source, attribute)` 在 `AttributeSet` 中唯一：一个来源可以修饰多个属性，但同一属性只保留一个修饰器，重复设置会覆盖；Effect 层需要同来源对同一属性施加多个修饰器时，应为每个修饰器分配独立子来源 token 并在失效时分别 `remove_source`。资源引用 `max_attribute`（必须为 Stat）作为动态上限；上限降低时当前值与 `base` 被截断，之后提高上限不会自动补回。`consume` / `restore` 是延迟批量修改：同一结算周期内的增减在待结算 `base` 上合并，`recalculate()` 时统一截断一次；需要有序即时截断时应在操作间调用 `recalculate()`。技能消耗判定使用 `try_consume`：先按当前已结算的 `max_attribute` 截断待结算池，再检查扣除后不低于下界（显式 `min`，否则 `0`），成功时才写入 `base` 并标记 dirty，不足时返回 `AttributeError::InsufficientResource` 且不改变状态；多资源原子提交使用 `try_consume_batch`，先校验全部条目（重复属性先求和）并沿用同一截断/下界规则，全部可支付时才一次性写入所有 `base` 与 dirty 位，任一失败时不产生部分修改；若同一 Tick 还有待结算的上限变更且希望立即参与可支付性判断，应先调用 `recalculate()`。`recalculate()` 清洁时立即返回（无分配），有更新时分两阶段用可复用 scratch 位集先结算 dirty `Stat` 再结算 dirty `Resource`，不克隆 dirty 位集且每个阶段只遍历一次 dirty 位；`AttributePlugin` 只处理发生变更的组件，`AttributeChanged` 对一次结算中每个发生变化的属性只发送一次。
- `ActorRuntime` 暴露 `attribute_registry()`、`attribute_id()`、`tag_registry()`、`tag_id()`；`ActorBuilder::attributes(..)` / `tags(..)` 与 JSON manifest 的 `attribute_files` / `tag_files` 走同一构建校验。`AttributePlugin` 安装结算系统，`TagPlugin` 仅暴露注册表 Resource（标签操作本身是即时的，不需要系统调度）。


## Gameplay Effect System（v2.4.8）

`effects = ["attributes", "tags"]` 提供数据驱动的持续效果子系统，不进入 `default`、包含在 `full` 中；可选 `perf-effects = ["effects"]` 启用分阶段计时与计数（不进入 `default` 或 `full`）。源码位于 `src/effects/`：`id`（`EffectId` / `EffectInstanceId`）、`definition`、`builder`、`registry`、`instance`、`active`、`request`、`execution`、`stacking`、`scheduler`、`error`，以及 v2.4.7 拆分的运行时模块 `application`、`dispatch`、`validation`、`lifecycle`、`contribution`、`periodic`、`scratch`、`metrics`、`plugin`。公共类型同时从 `actor_runtime::effects`、crate 根与 `prelude`（feature 开启时）导出。

### 定义、注册与构建校验

- 构建途径：`EffectRegistry::builder(attribute_registry, tag_registry)` / `EffectDefinitionBuilder`，或 `ActorBuilder::effects(registry)` 挂到 `ActorRuntime`，或 JSON manifest 的 `effect_files`。`EffectPlugin` 优先使用 World 中已有的 `EffectRegistry` 资源，否则使用 `ActorRuntime` 携带的注册表（没有则插入空注册表）；若缺少 `AttributePlugin` / `TagPlugin` 会自动补装，并登记 `EffectRequest` / `EffectEvent` / `EffectReceipt` 消息、调度资源及自己的 `SourceTokenAllocator` / 权限 producer。宿主仍需安装 `ActorRuntimePlugin`。
- `EffectDefinition`：`id: EffectId`、`ownership: EffectOwnership::{Public, Protected}`（默认 `Public`，Builder 提供 `.ownership(..)`；`Protected` 跳过 `Dispel` / `Clear`，仍允许显式 `Remove` 与生命周期清理；JSON 不提供 ownership 字段）、`duration: DurationPolicy::{Instant, Duration { ticks }, Infinite}`、可选 `period: PeriodPolicy { ticks, execute_on_apply, failure_policy }`、`stacking: StackingPolicy`、`scope: StackScope`（默认 `ByTarget`）、`modifiers`、`executions`、`execution_scaling: ExecutionScaling::{Fixed, PerStack}`、`granted_tags`、`effect_tags`、`requirements`、`permissions`、`cleanup`。`EffectModifier { attribute, operation: ModifierOp, priority }` 直接接入属性模块的 `Stat` 管线；`EffectExecution::{Consume { attribute, amount }, Restore { attribute, amount }}` 操作 `Resource`。
- 构建/加载期即校验，独立 `EffectRegistryBuilder::build` 失败返回 `EffectBuildError`，挂到 `ActorBuilder` 时为 `BuildError`、经 JSON loader 时为 `LoadError`：ID 非空且唯一；时长为正；`Instant` 不允许周期、持久修饰器、`granted_tags` 或有效权限；`Stack` 的 `max_stacks > 0`；Modifier 只能引用已存在的 `Stat` 且操作数有限；Execution 只能引用已存在的 `Resource` 且 amount 有限非负；`PerStack` 时 amount 乘以最大可叠层数必须有限（运行时缩放后非有限同样拒绝）；引用的标签必须存在；权限中的速度倍率必须有限且在 `0..=8`。JSON 中的名称在构建阶段解析为 typed ID，运行时只保存 ID 与实体。
- JSON `effect_files` 复用 manifest 的 `schema_version: 1`，每个文件可包含 `effects` 数组。时长写作不区分大小写的 `"Instant"` / `"instant"`、`"Infinite"` / `"infinite"` 或 `{ "ticks": N }` / `{ "ms": N }`；毫秒按 `ceil(ms / fixed_timestep)` 转为非零 Tick，换算使用 `RuntimeSettings::default()` 的固定步长（在加载阶段完成，不随后续 App 内自定义步长变化）。周期写作 `{ "ticks": N, "execute_on_apply": false, "failure_policy": "Remove" }`（`ms` 同理，`execute_on_apply` 默认 `false`；`failure_policy` 支持 `Remove`/`remove` 与 `SkipAndContinue`/`skip_and_continue`，默认 `Remove`）。效果顶层可写 `"execution_scaling": "Fixed"` 或 `"PerStack"`（也接受 `fixed` / `per_stack`，默认 `Fixed`）。`stacking` 可为字符串 `"Independent" | "Refresh" | "Replace"`（接受小写别名 `"independent" | "refresh" | "replace"`），或 `{ "type": "Stack", "max_stacks": N, "refresh_duration": true, "scope": "ByInstigator" }`（对象的 `type` 区分大小写，只接受 `"Independent" | "Refresh" | "Replace" | "Stack"`；`scope` 接受 `"ByTarget"`/`"ByInstigator"` 及 `by_target`/`by_instigator` 等别名）；`scope` 也可写在效果顶层。修饰器为 `{ "attribute": "...", "operation": "Add|AddPercent|Multiply|Override", "value": f32, "priority": 0 }`，执行为 `{ "operation": "Consume|Restore", "attribute": "...", "amount": f32 }`（枚举区分大小写为 PascalCase）。`granted_tags` / `effect_tags`、`requirements.required_tags` / `blocked_tags`、`permissions`（`grant_states` / `block_states` / `grant_capabilities` / `block_capabilities` / `deny` 名称列表及 `speed_multiplier` / `movement_locked` / `modifiers`）与 `cleanup.on_death` / `on_instigator_lost`（`Remove` 或 `Keep`，默认 `Remove`）都在加载期解析；未知字段、重复字段或未知名称会带上 JSON 路径报错。
- 公共运行态：`ActiveEffects` 组件保存 `ActiveEffect` 列表（实例 ID、定义 ID、施加者、`start_tick`、`expire_tick`、`next_period_tick`、`stacks`、代次、主来源与 `ModifierSources` 内联修饰器子来源）；`EffectSchedule` 保存按 Tick 分桶的 `EffectDeadline` 及增量 `live_index`/`by_target` 索引，`pending`/`live`/`stale` 可通过公开方法读取；运行时由内部计数器全局单调分配实例 ID，溢出返回 `EffectError::TickOverflow`。`EffectPerfStats` 保存本 Tick 各阶段耗时（`lifecycle_ns`、`deadline_ns`、`request_sort_ns`、`validation_ns`、`application_ns`、`removal_ns`、`execution_ns`、`permission_ns`、`compact_ns`、`settlement_ns`），`EffectCounters` 保存本 Tick 操作计数；两者始终作为资源存在，仅在 `perf-effects` 开启时写入计时，关闭时标记编译为空操作。

### 运行语义与确定性

- 请求、回执与生命周期事件：宿主写 `EffectRequest { target, order: ActorOrder, command }`。`EffectCommand::{Apply { effect, instigator }, Remove { instance }, Dispel { query }, Clear }`；每个被处理的请求产生且只产生一条 `EffectReceipt { target, order, tick, effect, instance, outcome }`，`outcome` 为 `Applied { change }`、`Removed { removed }`、`Dispelled { removed }`、`Cleared { removed }` 或 `Rejected(EffectError)`，重复键组中的每个请求也各自收到 `Rejected(DuplicateOrder)`。生命周期变化继续由 `EffectEvent { target, effect, instance, kind }` 表达（`Applied`、`Executed`、`Refreshed`、`StackChanged`、`PeriodExecuted`、`Removed(RemovalReason)`、`Rejected(EffectError)`），自然到期与周期执行不会伪造请求回执。`EffectEvent` / `EffectReceipt` 与核心 `ActorEffects` 是不同消息。使用 `ActorProducer` 为每个逻辑生产者生成单调 `ActorOrder`；同一目标同一消息类型的请求按 `(target, ActorOrder)` 排序处理；同一目标上出现重复 `(target, ActorOrder)` 时整组请求都会被跳过，其中 Apply 请求按确定性顺序发布 `Rejected(EffectError::DuplicateOrder)`，结果不依赖请求到达顺序。
- Tick 顺序：`ActorSet::PreCollect` 中 `pre_collect_effects` 先做生命周期清理，再按 `(tick, kind, target, instance)` 取出到期项（`Expire` 排在 `Period` 前）并检查代次；`ActorSet::ApplyEffects` 中收集并排序请求，先冲刷延迟权限移除，再依次应用命令，最后再次清理生命周期；`AttributePlugin` 在 `ActorSet::PostEffects` 统一结算属性。由此同 Tick 顺序固定为：清理失效 → 自然到期 → 周期执行 → 有序请求 → 贡献更新 → 属性结算。`Apply` 的新效果在同一 Tick 生效，`Instant` 立即执行一次；`EffectEvent` 在当 Tick 的 `ApplyEffects` 阶段发布，同 Tick 后续阶段（如 `PostEffects`）或下一 Tick 的系统均可读取。
- 生命周期与周期：有效区间为 `[start_tick, expire_tick)`；在 `start_tick = N` 应用时长 D 的效果于 `N + D` 的 `PreCollect` 到期，`tick < expire_tick` 才执行周期，到期 Tick 不再执行周期。`PeriodPolicy.execute_on_apply` 为真时在应用/叠层时立即执行一次。`Refresh` 与 `Stack` 的刷新推进代次并重排到期项；v2.4.7 起 `EffectSchedule` 以 `(target, instance, kind)` 为键物理替换旧的活跃截止项，移除实例时 O(1) 取消，因此高频刷新不再积累失效代次（`stale()` 通常为 0），代次校验继续作为处理截止项前的安全屏障。v2.4.8 将调度表内部改为槽位索引 + 空闲槽/桶缓冲复用并使用非加密内部哈希；刷新走 `reschedule_all` 原地更新槽位截止 Tick 与代次并只移动桶项，保持 `by_target` 顺序（`reschedule`/`reschedule_all` 为 crate 内部快速路径，公开调度 API 与语义不变）。刷新默认不重置周期节奏。周期执行失败时先发布 `Rejected`：`PeriodFailurePolicy::Remove`（默认）在 PreCollect 以 `Removed(Cleanup)` 移除实例，`SkipAndContinue` 推进 `next_period_tick` 并在仍早于到期时继续调度，但该次失败不发布 `PeriodExecuted`。`EffectSchedule::compact` 保留为兜底（外部插入或旧状态可能仍有失效项），增量 `live()` 用于判断 `pending > 4096 && pending > live * 4`；处理到期项始终按 `(tick, kind, target, instance)` 顺序，`Expire` 在 `Period` 前。
- 叠加：`Independent` 每次创建独立实例；`Refresh` 找到匹配实例（按 `StackScope` 匹配目标或施加者）仅刷新到期；`Replace` 先以 `Removed(Replaced)` 移除匹配实例再应用新实例；`Stack { max_stacks, refresh_duration }` 达到上限后封顶。`Add` / `AddPercent` 的数值按层数线性缩放，`Multiply` 使用 `powi(stacks)`，`Override` 不缩放；标签与权限只贡献一次。`execute_on_apply` 在每次成功施加/叠层时执行；`ExecutionScaling::PerStack` 按层数缩放执行量（Instant 为 1、execute_on_apply 为叠层后的层数、周期执行为当前层数），叠层时先按目标层数预检修饰器与执行，执行失败会回滚修饰器变化且不更新层数，非有限缩放值被拒绝。`Clear` / `Dispel` 与 `Remove` 的清理顺序统一撤销该实例的修饰器子来源、主标签来源与权限来源。
- 清理解除：修饰器是可逆持续贡献，执行（`Consume` / `Restore`）是已经发生的永久变化，移除效果时不会回滚。`Dispel { query }` 按 `effect_tags` 的层级匹配（查询命中效果标签本身或其祖先标签即净化），以 `Removed(Dispel)` 移除；`Clear` 以 `Cleared` 移除全部。目标 despawn 或直接移除 `ActiveEffects` 组件都由丢弃钩子立即撤销该实体全部修饰器来源、授予标签、权限来源、调度截止与延迟权限条目（移除组件后 `EffectSchedule::pending()` 立即归零，属性/标签在结算后反映撤销）。目标死亡由 dispatcher 串行/并行提交统一记录死亡实体，在 `PreCollect`/`ApplyEffects` 生命周期阶段按 `on_death` 清理（`Removed(TargetDied)`）；可移除效果的施加者由 `InstigatorIndex` 反向索引与内部标记钩子跟踪，despawn 时按 `on_instigator_lost` 清理（`Removed(InstigatorLost)`），未跟踪策略通过 `PendingEffectCleanup` 实例级队列与确定性排序处理；未知定义或注册表替换/一致性兜底以 `Removed(Cleanup)` 移除。`ActiveEffects` 新增钩子按精确 `(Entity, EffectInstanceId)` 排队校验，保证移除后同 Tick 重插并创建新实例不会被旧清理误删。`Remove` 对不存在的实例幂等，不重复发事件。
- 权限与单 Tick 控制：有有效权限的效果需要目标带 `ActorInstance`，权限在 `ApplyEffects` 写入 `CapabilityMessage` 并在下一 Tick `Dispatch` 消费。若效果在 `PreCollect` 过期/移除，且 `now <= start_tick + 1`，其权限撤销推迟到本 Tick 的 `ApplyEffects` 冲刷，确保最短一 Tick 的控制效果至少获得一次受限 `Dispatch` 机会；更晚的移除立即发送撤销消息。奖励/禁用状态与能力、移动速度修饰统一由 `EffectPermissions` 生成权限来源。
- 原子校验与错误：请求先验证目标/施加者实体、目标未被隔离/死亡、所需 `ActorInstance` / `AttributeSet` / `TagSet`、定义存在、`EffectRequirements`（`required_tags` 全有且 `blocked_tags` 全无）、来源 token 余量与执行合法性，再一次性提交；Replace 也先完成新实例预检/来源分配再移除旧实例。失败只产生 `Rejected(EffectError)`，不留下部分修饰器、标签或权限。已存在的相同 `Remove` 安静忽略。v2.4.8 起权限校验直接借用 `EffectPermissions` 字段与运行时名称计数，只有提交 `CapabilityUpdate::Set` 时构造一次 `PermissionSource`（内部校验入口不构成公开 API 变化）。

### 示例、测试与性能

- 演示数据：[assets/demo/effects.json](assets/demo/effects.json) 定义 `freeze`（180 Tick、独立、`State.Frozen`、禁止 walk/attack、移速 Override 0、可净化）、`poison`（300 Tick、每 60 Tick Consume 10 Health、按施加者独立叠加到 5 层、`Effect.Debuff.Poison`）与 `flame_sword`（Infinite、两条可逆 Attack 修饰器）；识别标签位于 [assets/demo/effect_tags.json](assets/demo/effect_tags.json)，manifest 通过 `effect_files` 加载。
- 验收示例 [examples/gameplay_data.rs](examples/gameplay_data.rs)（`cargo run --locked --example gameplay_data --features effects`）：JSON 角色装备火焰剑、被两个敌人冰冻、移除其中一个后仍被另一个阻挡、叠加并净化毒、等待冰冻自然到期、卸下装备恢复可逆数值且保留已造成伤害；没有为冰冻/毒/装备编写专用 Rust 系统。
- 测试见 [tests/effects.rs](tests/effects.rs)：独立来源、同属性多修饰器、装备卸下恢复、周期与到期边界、刷新后忽略旧截止、叠层上限与作用域、净化过滤、同 Tick 到期与移除、死亡/施加者清理策略、目标 despawn、单 Tick 控制权限保障、原子拒绝、构建校验、JSON 验收、随机参考模型与串/并行差分；v2.4.6 的直接移除 `ActiveEffects` 撤销全部贡献、重复 `ActorOrder` 置换一致性、周期失败 `Remove`/`SkipAndContinue` 生命周期、`Fixed`/`PerStack` 执行缩放与叠层回滚、高频刷新截止压缩、同 Tick Apply/Replace/Dispel 全排列与 JSON 新字段；v2.4.7 的增量截止计数全扫对账 `incremental_deadline_counts_match_full_scan`、生命周期反向索引参考模型 `lifecycle_index_matches_reference_model`、批量 despawn 无调度残留 `mass_despawn_leaves_no_schedule_references`、组件同 Tick 重插保留新实例 `reinsert_active_effects_preserves_new_instances`、多执行 scratch 与克隆参考一致 `execution_scratch_matches_clone_reference` 及压缩后事件顺序 `schedule_compaction_preserves_event_order`；v2.4.8 的调度器 `reschedule` 槽位/桶/目标顺序单元测试、`TagContribution` 内联与溢出测试及 10,000 Tick `long_refresh` 索引稳定性测试。
- 性能示例 [examples/effect_perf.rs](examples/effect_perf.rs)（`cargo run --release --example effect_perf --features effects -- 500 1000`，万实体使用 `-- 10000 500`，长周期场景自动至少采样 10,000 Tick）覆盖空载、永久装备、限时 Buff、`poison_synchronized`/`poison_staggered`、同 Tick 批量到期、高频刷新、混合战斗，以及 `idle_permanent`、`sparse_updates`、`mass_despawn`、`mass_death`、`instigator_loss`、`multi_execution`、`long_duration_idle`/`long_refresh`（后者每 Tick 真实刷新，前者为空闲对照）、`mass_dispel` 与 `component_reinsert`，报告 P50/P95/P99、每 Tick 分配次数/字节、活跃效果/修饰器来源/存储占用、待处理与失效截止数量（直接读取 `EffectSchedule::stale()`），启用 `perf-effects` 构建时追加各阶段耗时列；[scripts/effect_perf_ab.sh](scripts/effect_perf_ab.sh) 可在同一主机交替运行两个二进制并输出配对 CSV。v2.4 基线、v2.4.6 自适应压缩、v2.4.7 完整结果与 v2.4.8 配对修正记录在 [PERFORMANCE.md](PERFORMANCE.md)。`perf-effects` 可在独立 profiling 构建中读取 `EffectPerfStats` / `EffectCounters`，不影响默认 Release 压测的性能口径。

## Gameplay Ability Layer（v2.5.11）

`ability-gameplay = ["attributes", "tags", "effects"]` 将现有技能状态机、属性、标签、效果、权限与确定性调度连接成数据驱动的 Gameplay Ability 层。模块按职责位于 `src/ability_gameplay/`（`cooldown.rs` 负责冷却索引、查询类型与冷却控制命令，`plugin.rs` 负责插件系统编排），公共类型从 `actor_runtime::ability_gameplay`、crate 根与 `prelude` 导出；feature 关闭或技能未声明 Gameplay 定义时完全不产生运行时开销，旧技能行为保持不变。

### 插件、注册表与声明

- 宿主在 `ActorRuntimePlugin` 之外安装 `GameplayAbilityPlugin`。插件登记 `GameplayAbilityRequest` / `GameplayAbilityTargetRequest` / `GameplayCooldownRequest` / `GameplayAbilityEvent` 消息，初始化 `GameplayActivityIndex`、`GameplayCooldownIndex`、`GameplayBindingIndex`、`GameplayAbilityScratch` 等资源，并补装缺失的 `AttributePlugin` / `TagPlugin` / `EffectPlugin`；系统挂接在 `ActorSet::Collect`（处理冷却控制命令、稀疏周期截止队列、请求收集/排序/校验与一次性激活授权）、`ActorSet::ApplyEffects`（在 `EffectSet::CollectRequests` 之前同步动作阶段、`Start`/`Execute`/`End` 消耗、冷却与绑定，并在 `Executed` 时把周期任务写入 `GameplayActivityIndex`）和 `ActorSet::PostEffects`（捕获 `EffectReceipt` / `EffectEvent` 按 `(target, order)` 维护绑定、冷却索引与确认冷却：Applied 才发布 `CooldownStarted`，Rejected 时清理待绑定/报告 `InternalError` 并执行打断恢复）；不得再安装第二套技能或效果系统。`GameplayAbilityState` 的丢弃钩子清理该 Actor 的绑定与索引。
- 构建途径：`GameplayAbilityBuilder::new("ability_name")` 配合 `ActorBuilder::gameplay_ability(..)` / `gameplay_abilities(..)` 挂到 `ActorRuntime`（构建期统一编译为 `GameplayAbilityRegistry`）；或 JSON manifest 的 `gameplay_ability_files`（别名 `gameplay_files` / `ability_gameplay`），片段内也可用 `gameplay_abilities`。每个定义通过名称绑定既有 `AbilityId`，重复定义、未知技能/属性/标签/效果、无效数值与标签索引越界在构建/加载期校验，经 `ActorBuilder` 以 `BuildError`、经 JSON loader 以 `LoadError` 报告（`GameplayAbilityBuildError` 为公开导出的构建错误类型），Rust 与 JSON 解析校验一致。`ActorRuntime::gameplay_ability_registry()` 返回只读注册表。
- `GameplayAbilityDefinition`：`ability: AbilityId`、`tags: Box<[TagId]>`（工具/查询用途，不自动授予）、`requirements: AbilityRequirements`、`costs: Box<[AbilityCost]>`、`periodic: Option<PeriodicAbility>`、`cooldowns: Box<[CooldownSpec]>`、`target: AbilityTargetPolicy`、`effects: Box<[AbilityEffectBinding]>`。`GameplayAbilityBuilder` 提供 `tag`/`tags`、`requirements`、`tag_requirements`、`require_all_tags`/`require_any_tags`/`block_tags`、`require_attribute`/`require_attribute_percent`/`add_attribute_requirement`、`cost`/`cost_at`、`periodic`/`periodic_effect`/`periodic_binding`、`cooldown`/`cooldown_at`/`shared_cooldown`/`category_cooldown`/`global_cooldown`、`target_policy`/`requires_target`/`allow_self_target`/`require_alive_target`、`effect`/`effect_binding` 等链式配置。

### 请求、事件与校验语义

- `GameplayAbilityRequest { actor, ability, order, target, expires_tick }` 保持单目标兼容；扩展目标使用 `GameplayAbilityTargetRequest { actor, ability, order, targets: AbilityTargets, expires_tick }`（`SelfTarget` / `Entity` / `Entities` / `Position` / `Direction` / `None`）。同一 Actor 的消息按 `(actor, order)` 排序处理；同一 `(actor, order)` 的多条 Gameplay 请求整组以 `Rejected(DuplicateOrder)` 拒绝（不保留第一条，不依赖输入/能力/目标顺序），与直接 `ActorMessage` 共享 `(target, ActorOrder)` 排序空间时由核心记录重复拒绝并回传 `DuplicateOrder`，整组均无业务副作用。`expires_tick` 已过的请求以 `RequestExpired` 拒绝。
- 权威激活：校验通过后生成一次性 `AbilityActivationGrant { order, ability, kind: Start | Control { action }, tick }`，核心调度器在创建新动作实例之前的底层 `RequestAbility` 边界消费（串行与并行共用）；授权精确绑定 `(actor, order, ability, tick)`，`Start` 要求当前无动作，`Control` 必须匹配当前动作实例，每个授权只能消费一次，未消费授权在 Tick 结束后清除。直接发送的 `ActorMessage::RequestAbility` 对已声明 Gameplay 定义的技能不会启动任何状态机动作，也不会占用合法请求的授权。
- 新释放校验顺序与结果：先确定技能定义（`UnknownAbility`），检查 Actor 实例存在且存活/未隔离（`ActorUnavailable`）、技能所需能力已授予（`AbilityNotGranted`）、请求未过 `expires_tick`（`RequestExpired`），再确认没有活跃动作或待处理请求（同一活跃技能且允许重复时提前转为控制请求，否则 `StateNotAllowed`）。随后按 `AbilityTargeting` 解析目标：`SelfTarget` 只接受自身/空目标，`Entity` 最多一个且类型必须匹配，`Entities` 按 Entity bits 排序去重，`Position`/`Direction` 校验有限值（方向还要求非零）并拒绝实体类型误用；逐目标检查自身策略（`allow_self`）、实体存在、`ActorInstance` 是否故障或（`require_alive` 时）死亡、`required_components`（`TypeId`）、`required_tags`/`blocked_tags` 与自定义 `validators`。普通 ECS 实体没有 `ActorInstance` 时在 `require_alive` 下仍视为存活，隔离（`fault()`）始终拒绝。`AbilityTargetInvalidation::{Cancel, SkipInvalid, AllowEmpty, KeepPosition}` 控制失效目标的处理：`Cancel` 任一无效即失败，`SkipInvalid` 丢弃无效目标并在有效数量不足 `min_targets` 时失败，`AllowEmpty` 允许零目标继续，`KeepPosition` 仅用于 Position；构建期拒绝非法组合与 `max_targets` 超限，`required` 对实体目标隐含 `min_targets >= 1`。多目标效果按稳定目标顺序逐一发出请求与 `EffectTriggered`，单次技能只支付一次资源并启动一次冷却。之后校验标签要求（`required_all` 后 `required_any` 为 `MissingRequiredTag`，`blocked` 为 `BlockedTag`，走 `TagSet` 继承）、属性要求（按声明顺序，`AttributeComparison::{AtLeast, GreaterThan, AtMost, LessThan}`，`percent_of_max: true` 时阈值按当前有效上限百分比，失败为 `AttributeRequirementNotMet(AttributeId)`）、冷却（存在活跃全局冷却先返回 `GlobalCooldown`，其余匹配规则返回 `OnCooldown(CooldownKind)`）与 `Start` / `Execute` / `End` 资源预留（`Periodic` 不在创建时检查；资源不足为 `ResourceInsufficient(AttributeId)`，预留预检从当前资源中扣除已有未提交预留与本 Tick 已花，再判断是否足够本次全部 `Start` / `Execute` / `End` 成本）。失败发布 `GameplayAbilityEventKind::Rejected(AbilityFailureReason)`，不产生部分状态；失败原因包括 `UnknownAbility`、`ActorUnavailable`、`AbilityNotGranted`、`StateNotAllowed`、`MissingRequiredTag`、`BlockedTag`、`AttributeRequirementNotMet(AttributeId)`、`ResourceInsufficient(AttributeId)`、`OnCooldown(CooldownKind)`、`GlobalCooldown`、`InvalidTarget`、`TargetExpired`、`RequestExpired`、`DuplicateOrder`。
- 控制请求：若请求技能正是施法者当前活跃技能，且运行时对该技能启用重复转移（`ActorRuntime::ability_repeat_allowed(AbilityId)`，对应充能 `Charge/Preparing` 释放、引导 `Channel/Executing` 停止、开关 `Toggle/Executing` 关闭），则绕过冷却、消耗、标签、属性与目标检查并交给现有状态机重复转移（使用独立 `Control { action }` 授权，不重复预留或提交启动消耗）；引导/开关控制请求经 `Recovering` 正常完成，关闭操作不会因当前冷却或普通条件失效。普通技能活跃期间的新请求被拒绝为 `StateNotAllowed`。充能释放、执行、周期循环前均会重新验证目标，失败按 `TargetLost` 打断。
- 成功生命周期以 `ActionInstanceId` 绑定：`Started` 在创建动作实例时发布，`PhaseChanged` 随阶段变化，`Executed` 仅在 `Execute` 消耗已原子提交且冷却/效果请求已创建后发布，`Finished` 在正常完成（含 `Recovering` 结束或 `Instant` 完成）发布，`Interrupted { action, reason }` 在取消/死亡/资源耗尽/目标丢失/冷却阻断/内部错误/状态丢失/替换时发布。`ActionExecuted` 处理顺序固定为：定位活跃实例→校验当前动作实例（重复/过期直接忽略）→复核目标、资源与冷却（排除本施法已确认冷却）→原子提交消耗并发布 `CostCommitted`→创建冷却请求→创建执行效果请求→设置 `executed_tick`→发布 `Executed`→初始化周期调度；提交前失败不产生 `Executed`/冷却/执行效果/周期。`EffectTriggered` 表示请求已生成，`CooldownStarted` 仅在 `EffectReceipt` 确认冷却实际 Applied 后发布，`GameplayAbilityEventKind::InternalError { action, error: AbilityInternalError::{CooldownEffectMissing, CooldownRejected} }` 报告提交后冷却创建失败（保留已提交消耗并打断恢复）。`AbilityInterruptReason::{Cancelled, Death, ResourceDepleted(AttributeId), TargetLost, CooldownBlocked(CooldownKind), PermissionRevoked, InternalError, StateLost, Isolation, Despawned, Replaced}`（正常结束发布 `Finished`；despawn 与运行时隔离分别报告 `Despawned` / `Isolation`，权限撤销导致的回退报告 `PermissionRevoked`）。执行处理按 `ActionInstanceId` 幂等：重复通知不重复扣费/冷却/效果/`Executed`/周期设置，过期实例通知不会重新激活或影响当前实例。

### 消耗、预留与周期

- `AbilityCost { attribute, amount, timing: CostTiming::{Start, Execute, Periodic, End} }` 中 `Start` / `Execute` / `End` 消耗在创建施法时预留（`Periodic` 不预留）；`GameplayAbilityState::reserved(attribute)` 汇总未提交的非周期预留，`available(attribute, &AttributeSet)` 为 `current - reserved` 且不低于 0，`committed(attribute)` 汇总已提交的非周期消耗。使用预留前重验资源（包含本 Tick 已提交消耗），所有 `Start` / `Execute` / `Periodic` / `End` 提交都先聚合多资源并预检，再通过原子 `AttributeSet::try_consume_batch` 一次性写入（失败不留下部分扣减），并在结算前以 `spent_this_tick` 防止同 Tick 超支。支付成功后目标不满足效果需求或效果请求被拒绝时保留已提交消耗与已确认冷却，并由 `EffectReceipt` / `EffectEvent` 报告拒绝原因。
- 进入对应阶段/触发点时提交；取消、打断、死亡、despawn、隔离会释放未提交预留并清理周期调度与绑定，但不会自动退还已提交消耗。`ResourceDepleted(AttributeId)` 表示周期消耗失败并触发停止与清理。
- `PeriodicAbility { interval_ticks, effects }` 与 `CostTiming::Periodic` 在活跃期间按固定间隔触发：每次先按当时资源校验并支付周期消耗（`CostCommitted` 事件发布，不计入 `reserved()` / `committed()` 视图），成功后再执行周期效果；支付失败立即以 `ResourceDepleted(AttributeId)` 打断并清理，不应用该次周期效果。周期触发与阶段/效果同 Tick 时遵循插件固定顺序并保持串行/并行一致。

### 冷却

- `CooldownSpec { kind: CooldownKind::{Independent, Shared(TagId), Category(TagId), Global}, start_timing: CooldownStartTiming::{Start, Execute, End}, ticks }`，单技能可同时声明多条（例如共享 + 类别 + 全局）。到达对应阶段时检查并启动所有已声明冷却；已开始的冷却在打断后保留，未到开始时机的不启动。`Global` 冷却与其他技能的 `Global` 共享并以 `GlobalCooldown` 拒绝；`Shared(tag)` 对所有声明同一共享标签的技能生效，`Category(tag)` 按类别标签生效。
- 冷却以受保护时长 Effect 实现（`EffectOwnership::Protected`，定义名 `__actor_runtime.ability_gameplay.cooldown.{ability}.{index}`，由注册表自动生成并并入 `EffectRegistry`）。`Dispel` / `Clear` 跳过受保护效果，显式 `EffectCommand::Remove { instance }` 仍可移除；底层实例与截止仍由 `ActiveEffects` / `EffectSchedule` 管理，`GameplayCooldownIndex` 从 `EffectReceipt` / `EffectEvent` 增量维护每 Actor 的冷却记录（查询与校验不再全量扫描 `ActiveEffects`），控制命令移除或修改后即时同步。`CooldownStarted` 只在对应 Apply 请求的 `EffectReceipt` 返回 `Applied` 后发布；请求被拒绝时不发布 `CooldownStarted`，而是发布 `InternalError`（`CooldownRejected`）并保留已提交消耗、打断当前施法作为恢复策略。执行前冷却复核会排除本施法已确认的冷却实例，但会阻断期间出现的外部冷却（`CooldownBlocked(CooldownKind)`）。
- 查询与冷却管理：`GameplayAbilityQuery::new(&World)` 是统一只读入口：`availability(actor, ability, &targets)` / `can_cast(actor, ability, target)` 复用正式请求校验但不产生副作用，`resources` 汇总预计成本、周期成本、当前值、预留、已提交、可用与是否充足，`status` 返回阶段、目标数据、已执行/已蓄力 Tick、周期下次 Tick、`bound_effects` 与成本，`active_abilities` / `active_for` / `bound_effect_instances` 暴露实例视图；`cooldowns()` 返回 `CooldownQuery`，可通过 `entries`、`status`、`is_on_cooldown`、`independent_remaining`、`shared_remaining`、`category_remaining`、`global_remaining`、`total_remaining`、`earliest_usable_tick` 查询剩余时间、总时长、完成比例与最早可用 Tick。`GameplayCooldownRequest { actor, order, command }` 支持 `CooldownCommand::{Reset, SetRemaining, AdjustRemaining}` 与 `CooldownTarget::{Ability, Shared, Category, Global}`，按 `(actor, order, command)` 确定性处理；`SetRemaining`/`AdjustRemaining` 通过 `effects::retime_effect_expiry` 原地更新受保护 Effect 的到期与调度并发布 `CooldownChanged`，`Reset` 发出显式 `Remove`，不会绕过 `Dispel`/`Clear` 保护。

### 生命周期效果绑定与清理

- `AbilityEffectBinding { trigger: AbilityEffectTrigger::{Start, Execute, Recover, End, Stop, Interrupt, Periodic}, effect: EffectId, target: AbilityEffectTarget::{Caster, Target}, remove_on_end }` 在对应生命周期触发点向施法者或当前全部实体目标施加效果（沿用 `EffectRequest` / `EffectPlugin` 路径），`remove_on_end` 在技能结束/停止时按稳定 `BindingId` 精确移除；`Interrupt` 只在异常打断（取消/死亡/资源耗尽/目标丢失/冷却阻断/权限撤销/内部错误/状态丢失/隔离/替换）时触发一次，`Stop` 在正常结束与打断都会触发，`End` 只在正常结束触发。`remove_on_end` 仅允许 `Independent` 叠加策略，构建期拒绝 `Refresh`/`Replace`/`Stack` 的共享实例（共享贡献撤销暂不支持）；不要求结束时撤销的绑定不保留长期记录，即时效果在回执后立即解除绑定。`ActiveAbilityRuntime::bound_effects` 为 `SmallVec<[BoundEffectRuntime; 2]>`、`costs` 为 `SmallVec<[ReservedCost; 4]>`（v2.5.10 将公开字段类型从 `Vec` / `Box<[..]>` 改为内联 `SmallVec` 以避免常见 1–2 个绑定的堆分配；slice 索引/迭代语义兼容，直接赋值或类型标注的调用方需迁移或转换为 `Vec`），内部使用并行 `bound_ids` 与 `GameplayBindingIndex`（`(actor, action, binding_id)` 正向 + `(target, instance)` 与按 Actor 的反向索引）；`EffectReceipt` Applied 更新绑定实例，Rejected/Instant/自然到期/外部移除/驱散/替换/目标销毁事件解除绑定，Pending Remove 在下一 Tick 精确清理，`GameplayAbilityState` 丢弃钩子处理组件移除/despawn 并发出清理请求。
- 打断、死亡、despawn、隔离与状态丢失通过稀疏活跃集合对账与丢弃钩子撤销活跃动作、周期调度及绑定效果：死亡报告 `Death`，实体 despawn 报告 `Despawned`，运行时移除/替换导致隔离报告 `Isolation`，从实体取走 `ActorInstance` 造成的故障/状态丢失或动作实例不再匹配报告 `StateLost`，权限撤销回退报告 `PermissionRevoked`。`ActorEvent::CancelAbility` 映射为取消当前活跃动作（无活跃动作时为空操作）。周期任务只存在于 `GameplayActivityIndex` 的 `(due_tick, actor_bits, action)` 有序队列，取消/打断即时移除，过期 Job 校验当前实例与截止后跳过。

### JSON、示例与测试

- JSON 定义：manifest `gameplay_ability_files`（别名 `gameplay_files` / `ability_gameplay`）指向文件，顶层为 `gameplay_abilities` 数组；也可在状态片段内联。字段包括 `ability`（别名 `id`）、`tags`、`requirements`（`required_all`（别名 `required_tags`）、`required_any`（别名 `any_tags`）、`blocked`（别名 `blocked_tags`）、`attributes: [{ attribute, comparison: "at_least" | "greater_than" | "at_most" | "less_than", value? | percent_of_max?（别名 `percent`） }]`）、`costs: [{ attribute, amount, timing: "start" | "execute" | "periodic" | "end" }]`、`periodic: { ticks? | ms?（别名 `interval_ticks` / `interval_ms`）, effects? }`、`cooldowns: [{ kind: "independent" | "shared" | "category" | "global", tag?, ticks? | ms?, timing: "start" | "execute" | "end" }]`、`target: { required, allow_self, require_alive, kind: "entity" | "self_target" | "entities" | "position" | "direction", min_targets?, max_targets?, invalidation: "cancel" | "skip_invalid" | "allow_empty" | "keep_position", required_tags?, blocked_tags? }`、`effects: [{ trigger: "start" | "execute" | "recover" | "end" | "stop" | "interrupt" | "periodic", effect, target: "caster" | "target", remove_on_end }]`；未知字段/名称与重复声明带 JSON 路径报错。
- 独立验收数据位于 [assets/gameplay/](<assets/gameplay/>)（manifest、状态、原型、属性、标签、效果与 Gameplay 定义），不修改 demo manifest 的原有效果数量断言。运行 `cargo run --locked --example gameplay_abilities --features ability-gameplay`（[examples/gameplay_abilities.rs](<examples/gameplay_abilities.rs>)），观察即时/施法/目标/引导与取消的完整事件流和资源结算。
- 专项测试 [tests/ability_gameplay.rs](<tests/ability_gameplay.rs>) 覆盖：构建校验与 JSON/Builder 等价、未启用/未声明旧行为、即时与施法消耗/冷却/效果、标签与属性阈值失败原因、目标策略与多目标确定性/失效策略/位置方向/组件标签自定义验证、同 Tick 确定性与并行一致、随机操作不变量与串并行差分、消耗预留/提交/回滚、周期消耗先于效果及失败打断、生命周期绑定/所有权/共享策略拒绝/长期绑定有界/Interrupt 触发、共享/类别/全局多冷却与保护、Start/Execute/End 冷却时机及打断保留、冷却查询与 Reset/SetRemaining/AdjustRemaining、权威激活与重复订单整组拒绝、死亡/despawn/隔离清理、充能释放/开关关闭控制请求绕过校验，以及执行提交一致性回归（准备期资源耗尽/目标销毁、多资源不足与批量写入失败无残留、重复/过期动作通知幂等、支付后目标免疫、冷却回执拒绝的内部错误与恢复、外部冷却阻断执行和五个模板兼容）；`src/ability_gameplay/plugin.rs` 单元测试补充重复 `ActionExecuted` 与过期 `ActionStarted`/`ActionExecuted` 幂等。`tests/attributes.rs` 覆盖 `AttributeSet::try_consume_batch` 原子性与重复属性求和。v2.5.11 新增 `TimerQueue`、`EffectSchedule` 与 `GameplayActivityIndex` 周期堆的随机参考模型差分测试（含相同截止 Tick、取消/重排/压缩/实体批量移除与桶复用），`randomized_gameplay_is_deterministic_across_hash_map_seeds` 重复随机混合场景以覆盖不同 `HashMap` 随机种子，`long_mixed_gameplay_load_keeps_state_and_indexes_bounded` 以 24 Actor / 1,500 Tick 混合操作与周期性 despawn/重建验证状态与索引有界，`memory_layout_report` 单元测试输出各组件与索引布局（`cargo test --locked --features full --lib memory_layout_report -- --nocapture`）。
- 专项性能与示例：[examples/gameplay_showcase.rs](<examples/gameplay_showcase.rs>) 使用 Rust Builder 提供火球术/冲刺/持续治疗/格挡/蓄力攻击五个技能完整场景；[examples/gameplay_perf.rs](<examples/gameplay_perf.rs>) 覆盖未使用角色、使用后空闲、冷却等待/到期/错峰/到期后、瞬发爆发、准备取消、持续引导、高频冷却刷新、反复打断、混合战斗、100,000 Tick 长引导内存稳定性与 128 Actor / 10,000 Tick 长期混合负载（`long_mixed_10k`），报告 P50/P95/P99/max、分离的 game/harness 每 Tick 分配、`ops/tick` 与 `game_alloc/op`、活跃/待处理/失效截止，以及长跑四段时间切片分配/延迟；v2.5.10 起每采样严格校验 1 个模拟 Tick，测量结果、100–20,000 Actor 规模扫描、同机配对 A/B 与剩余分配说明见 [PERFORMANCE.md](<PERFORMANCE.md>)。
