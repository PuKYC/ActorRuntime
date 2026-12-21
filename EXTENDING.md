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

`ActorSet` 标记为 `#[non_exhaustive]`；后续版本可能增加扩展阶段，因此请把集合当作排序锚点，不要对枚举做穷举匹配。本 crate 的 `prelude` 只重导出运行时类型，不重导出 Bevy；使用方应显式同时引入 `bevy::prelude::*` 和 `actor_runtime::prelude::*`。

## 标识符分配规范

扩展消息使用两类标识符：

- `ActorOrder::producer` 按**逻辑生产者**分配，一经分配应保持稳定；每个生产者自己维护单调递增的 `sequence`，并保证同一 Tick 内每个目标、每种消息类型的 `sequence` 不重复。相同 `(producer, sequence)` 的消息组会被整体拒绝。
- `SourceToken` 按**活跃权限来源实例**分配（一个 Buff 实例、一件装备、一条技能限制等）。同一 Actor 上两个独立来源共用 token 时，后写的 `CapabilityUpdate::Set` 会覆盖前者；`Remove` 也只会移除该 token。

`ActorRuntimePlugin` 会初始化 `ExtensionIdAllocator` 资源。宿主在构建 App 时集中调用 `allocate_producer()` / `allocate_source_token()`，把结果存入自己的资源或插件配置；不要在调度系统中临时分配，因为 Bevy 不保证竞争同一资源的无关系统顺序。分配器单调递增且不复用 ID。手工指定 ID 与分配器混用时，宿主必须保证编号范围互不相交。当前阶段使用这个宿主集中分配方案；需要按名称查找或跨插件发布时，再考虑引入注册表。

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
    producer: u32,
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
    ids: Res<ActionCounterIds>,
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
                order: ActorOrder { producer: ids.producer, sequence: 1 },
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

安装方式：

```rust
app.add_plugins(ActorRuntimePlugin);

let ids = {
    let mut allocator = app.world_mut().resource_mut::<ExtensionIdAllocator>();
    ActionCounterIds {
        producer: allocator.allocate_producer(),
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

Effect 模块可以在 `ApplyEffects` 中消费这些结果，在 `PostEffects` 中做二次结算。若扩展产生新的持续效果，用自己的组件保存状态，并在 `PreCollect` 推进它；不要依赖 `ActorEffects` 跨 Tick 保留数据。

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
        .archetype(
            ArchetypeBuilder::new("walker")
                .grant_capabilities(["walk"])
                .grant_states(["run"]),
        )
        .build()
}
```

名称按声明顺序解析为 typed ID。转换和原型可以引用状态、能力、事件和技能名称；未知名称、重复名称、保留事件名以及层级/转换校验失败都会返回 `BuildError`。Builder 还支持：

- `StateBuilder::entry` / `exit` / `blocks` / `modifiers` / `executes_ability` / `fallback`。
- `TransitionBuilder::always` / `after` / `priority` / `guard` / `action`。
- `AbilityBuilder` 与 `AbilitySpec`，用于声明共享技能模板。
- `ArchetypeBuilder`，用于声明初始权限来源。

已有的 typed 原型 [`prototype()`](src/prototype.rs) 就是用这个 Builder 构建的；[`tests/runtime.rs`](tests/runtime.rs) 中的 typed 与 JSON 双套行为测试是两者一致性回归。

## Feature 与验收

```toml
[features]
default = ["assets-json"]
assets-json = ["dep:serde", "dep:serde_json", "dep:serde_path_to_error"]
parallel-dispatch = ["bevy/multi_threaded", "dep:bumpalo"]
full = ["assets-json", "parallel-dispatch"]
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

# 全部可选功能
cargo test --locked --all-features

cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
```

CI 在 `.github/workflows/ci.yml` 中覆盖 `default`、`--no-default-features`、`parallel-dispatch`、`--no-default-features --features parallel-dispatch` 和 `--all-features` 五组组合，并在每组上运行测试与 Clippy。

`demo` 和 `perf` 示例依赖 `assets-json`，因此分别声明了 `required-features = ["assets-json"]`。`custom_plugin` 和 `tests/builder.rs` 不依赖 JSON，可在 `--no-default-features` 下运行。

## 扩展时必须保持的不变量

- `ActorRuntime` 是只读资源。不要移除、替换或临时移出它；这样做会隔离所有现有 Actor，即使之后插回同一个 Runtime 也不会恢复。
- 不要 `take::<ActorInstance>()` 或交换 `ActorInstance` 组件。要卸载 Actor，移除组件或实体；要改变行为，使用消息。
- 同一 Actor 的 Snapshot 只能由核心调度器修改。扩展系统在 `ApplyEffects` / `Simulate` 中只读 `ActorInstance`。
- 从 `ApplyEffects` 之后写出的消息在下一 Tick 处理。需要同 Tick 影响分派的生产者应放在 `Collect`。
- 启用 `parallel-dispatch` 时，自定义 Action / Guard 和并行路径不得依赖跨 Actor 的执行顺序、线程身份或可变全局状态。扩展系统应使用 Bevy 的资源/消息协调，而不是在工作线程中写共享状态。
- 未安装扩展时，插件不会为扩展创建任何 Actor 实例存储；核心只维护 Snapshot、权限来源和定时器。
- Action / Guard 的 `panic` 不在隔离保证内。核心隔离的是返回 `Err`、协调超限或内核错误。
