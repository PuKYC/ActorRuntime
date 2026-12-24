use actor_runtime::{prelude::*, prototype};
use bevy::prelude::*;

fn app() -> App {
    let mut a = App::new();
    a.insert_resource(prototype().unwrap())
        .add_plugins(ActorRuntimePlugin);
    a
}
#[test]
fn collected_messages_skip_removed_actors_but_keep_live_work() {
    let mut src = app();
    let rt = src.world().resource::<ActorRuntime>();
    let player = rt.archetype_id("player").unwrap();
    let attack = rt.request_ability("attack").unwrap();
    let w = src.world_mut();
    let gone = spawn_actor(w, player).unwrap();
    let detached = spawn_actor(w, player).unwrap();
    let live = spawn_actor(w, player).unwrap();
    let mut producer = ActorProducer::new(8);
    for target in [gone, live, detached] {
        w.write_message(ActorMessage {
            target,
            order: producer.next_order(),
            event: attack,
        });
        w.write_message(CapabilityMessage {
            target,
            order: producer.next_order(),
            update: CapabilityUpdate::Remove(SourceToken(10)),
        });
    }
    w.run_schedule(Last);
    w.despawn(gone);
    w.entity_mut(detached).remove::<ActorInstance>();
    let parts = WorldParts::capture(w).unwrap();
    assert_eq!(parts.runtime.inbox.len(), 2);
    let mut dst = app();
    let new = dst.world_mut().spawn_empty().id();
    let mapped = parts
        .try_map_entities(|e| (e == live).then_some(new).ok_or(e))
        .unwrap();
    mapped.restore(dst.world_mut()).unwrap();
    w.run_schedule(FixedUpdate);
    dst.world_mut().run_schedule(FixedUpdate);
    assert!(w.get::<ActorInstance>(live).unwrap().action().is_some());
    assert_eq!(
        WorldParts::capture(w)
            .unwrap()
            .try_map_entities(|e| (e == live).then_some(new).ok_or(e))
            .unwrap(),
        WorldParts::capture(dst.world()).unwrap()
    );
}

#[test]
fn deferred_work_does_not_outlive_a_same_tick_spawn() {
    let mut src = app();
    src.add_systems(
        FixedUpdate,
        (|w: &mut World| {
            let player = w.resource::<ActorRuntime>().archetype_id("player").unwrap();
            let target = spawn_actor(w, player).unwrap();
            w.write_message(ActorMessage {
                target,
                order: ActorProducer::new(8).next_order(),
                event: ActorEvent::Move,
            });
        })
        .in_set(ActorSet::Collect),
    );
    let w = src.world_mut();
    w.run_schedule(FixedUpdate);
    let before = WorldParts::capture(w).unwrap();
    assert_eq!(before.runtime.inbox.len(), 1);
    w.despawn(before.entities[0].entity);
    let after = WorldParts::capture(w).unwrap();
    assert!(after.runtime.inbox.is_empty());
    assert_eq!(after.restore(app().world_mut()).unwrap().actors, 0);
}

#[test]
fn capture_rejects_invalid_live_inbox_entries() {
    for capability in [false, true] {
        let mut src = app();
        let player = src
            .world()
            .resource::<ActorRuntime>()
            .archetype_id("player")
            .unwrap();
        let w = src.world_mut();
        let target = spawn_actor(w, player).unwrap();
        let order = ActorProducer::new(8).next_order();
        if capability {
            w.write_message(CapabilityMessage {
                target,
                order,
                update: CapabilityUpdate::Set(
                    SourceToken(10),
                    PermissionSource {
                        grant_capabilities: vec![CapabilityId::from_raw(u32::MAX)],
                        ..default()
                    },
                ),
            });
        } else {
            w.write_message(ActorMessage {
                target,
                order,
                event: ActorEvent::RequestAbility(AbilityId::from_raw(u32::MAX)),
            });
        }
        w.run_schedule(Last);
        assert_eq!(WorldParts::capture(w), Err(CaptureError::InvalidInbox));
    }
}

#[test]
fn reverse_mapping_preserves_independent_actors_but_reorders_output() {
    let mut src = app();
    let mut dst = app();
    let player = src
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("player")
        .unwrap();
    let mut producer = ActorProducer::new(8);
    let ids = std::array::from_fn::<_, 3, _>(|_| spawn_actor(src.world_mut(), player).unwrap());
    let mut reversed = ids.map(|_| dst.world_mut().spawn_empty().id());
    reversed.reverse();
    for target in ids {
        src.world_mut().write_message(ActorMessage {
            target,
            order: producer.next_order(),
            event: ActorEvent::Move,
        });
    }
    src.world_mut().run_schedule(Last);
    let index = |list: &[Entity], e| list.iter().position(|&id| id == e).unwrap();
    WorldParts::capture(src.world())
        .unwrap()
        .try_map_entities(|e| Ok::<_, ()>(reversed[index(&ids, e)]))
        .unwrap()
        .restore(dst.world_mut())
        .unwrap();
    let run = |app: &mut App, list: &[Entity]| {
        app.world_mut().run_schedule(FixedUpdate);
        let mut p = WorldParts::capture(app.world())
            .unwrap()
            .try_map_entities(|e| Ok::<_, ()>(index(list, e)))
            .unwrap();
        p.entities.sort_by_key(|e| e.entity);
        let mut output: Vec<_> = app
            .world()
            .resource::<ActorEffects>()
            .effects()
            .iter()
            .map(|&(e, effect)| (index(list, e), effect))
            .collect();
        let mut order: Vec<_> = output.iter().map(|x| x.0).collect();
        order.dedup();
        output.sort_by_key(|x| x.0);
        (p, output, order)
    };
    let (a, events, mut order) = run(&mut src, &ids);
    let (b, restored, actual) = run(&mut dst, &reversed);
    assert_eq!(a, b);
    assert_eq!(events, restored);
    assert_eq!(order.len(), 3);
    order.reverse();
    assert_eq!(order, actual);
}

#[test]
fn fixed_update_is_busy_even_without_messages() {
    let mut a = app();
    a.add_systems(
        FixedUpdate,
        (|world: &mut World| {
            assert_eq!(WorldParts::capture(world), Err(CaptureError::RuntimeBusy));
        })
        .in_set(ActorSet::Collect),
    );
    a.world_mut().run_schedule(FixedUpdate);
    assert!(WorldParts::capture(a.world()).is_ok());
}

#[test]
fn permission_sources_and_action_counter_survive_death() {
    let mut a = app();
    let rt = a.world().resource::<ActorRuntime>();
    let player = rt.archetype_id("player").unwrap();
    let flight = rt.capability_id("flight").unwrap();
    let attack = rt.request_ability("attack").unwrap();
    let e = spawn_actor(a.world_mut(), player).unwrap();
    let mut producer = ActorProducer::new(4);
    a.world_mut().write_message(CapabilityMessage {
        target: e,
        order: producer.next_order(),
        update: CapabilityUpdate::Set(
            SourceToken(10),
            PermissionSource {
                grant_capabilities: vec![flight],
                ..Default::default()
            },
        ),
    });
    for event in [attack, ActorEvent::Die] {
        a.world_mut().write_message(ActorMessage {
            target: e,
            event,
            order: producer.next_order(),
        });
        a.world_mut().run_schedule(FixedUpdate);
    }
    let mut b = app();
    let t = b.world_mut().spawn_empty().id();
    let p = WorldParts::capture(a.world())
        .unwrap()
        .try_map_entities(|_| Ok::<_, ()>(t))
        .unwrap();
    let mut bad = p.clone();
    let sources = &mut bad.entities[0].actor.as_mut().unwrap().permissions.sources;
    sources.push(sources[0].clone());
    assert!(matches!(
        bad.restore(b.world_mut()),
        Err(RestoreError::Permission { .. })
    ));
    p.restore(b.world_mut()).unwrap();
    for event in [ActorEvent::Revive, attack] {
        b.world_mut().write_message(ActorMessage {
            target: t,
            event,
            order: producer.next_order(),
        });
    }
    b.world_mut().run_schedule(FixedUpdate);
    let actor = b.world().get::<ActorInstance>(t).unwrap();
    assert!(actor.has_capability(flight));
    assert_eq!(actor.action().unwrap().instance.raw(), 2);
}
#[test]
fn initial_notifications_and_builtin_timers_survive_once() {
    fn signal(_: &ActionArgs<'_>, out: &mut ActionWriter<'_, '_>) -> Result<(), &'static str> {
        out.signal(91);
        Ok(())
    }
    let setup = || {
        let rt = ActorBuilder::new("x")
            .event("actor.die")
            .event("actor.revive")
            .state(StateBuilder::compound("x", "x.alive"))
            .state(StateBuilder::parallel("x.alive").parent("x"))
            .state(
                StateBuilder::atomic("x.idle")
                    .parent("x.alive")
                    .entry(signal),
            )
            .state(StateBuilder::atomic("x.dead").parent("x"))
            .transition(TransitionBuilder::event("death", "x.alive", "actor.die").target("x.dead"))
            .transition(
                TransitionBuilder::event("revive", "x.dead", "actor.revive").target("x.alive"),
            )
            .transition(
                TransitionBuilder::after("later", "x.idle", std::time::Duration::from_millis(30))
                    .action(signal),
            )
            .archetype(ArchetypeBuilder::new("x"))
            .build()
            .unwrap();
        let mut a = App::new();
        a.insert_resource(rt).add_plugins(ActorRuntimePlugin);
        a
    };
    let mut a = setup();
    let id = a
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("x")
        .unwrap();
    spawn_actor(a.world_mut(), id).unwrap();
    let mut b = setup();
    let t = b.world_mut().spawn_empty().id();
    let p = WorldParts::capture(a.world())
        .unwrap()
        .try_map_entities(|_| Ok::<_, ()>(t))
        .unwrap();
    assert_eq!(p.runtime.initial, vec![(t, ActorEffect::Signal(91))]);
    p.restore(b.world_mut()).unwrap();
    assert!(b.world().resource::<ActorEffects>().effects().is_empty());
    for count in [1, 1, 0] {
        b.world_mut().run_schedule(FixedUpdate);
        assert_eq!(b.world().resource::<ActorEffects>().effects().len(), count);
    }
}

#[test]
fn timers_messages_and_failed_preparation() {
    let mut a = app();
    let rt = a.world().resource::<ActorRuntime>();
    let event = rt.custom_event("demo.timer", 4).unwrap();
    let player = rt.archetype_id("player").unwrap();
    let e = spawn_actor(a.world_mut(), player).unwrap();
    let mut producer = ActorProducer::new(8);
    a.world_mut().write_message(ActorMessage {
        target: e,
        event,
        order: producer.next_order(),
    });
    assert_eq!(
        WorldParts::capture(a.world()),
        Err(CaptureError::PendingExternalMessages)
    );
    a.world_mut().run_schedule(FixedUpdate);
    a.world_mut().write_message(ActorMessage {
        target: e,
        event: ActorEvent::Move,
        order: producer.next_order(),
    });
    a.world_mut().run_schedule(Last);
    let saved = WorldParts::capture(a.world()).unwrap();
    assert_eq!(saved.runtime.timers.entries.len(), 3);
    let mut b = app();
    b.world_mut().spawn_empty();
    let other = b.world_mut().spawn_empty().id();
    let saved = saved
        .try_map_entities(|id| (id == e).then_some("player").ok_or(()))
        .unwrap()
        .try_map_entities(|name| (name == "player").then_some(other).ok_or(()))
        .unwrap();
    let mut bad = saved.clone();
    bad.runtime.timers.entries.pop();
    assert!(bad.restore(b.world_mut()).is_err());
    let mut bad = saved.clone();
    bad.entities[0]
        .actor
        .as_mut()
        .unwrap()
        .machine
        .config
        .clear();
    assert!(bad.restore(b.world_mut()).is_err());
    drop(saved.clone().prepare(b.world_mut()).unwrap());
    assert!(b.world().get::<ActorInstance>(other).is_none());
    assert_eq!(b.world().resource::<ActorEffects>().tick(), 0);
    assert_eq!(saved.clone().restore(b.world_mut()).unwrap().actors, 1);
    assert_eq!(WorldParts::capture(b.world()).unwrap(), saved);
    for _ in 0..4 {
        a.world_mut().run_schedule(FixedUpdate);
        b.world_mut().run_schedule(FixedUpdate);
        let out = |a: &App| {
            a.world()
                .resource::<ActorEffects>()
                .effects()
                .iter()
                .map(|x| x.1)
                .collect::<Vec<_>>()
        };
        assert_eq!(out(&a), out(&b));
    }
}
#[test]
fn allocator_regressions_are_atomic() {
    let mut a = ExtensionIdAllocator::default();
    let mut s = a.allocate_source_token_allocator();
    let p = s.to_parts();
    s.allocate();
    assert!(s.restore_parts(p).is_err());
    assert_eq!(s.next(), 1);
    assert!(
        a.restore_parts(ExtensionIdAllocatorParts::new(0, 0))
            .is_err()
    );
    assert_eq!(a.to_parts().next_source_token, 1 << 32);
}
#[cfg(feature = "attributes")]
#[test]
fn dirty_is_preserved_and_clean_cache_checked() {
    let r = prototype().unwrap();
    let mut a = AttributeSet::new(r.attribute_registry());
    a.set_base(r.attribute_id("MaxMana").unwrap(), 10.).unwrap();
    let mut b = AttributeSet::from_parts(r.attribute_registry(), a.view().to_parts()).unwrap();
    assert_eq!(a.to_parts(), b.to_parts());
    assert_eq!(a.recalculate(), b.recalculate());
    let mut p = b.into_parts();
    p.values[0].current = Some(0.);
    assert!(AttributeSet::from_parts(r.attribute_registry(), p).is_err());
}
#[cfg(feature = "tags")]
#[test]
fn inherited_counts_are_rebuilt() {
    let r = prototype().unwrap();
    let mut t = TagSet::new(r.tag_registry());
    let id = r.tag_id("Damage.Magic.Fire").unwrap();
    for i in 1..=2 {
        t.grant(SourceToken(i), id);
    }
    let mut p = t.view().to_parts();
    let mut copy = TagSet::from_parts(r.tag_registry(), p.clone()).unwrap();
    copy.remove_source(SourceToken(1));
    assert!(copy.has(r.tag_id("Damage").unwrap()));
    p.contributions[0].tags.push(id);
    assert!(TagSet::from_parts(r.tag_registry(), p).is_err());
}
