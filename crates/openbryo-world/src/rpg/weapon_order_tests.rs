//! A synthetic ordered shot must have the same consequences as a normal NPC
//! attack, even when the actor has a different ongoing StartCombat target.
use super::*;
use crate::{
    combat::test_support as ts,
    director::ScriptDirector,
    radiant::RadiantAiState,
    script::{FN_FIRE_WEAPON, FN_SET_ACTOR_VALUE, FN_USE_WEAPON},
};

const SHOOTER: u32 = 101;
const VICTIM: u32 = 102;
const OTHER: u32 = 103;
const GUN: u32 = ts::WEAP_PISTOL;

fn world(essential: bool) -> (EsmIndex, Scene, RpgState, Vec<ActorRuntime>) {
    let mut esm = ts::esm_with(vec![
        ts::npc(SHOOTER, &[], 0, false, Some(GUN)),
        ts::npc(VICTIM, &[], 0, essential, None),
    ]);
    esm.weapons.get_mut(&GUN).unwrap().combat.ammo_use = 1;
    let scene = super::tests::combat_scene(vec![
        ts::actor(SHOOTER, Vec3::ZERO, Some(GUN)),
        ts::actor(VICTIM, Vec3::Y.scale(400.), None),
        ts::actor(OTHER, Vec3::X.scale(450.), None),
    ]);
    let state = RpgState::default();
    let mut live = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &state);
    live[0].attack_cooldown = 0.;
    (esm, scene, state, live)
}

fn order(
    esm: &EsmIndex,
    scene: &Scene,
    state: &mut RpgState,
    live: &mut [ActorRuntime],
    refs: [u32; 3],
    count: u8,
    health: Option<u8>,
) {
    let mut dir = ScriptDirector::new();
    let mut ai = RadiantAiState::new(scene, esm);
    dir.refresh_world_snapshot(scene, esm, state, &ai, live, Vec3::ZERO, false);
    let command = |op: u16, args: &[u8]| {
        let mut code = op.to_le_bytes().to_vec();
        code.extend_from_slice(&(args.len() as u16).to_le_bytes());
        code.extend_from_slice(args);
        code
    };
    let ctx = ScriptContext { self_ref_id: SHOOTER, owner_id: SHOOTER, ..Default::default() };
    let mut report = ScriptExecReport::default();
    if let Some(hp) = health {
        let set =
            [vec![0x1c, 0, 3, 0], command(FN_SET_ACTOR_VALUE, &[2, 0, 16, 0, b'n', hp, 0, 0, 0])]
                .concat();
        report.merge(ScriptVm::execute(&set, &refs, esm, state, &ctx));
        assert_eq!(state.world_snapshot.actors[&VICTIM].health, hp as f32);
    }
    let code =
        command(FN_USE_WEAPON, &[4, 0, b'r', 1, 0, b'r', 2, 0, b'r', 3, 0, b'n', count, 0, 0, 0]);
    report.merge(ScriptVm::execute(&code, &refs, esm, state, &ctx));
    assert!(report.unknown_opcodes.is_empty());
    let out = dir.ingest_external_report(report, scene, esm, state, &mut ai, live, Vec3::ZERO, 12.);
    assert!(out.deaths.is_empty());
    if refs[1] == SHOOTER {
        assert!(out.weapon_fires.is_empty());
    }
}

fn tick(
    esm: &EsmIndex,
    scene: &Scene,
    state: &mut RpgState,
    live: &mut [ActorRuntime],
) -> CombatTickEvents {
    step_actors_ai_rpg(
        1. / 30.,
        Vec3::Z.scale(2000.),
        0.,
        &scene.actors,
        live,
        &scene.collider,
        false,
        Some(esm),
        state,
    )
}

#[test]
fn use_weapon_shares_one_damage_and_cooldown_path_with_equipped_npc_fire() {
    let (esm, scene, mut state, mut live) = world(false);
    let ordinary = {
        let mut control = live.clone();
        control[0].combat_target = Some(VICTIM);
        let ev = tick(&esm, &scene, &mut state.clone(), &mut control);
        assert_eq!(ev.npc_hits.len(), 1);
        control[1].hp
    };
    live[0].combat_target = Some(OTHER);
    order(&esm, &scene, &mut state, &mut live, [GUN, SHOOTER, VICTIM], 2, None);
    assert_eq!(live[1].hp, 80.);
    assert!(state.active_noise_events.is_empty());
    for shot in 1..=2 {
        let ev = tick(&esm, &scene, &mut state, &mut live);
        assert_eq!((ev.tracers.len(), ev.npc_hits.len()), (1, 1));
        assert_eq!(ev.tracers[0].ordered_weapon, Some(GUN));
        assert_eq!(ev.npc_hits[0].victim_ref_id, VICTIM);
        assert_eq!(ev.npc_hits[0].weapon_id, Some(GUN));
        assert_eq!(live[0].combat_target, Some(OTHER));
        assert_eq!(live[2].hp, 80.);
        assert_eq!(live[0].shots_fired, shot);
        if shot == 1 {
            assert_eq!(live[1].hp, ordinary);
        }
        assert!(live[0].attack_cooldown > 0.);
        assert!(tick(&esm, &scene, &mut state, &mut live).tracers.is_empty());
        while live[0].attack_cooldown > 1. / 30. {
            assert!(tick(&esm, &scene, &mut state, &mut live).tracers.is_empty());
        }
    }
    assert!(live[0].weapon_order.is_none());
    let ev = tick(&esm, &scene, &mut state, &mut live);
    assert_eq!(ev.tracers[0].ordered_weapon, None);
    assert_eq!(ev.npc_hits[0].victim_ref_id, OTHER);
}

#[test]
fn use_weapon_rechecks_actor_liveness_equipment_range_and_geometry() {
    for case in [
        "zero",
        "bad gun",
        "no target",
        "self",
        "marker",
        "disabled",
        "dead",
        "unconscious",
        "unequipped",
        "changed",
        "wall",
        "range",
    ] {
        let (mut esm, mut scene, mut state, mut live) = world(false);
        let mut refs = [GUN, SHOOTER, VICTIM];
        match case {
            "bad gun" => refs[0] = 0x999,
            "no target" => refs[2] = 0x900,
            "self" => refs[2] = SHOOTER,
            "marker" => refs[1] = 0x222,
            "range" => esm.weapons.get_mut(&GUN).unwrap().combat.max_range = 70.,
            "wall" => scene.collider.add_triangle(
                Vec3::new(-500., 100., 0.),
                Vec3::new(500., 100., 0.),
                Vec3::new(0., 100., 500.),
            ),
            _ => (),
        }
        order(&esm, &scene, &mut state, &mut live, refs, u8::from(case != "zero"), None);
        match case {
            "disabled" => {
                state.disabled_refs.insert(VICTIM);
            }
            "dead" => live[0].state = ActorAiState::Dead,
            "unconscious" => live[1].unconscious_timer = 1.,
            "unequipped" => {
                state.actor_equipped.insert(SHOOTER, vec![]);
            }
            "changed" => {
                let mut other = ts::pistol();
                other.form_id = 500;
                esm.weapons.insert(500, other);
                state.actor_equipped.insert(SHOOTER, vec![500]);
            }
            _ => (),
        }
        let ev = tick(&esm, &scene, &mut state, &mut live);
        assert!(
            ev.tracers.is_empty() && ev.npc_hits.is_empty() && ev.npc_kills.is_empty(),
            "{case}"
        );
        assert_eq!(live[1].hp, 80., "{case}");
        assert!(live[0].weapon_order.is_none(), "{case}");
        assert_eq!(live[0].shots_fired, 0);
    }
}

#[test]
fn set_health_then_directed_fire_respects_essential_and_death_guards() {
    for essential in [false, true] {
        let (esm, scene, mut state, mut live) = world(essential);
        order(&esm, &scene, &mut state, &mut live, [GUN, SHOOTER, VICTIM], 3, Some(1));
        assert_eq!(live[1].hp, 1.);
        assert!(!state.script_locals.contains_key(&(VICTIM, 0x8010)));
        let ev = tick(&esm, &scene, &mut state, &mut live);
        assert_eq!((ev.tracers.len(), ev.npc_hits.len()), (1, 1));
        assert_eq!(ev.knocked_out.len(), usize::from(essential));
        assert_eq!(ev.npc_kills.len(), usize::from(!essential));
        assert_eq!(state.pending_deaths.len(), usize::from(!essential));
        assert_eq!(state.actor_killers.get(&VICTIM).copied(), (!essential).then_some(SHOOTER));
        assert!(tick(&esm, &scene, &mut state, &mut live).tracers.is_empty());
        assert!(live[0].weapon_order.is_none());
    }
}

#[test]
fn fire_weapon_without_a_directed_actor_order_remains_an_effect() {
    let (esm, scene, mut state, mut live) = world(false);
    let ctx = ScriptContext { self_ref_id: SHOOTER, ..Default::default() };
    let code = [FN_FIRE_WEAPON.to_le_bytes().as_slice(), &[5, 0, 1, 0, b'r', 1, 0]].concat();
    let report = ScriptVm::execute(&code, &[GUN], &esm, &mut state, &ctx);
    assert_eq!(report.weapon_fires.len(), 1);
    assert!(report.actor_weapon_orders.is_empty());
    assert!(tick(&esm, &scene, &mut state, &mut live).npc_hits.is_empty());
}
