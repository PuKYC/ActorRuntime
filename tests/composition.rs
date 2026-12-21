use std::time::Duration;

use actor_runtime::prelude::*;
use actor_runtime::prototype;
use bevy::prelude::*;

const TIMESTEP: Duration = Duration::from_millis(10);

fn base_app() -> App {
    let mut app = App::new();
    app.insert_resource(prototype().unwrap())
        .insert_resource(RuntimeSettings {
            fixed_timestep: TIMESTEP,
            ..Default::default()
        });
    app
}

fn allocate(app: &mut App) -> (ActorProducer, ActorProducer, SourceTokenAllocator) {
    let mut ids = app.world_mut().resource_mut::<ExtensionIdAllocator>();
    (
        ActorProducer::new(ids.allocate_producer()),
        ActorProducer::new(ids.allocate_producer()),
        ids.allocate_source_token_allocator(),
    )
}

fn spawn_player(app: &mut App) -> Entity {
    let archetype = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("player")
        .unwrap();
    spawn_actor(app.world_mut(), archetype).unwrap()
}

fn tick(app: &mut App) {
    app.world_mut().run_schedule(FixedUpdate);
}

fn send(app: &mut App, producer: &mut ActorProducer, target: Entity, event: ActorEvent) {
    app.world_mut()
        .write_message(ActorMessage {
            target,
            order: producer.next_order(),
            event,
        })
        .unwrap();
}

fn ability(app: &App, name: &str) -> ActorEvent {
    app.world()
        .resource::<ActorRuntime>()
        .request_ability(name)
        .unwrap()
}

// --- Four mock extension plugins -----------------------------------------

#[derive(Component)]
struct Health(i32);

struct MockAttributePlugin;

fn attribute_regen(mut health: Query<&mut Health>) {
    for mut health in &mut health {
        health.0 = (health.0 + 1).min(100);
    }
}

fn attribute_damage(effects: Res<ActorEffects>, mut health: Query<&mut Health>) {
    for &(entity, effect) in effects.effects() {
        if matches!(effect, ActorEffect::ActionExecuted(_))
            && let Ok(mut health) = health.get_mut(entity)
        {
            health.0 -= 10;
        }
    }
}

impl Plugin for MockAttributePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, attribute_regen.in_set(ActorSet::PreCollect))
            .add_systems(FixedUpdate, attribute_damage.in_set(ActorSet::PostEffects));
    }
}

#[derive(Component)]
struct Cooldown(u32);

struct MockCooldownPlugin;

fn cooldown_tick(mut cooldowns: Query<&mut Cooldown>) {
    for mut cooldown in &mut cooldowns {
        cooldown.0 = cooldown.0.saturating_sub(1);
    }
}

fn cooldown_trigger(effects: Res<ActorEffects>, mut cooldowns: Query<&mut Cooldown>) {
    for &(entity, effect) in effects.effects() {
        if matches!(effect, ActorEffect::ActionExecuted(_))
            && let Ok(mut cooldown) = cooldowns.get_mut(entity)
            && cooldown.0 == 0
        {
            cooldown.0 = 2;
        }
    }
}

impl Plugin for MockCooldownPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, cooldown_tick.in_set(ActorSet::PreCollect))
            .add_systems(FixedUpdate, cooldown_trigger.in_set(ActorSet::ApplyEffects));
    }
}

#[derive(Component)]
struct FlightBuff {
    remaining: u32,
    source: Option<SourceToken>,
}

struct MockBuffPlugin;

fn buff_tick(
    runtime: Res<ActorRuntime>,
    mut ids: ResMut<MockBuffIds>,
    mut buffs: Query<(Entity, &mut FlightBuff)>,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    let flight = runtime.capability_id("flight").unwrap();
    let fly = runtime.state_key("actor.movement.fly").unwrap();
    for (entity, mut buff) in &mut buffs {
        if buff.remaining == 0 {
            continue;
        }
        buff.remaining -= 1;
        if buff.remaining == 0
            && let Some(source) = buff.source.take()
        {
            let _ = (flight, fly);
            capabilities.write(CapabilityMessage {
                target: entity,
                order: ids.producer.next_order(),
                update: CapabilityUpdate::Remove(source),
            });
        }
    }
}

fn buff_trigger(
    runtime: Res<ActorRuntime>,
    mut ids: ResMut<MockBuffIds>,
    effects: Res<ActorEffects>,
    mut buffs: Query<&mut FlightBuff>,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    let flight = runtime.capability_id("flight").unwrap();
    let fly = runtime.state_key("actor.movement.fly").unwrap();
    for &(entity, effect) in effects.effects() {
        if !matches!(effect, ActorEffect::ActionExecuted(_)) {
            continue;
        }
        let Ok(mut buff) = buffs.get_mut(entity) else {
            continue;
        };
        if buff.remaining != 0 {
            continue;
        }
        let source = ids.tokens.allocate();
        buff.remaining = 2;
        buff.source = Some(source);
        capabilities.write(CapabilityMessage {
            target: entity,
            order: ids.producer.next_order(),
            update: CapabilityUpdate::Set(
                source,
                PermissionSource {
                    grant_states: vec![fly],
                    grant_capabilities: vec![flight],
                    ..Default::default()
                },
            ),
        });
    }
}

#[derive(Resource)]
struct MockBuffIds {
    producer: ActorProducer,
    tokens: SourceTokenAllocator,
}

impl Plugin for MockBuffPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, buff_tick.in_set(ActorSet::PreCollect))
            .add_systems(FixedUpdate, buff_trigger.in_set(ActorSet::ApplyEffects));
    }
}

#[derive(Component, Default)]
struct CombatStats {
    executions: u32,
}

struct MockCombatPlugin;

fn combat_counts(effects: Res<ActorEffects>, mut stats: Query<&mut CombatStats>) {
    for &(entity, effect) in effects.effects() {
        if matches!(effect, ActorEffect::ActionExecuted(_))
            && let Ok(mut stats) = stats.get_mut(entity)
        {
            stats.executions += 1;
        }
    }
}

impl Plugin for MockCombatPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, combat_counts.in_set(ActorSet::ApplyEffects));
    }
}

#[test]
fn multiple_mock_plugins_compose_through_public_api() {
    let mut app = base_app();
    app.add_plugins((
        ActorRuntimePlugin,
        MockAttributePlugin,
        MockBuffPlugin,
        MockCooldownPlugin,
        MockCombatPlugin,
    ));
    let (mut host, buff_producer, buff_tokens) = {
        let mut ids = app.world_mut().resource_mut::<ExtensionIdAllocator>();
        (
            ActorProducer::new(ids.allocate_producer()),
            ActorProducer::new(ids.allocate_producer()),
            ids.allocate_source_token_allocator(),
        )
    };
    app.insert_resource(MockBuffIds {
        producer: buff_producer,
        tokens: buff_tokens,
    });
    let entity = spawn_player(&mut app);
    app.world_mut().entity_mut(entity).insert((
        Health(50),
        Cooldown(0),
        FlightBuff {
            remaining: 0,
            source: None,
        },
        CombatStats::default(),
    ));

    let attack = ability(&app, "attack");
    send(&mut app, &mut host, entity, ActorEvent::Move);
    send(&mut app, &mut host, entity, attack);
    tick(&mut app);

    assert_eq!(app.world().get::<Health>(entity).unwrap().0, 41);
    assert_eq!(app.world().get::<Cooldown>(entity).unwrap().0, 2);
    assert_eq!(
        app.world().get::<CombatStats>(entity).unwrap().executions,
        1
    );
    let buff = app.world().get::<FlightBuff>(entity).unwrap();
    assert_eq!(buff.remaining, 2);
    assert!(buff.source.is_some());
    let actor = app.world().get::<ActorInstance>(entity).unwrap();
    assert_eq!(actor.movement(), MovementIntent::Run);
    assert!(actor.action().is_some());

    // The buff's CapabilityMessage was written in ApplyEffects, so it applies
    // on this tick and lets the actor fly.
    send(&mut app, &mut host, entity, ActorEvent::Fly);
    tick(&mut app);
    assert_eq!(app.world().get::<Health>(entity).unwrap().0, 42);
    assert_eq!(app.world().get::<Cooldown>(entity).unwrap().0, 1);
    assert_eq!(app.world().get::<FlightBuff>(entity).unwrap().remaining, 1);
    let actor = app.world().get::<ActorInstance>(entity).unwrap();
    assert_eq!(actor.movement(), MovementIntent::Fly);
    let flight = app
        .world()
        .resource::<ActorRuntime>()
        .capability_id("flight")
        .unwrap();
    assert!(actor.has_capability(flight));

    // The buff expires in PreCollect, writes Remove, and applies in the same
    // tick, so flight falls back automatically.
    tick(&mut app);
    assert_eq!(app.world().get::<Health>(entity).unwrap().0, 43);
    assert_eq!(app.world().get::<Cooldown>(entity).unwrap().0, 0);
    let buff = app.world().get::<FlightBuff>(entity).unwrap();
    assert_eq!(buff.remaining, 0);
    assert!(buff.source.is_none());
    let actor = app.world().get::<ActorInstance>(entity).unwrap();
    assert_eq!(actor.movement(), MovementIntent::Idle);
    assert!(!actor.has_capability(flight));
    assert_eq!(
        app.world().get::<CombatStats>(entity).unwrap().executions,
        1
    );
    assert!(
        app.world()
            .resource::<ActorEffects>()
            .diagnostics()
            .is_empty()
    );
}

// --- Acceptance-shaped freeze plugin -------------------------------------

#[derive(Component)]
struct Frozen {
    remaining: u32,
    source: SourceToken,
}

#[derive(Resource)]
struct FreezeIds {
    producer: ActorProducer,
    tokens: SourceTokenAllocator,
    duration: u32,
}

struct FreezePlugin;

fn apply_freeze(
    runtime: Res<ActorRuntime>,
    effects: Res<ActorEffects>,
    mut ids: ResMut<FreezeIds>,
    frozen: Query<&Frozen>,
    mut commands: Commands,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    let walk = runtime.capability_id("walk").unwrap();
    for &(entity, effect) in effects.effects() {
        if !matches!(effect, ActorEffect::ActionExecuted(_)) || frozen.contains(entity) {
            continue;
        }
        let source = ids.tokens.allocate();
        capabilities.write(CapabilityMessage {
            target: entity,
            order: ids.producer.next_order(),
            update: CapabilityUpdate::Set(
                source,
                PermissionSource {
                    block_capabilities: vec![walk],
                    ..Default::default()
                },
            ),
        });
        commands.entity(entity).insert(Frozen {
            remaining: ids.duration,
            source,
        });
    }
}

fn advance_freeze(
    mut ids: ResMut<FreezeIds>,
    mut frozen: Query<(Entity, &mut Frozen)>,
    mut commands: Commands,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    for (entity, mut freeze) in &mut frozen {
        freeze.remaining -= 1;
        if freeze.remaining == 0 {
            capabilities.write(CapabilityMessage {
                target: entity,
                order: ids.producer.next_order(),
                update: CapabilityUpdate::Remove(freeze.source),
            });
            commands.entity(entity).remove::<Frozen>();
        }
    }
}

impl Plugin for FreezePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, advance_freeze.in_set(ActorSet::PreCollect))
            .add_systems(FixedUpdate, apply_freeze.in_set(ActorSet::ApplyEffects));
    }
}

#[derive(Debug, PartialEq)]
struct FreezeFrame {
    tick: u64,
    parallel: bool,
    movement: Vec<MovementIntent>,
    has_walk: Vec<bool>,
    frozen: Vec<bool>,
    effects: Vec<(usize, ActorEffect)>,
}

fn run_freeze(mode: ActorDispatchMode) -> Vec<FreezeFrame> {
    let mut app = base_app();
    app.insert_resource(mode)
        .add_plugins((ActorRuntimePlugin, FreezePlugin));
    let (mut host, producer, tokens) = allocate(&mut app);
    app.insert_resource(FreezeIds {
        producer,
        tokens,
        duration: 3,
    });
    let actors: Vec<Entity> = (0..4).map(|_| spawn_player(&mut app)).collect();
    let walk = app
        .world()
        .resource::<ActorRuntime>()
        .capability_id("walk")
        .unwrap();

    (1..=5)
        .map(|tick_number| {
            for &actor in &actors {
                if tick_number == 1 || tick_number == 3 || tick_number == 5 {
                    send(&mut app, &mut host, actor, ActorEvent::Move);
                }
            }
            if tick_number == 1 {
                let attack = ability(&app, "attack");
                for &actor in &actors {
                    send(&mut app, &mut host, actor, attack);
                }
            }
            tick(&mut app);
            let world = app.world();
            let output = world.resource::<ActorEffects>();
            let label = |entity: Entity| actors.iter().position(|&actor| actor == entity).unwrap();
            let frame = FreezeFrame {
                tick: output.tick(),
                parallel: output.parallel_tasks() > 0,
                movement: actors
                    .iter()
                    .map(|actor| world.get::<ActorInstance>(*actor).unwrap().movement())
                    .collect(),
                has_walk: actors
                    .iter()
                    .map(|actor| {
                        world
                            .get::<ActorInstance>(*actor)
                            .unwrap()
                            .has_capability(walk)
                    })
                    .collect(),
                frozen: actors
                    .iter()
                    .map(|actor| world.get::<Frozen>(*actor).is_some())
                    .collect(),
                effects: output
                    .effects()
                    .iter()
                    .map(|&(entity, effect)| (label(entity), effect))
                    .collect(),
            };
            assert!(output.diagnostics().is_empty(), "tick {}", frame.tick);
            frame
        })
        .collect()
}

#[test]
fn freeze_plugin_uses_public_api_with_duration_restriction_and_expiry() {
    let frames = run_freeze(ActorDispatchMode::Serial);
    let movement: Vec<_> = frames.iter().map(|frame| frame.movement[0]).collect();
    assert_eq!(
        movement,
        [
            MovementIntent::Run,
            MovementIntent::Idle,
            MovementIntent::Idle,
            MovementIntent::Idle,
            MovementIntent::Run,
        ]
    );
    assert!(frames[0].has_walk.iter().all(|&walk| walk));
    assert!(!frames[1].has_walk.iter().any(|&walk| walk));
    assert!(frames[1].frozen.iter().all(|&frozen| frozen));
    assert!(frames[2].frozen.iter().all(|&frozen| frozen));
    // Expiry happens in PreCollect of tick 4: permission is restored then,
    // while the next Move arrives on tick 5.
    assert!(frames[3].has_walk.iter().all(|&walk| walk));
    assert!(!frames[3].frozen.iter().any(|&frozen| frozen));
    assert_eq!(frames[3].movement, vec![MovementIntent::Idle; 4]);
    assert_eq!(frames[4].movement, vec![MovementIntent::Run; 4]);
    assert!(!frames.iter().any(|frame| frame.parallel));
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
#[test]
fn freeze_plugin_is_identical_under_serial_and_parallel_dispatch() {
    use bevy::tasks::{ComputeTaskPool, TaskPoolBuilder};

    ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(3).build());
    let serial = run_freeze(ActorDispatchMode::Serial);
    let parallel = run_freeze(ActorDispatchMode::Parallel { min_actors: 2 });
    assert!(parallel.iter().any(|frame| frame.parallel));
    assert_eq!(serial.len(), parallel.len());
    for (serial, parallel) in serial.iter().zip(&parallel) {
        assert_eq!(serial.tick, parallel.tick);
        assert_eq!(serial.movement, parallel.movement);
        assert_eq!(serial.has_walk, parallel.has_walk);
        assert_eq!(serial.frozen, parallel.frozen);
        assert_eq!(serial.effects, parallel.effects);
    }
}

// --- Same-phase ordering through Bevy SystemSet --------------------------

#[derive(SystemSet, Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum CombatPhases {
    Damage,
    Shield,
    Healing,
    Death,
}

#[derive(Resource, Default)]
struct PhaseLog(Vec<&'static str>);

fn log_damage(mut log: ResMut<PhaseLog>) {
    log.0.push("damage");
}

fn log_shield(mut log: ResMut<PhaseLog>) {
    log.0.push("shield");
}

fn log_healing(mut log: ResMut<PhaseLog>) {
    log.0.push("healing");
}

fn log_death(mut log: ResMut<PhaseLog>) {
    log.0.push("death");
}

#[test]
fn same_phase_plugins_are_ordered_with_bevy_system_sets() {
    let mut app = base_app();
    app.add_plugins(ActorRuntimePlugin)
        .init_resource::<PhaseLog>()
        .configure_sets(
            FixedUpdate,
            (
                CombatPhases::Damage,
                CombatPhases::Shield,
                CombatPhases::Healing,
                CombatPhases::Death,
            )
                .chain()
                .in_set(ActorSet::ApplyEffects),
        )
        .add_systems(FixedUpdate, log_death.in_set(CombatPhases::Death))
        .add_systems(FixedUpdate, log_healing.in_set(CombatPhases::Healing))
        .add_systems(FixedUpdate, log_damage.in_set(CombatPhases::Damage))
        .add_systems(FixedUpdate, log_shield.in_set(CombatPhases::Shield));

    tick(&mut app);
    assert_eq!(
        app.world().resource::<PhaseLog>().0,
        ["damage", "shield", "healing", "death"]
    );
}
