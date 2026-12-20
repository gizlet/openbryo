//! Isolated component checks use real rooms, original result scripts, and
//! the normal seated action. The component supplies positions directly, so
//! this does not count as a walk, a route or an uninterrupted recording.
use super::*;
use openbryo_world::script::get_quest_var;

const CACHINO: u32 = 0x11118d;
const STORY: u32 = 0x110a63;
const COUCH: u32 = 0x117dab;
const SAL: u32 = 0x11267a;

fn room(name: &str, save: Option<&SaveData>) -> (EsmIndex, Scene, RpgState, Option<PackedDataset>, Vfs) {
    let root = PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let pack = PackedDataset::try_open(&root).unwrap();
    let vfs = if pack.is_some() {
        Vfs::empty()
    } else {
        Vfs::open(&root).unwrap()
    };
    let (esm, _) = load_esm_from_source(&root, None, pack.as_ref(), Some(&vfs)).unwrap();
    let state = save.map_or_else(
        || RpgState::new_game(&esm),
        |save| save.into_rpg_state(&esm),
    );
    let scene = load_scene_any_filtered(
        pack.as_ref(),
        &vfs,
        &esm,
        "WastelandNV",
        &CellTarget::Name(name.into()),
        0,
        &mut NifCache::new(),
        Some(&state),
    )
    .unwrap();
    (esm, scene, state, pack, vfs)
}

#[test]
#[ignore = "requires OPENBRYO_DATA with the original scripted beds"]
fn cancelled_sleep_clears_only_the_activated_bed_in_game_mode() {
    let (esm, scene, mut state, ..) = room("SafehouseNCRINT", None);
    let beds: Vec<_> = scene
        .furniture
        .iter()
        .filter(|f| f.base_id == 0x1592e8)
        .collect();
    assert!(beds.len() >= 2);
    let bed = beds[0];
    let slot = esm.scripts[&esm.resolve_object_script(bed.base_id).unwrap()]
        .find_var_index("playerSleep")
        .unwrap();
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &state);
    let mut ai = RadiantAiState::new(&scene, &esm);
    let mut dir = ScriptDirector::new();
    dir.on_enter_cell(&scene, &esm, &mut state, &mut ai, &mut actors, bed.pos, 12.);
    let event = dir.on_activate(
        bed.form_id,
        bed.base_id,
        PLAYER_REF_ID,
        &scene,
        &esm,
        &mut state,
        &mut ai,
        &mut actors,
        bed.pos,
        12.,
    );
    assert!(!event.activation_consumed);
    let value = |state: &RpgState, id| {
        state
            .script_locals
            .get(&(id, slot))
            .copied()
            .unwrap_or_default()
    };
    assert_eq!(value(&state, bed.form_id), 1.);
    assert_eq!(value(&state, beds[1].form_id), 0.);
    // Cancel without sleeping. An idle bed must not inherit the other
    // reference's flag or turn this into a successful rest.
    dir.dispatch_menu_mode(
        1012,
        0.05,
        &scene,
        &esm,
        &mut state,
        &mut ai,
        &mut actors,
        bed.pos,
        12.,
    );
    assert_eq!(value(&state, bed.form_id), 1.);
    dir.step(
        0.25,
        12.,
        bed.pos,
        &scene,
        &esm,
        &mut state,
        &mut ai,
        &mut actors,
    );
    assert!(beds.iter().all(|f| value(&state, f.form_id) == 0.));
    assert!(!dir.player_controls.any_disabled());
    println!(
        "[fixture] original bed {:08X} cancelled sleep 1→0, {} other beds idle",
        bed.form_id,
        beds.len() - 1
    );
}

#[test]
#[ignore = "requires OPENBRYO_DATA and an earned OPENBRYO_GOMORRAH_REPORT_SAVE before report 62"]
fn earned_meeting_seat_runs_the_timer_and_sals_actual_package_greeting() {
    let file = PathBuf::from(std::env::var_os("OPENBRYO_GOMORRAH_REPORT_SAVE").unwrap());
    let before = std::fs::read(&file).unwrap();
    let save = SaveData::from_json(std::str::from_utf8(&before).unwrap()).unwrap();
    assert_eq!(save.cell_spec, "Gomorrah01");
    let (esm, mut scene, mut state, pack, vfs) = room(&save.cell_spec, Some(&save));
    let hour = save.hour;
    let var = |state: &RpgState, key: &str| get_quest_var(&esm, state, STORY, key).unwrap();
    assert!(
        state.displayed_objectives.contains(&(STORY, 62))
            && !state.completed_objectives.contains(&(STORY, 62))
    );
    assert_eq!(var(&state, "iBossesReady"), 0.);
    assert!(state.completed_objectives.contains(&(STORY, 57)));
    assert_eq!(var(&state, "iThermiteCount"), 4.);
    assert!(state.skill(Skill::Speech) >= 80);
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &state);
    let mut ai = RadiantAiState::new(&scene, &esm);
    let mut dir = ScriptDirector::new();
    let actor = &esm.persistent_actors[&CACHINO];
    let start = Vec3::from_array(save.pos);
    dir.on_enter_cell(&scene, &esm, &mut state, &mut ai, &mut actors, start, hour);
    dir.refresh_world_snapshot(&scene, &esm, &mut state, &ai, &actors, start, true);
    for topics in [
        &[0x11bc73][..],
        &[0x11bc69, 0x11c21f, 0x11c222, 0x11c21e, 0x11c22a],
    ] {
        let (mut menu, greeting) = DialogueSession::start_interactive(
            &esm,
            &mut state,
            CACHINO,
            actor.base_id,
            &actor.edid,
            esm.npcs[&actor.base_id].race_id,
            actor.is_creature,
            scene.cell_form_id,
            hour,
        );
        dir.ingest_external_report(
            greeting,
            &scene,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
            start,
            hour,
        );
        for info in topics.iter().copied().map(Some).chain([None]) {
            while menu.advance_page() {}
            menu.selected = menu
                .choices
                .iter()
                .position(|c| match info {
                    Some(i) => c.info_form_id == Some(i),
                    None => c.is_goodbye,
                })
                .unwrap();
            let turn = menu.choose_selected_with_scripts(&esm, &mut state, hour);
            if info == Some(0x11c222) {
                assert!(turn.skill_check_passed);
            }
            assert_eq!(turn.closed, info.is_none());
            dir.ingest_external_report(
                turn.script_report,
                &scene,
                &esm,
                &mut state,
                &mut ai,
                &mut actors,
                start,
                hour,
            );
        }
    }
    assert!(
        state.displayed_objectives.contains(&(STORY, 66))
            && !state.displayed_objectives.contains(&(STORY, 64))
    );
    assert_eq!(var(&state, "iBossesReady"), 2.);
    // The report moves a visitor from a different cell. Run the same arrival
    // materialization as the game before waiting for the meeting.
    if dir.take_pending_arrivals() {
        openbryo_world::portal::materialize_script_arrivals(
            &mut scene, &esm, &state, &mut ActorTemplateCache::new(),
            pack.is_none().then_some(&vfs),
            |id, base| pack.as_ref().and_then(|p| p.find_actor_instance_in_packed_cells(&esm, id, base)),
            &mut actors, &mut ai,
        );
    }
    const NERO: u32 = 0x112dc9;
    const WEAPON: u32 = 0x8f215;
    let nero = actors.iter().position(|rt| rt.form_id == NERO).expect("original MoveTo arrival");
    assert!(actors[nero].is_alive_active());
    let seat = scene
        .furniture
        .iter()
        .find(|f| f.form_id == COUCH)
        .unwrap()
        .clone();
    assert!(seat.kind.is_sittable());
    assert!(state.destroyed_refs.contains(&COUCH));
    let room = scene
        .triggers
        .iter()
        .find(|t| t.form_id == 0x11c237)
        .unwrap();
    let mid = room.pos.add(seat.pos).scale(0.5);
    let standing = Vec3::new(mid.x, mid.y, seat.pos.z);
    let mut player =
        PlayerController::spawn_grounded(standing, 0., 0., true, true, &scene.collider);
    let delta = seat.aabb.center().sub(player.eye_pos());
    player.yaw_deg = delta.x.atan2(delta.y).to_degrees();
    player.pitch_deg = delta.z.atan2(delta.x.hypot(delta.y)).to_degrees();
    let camera = camera_from_player(&player, &scene, 70.);
    let target = |scene: &Scene, state: &RpgState, actors: &[ActorRuntime]| {
        compute_look_hit_filtered(&camera, scene, actors, &state.picked_up_refs, |id| {
            !state.destroyed_refs.contains(&id) && state.is_ref_enabled(&esm, id)
        })
        .activation_target(scene, &esm)
    };
    assert_ne!(target(&scene, &state, &actors), Some((COUCH, seat.base_id)));
    // The meeting locker and the casino's confiscated equipment are distinct.
    let shotguns = state.item_count(0x434c);
    let equipped = state.equipped_weapon;
    let confiscated = state.container_contents.get(&0x12795c).cloned();
    let tick = |scene: &mut Scene,
                dir: &mut ScriptDirector,
                ai: &mut RadiantAiState,
                actors: &mut [ActorRuntime],
                state: &mut RpgState,
                foot: Vec3| {
        let events = ai.step(1. / 30., hour, foot, true, None, scene, &esm, state, actors);
        dir.apply_radiant_events(&events, scene, &esm, state, ai, actors, foot, hour);
        dir.step(1. / 30., hour, foot, scene, &esm, state, ai, actors);
        advance_swing_doors(scene, &esm, state, actors, foot, 1. / 30.);
    };
    let cachino = actors.iter().position(|a| a.form_id == CACHINO).unwrap();
    let mut heard = false;
    // Give the original escort time to walk both floors at 30 Hz.
    for step in 1..=1800 {
        tick(
            &mut scene,
            &mut dir,
            &mut ai,
            &mut actors,
            &mut state,
            player.foot_pos,
        );
        heard |= dir
            .current_scene_line
            .as_ref()
            .is_some_and(|l| l.speaker_ref_id == CACHINO && l.info_form_id == 0x11c225);
        if heard && var(&state, "iBossesReady") == 3. {
            println!(
                "[fixture] 11C225 at tick {step}, 434C {shotguns}→{}, equipped={:X?}, held stacks={}",
                state.item_count(0x434c), state.equipped_weapon, confiscated.as_ref().map_or(0, Vec::len)
            );
            break;
        }
    }
    assert!(
        heard,
        "No original meeting handoff. Cachino at {:?}, package {:?}, player {:?}",
        actors[cachino].pos,
        ai.actor_snapshot(cachino),
        player.foot_pos
    );
    assert_eq!(var(&state, "iBossesReady"), 3.);
    assert_eq!(state.item_count(0x434c), shotguns + 1);
    assert_eq!(state.equipped_weapon, equipped);
    assert!(state.container_contents[&0x11c23e].is_empty());
    assert_eq!(
        state.container_contents.get(&0x12795c),
        confiscated.as_ref()
    );
    assert!(!state.destroyed_refs.contains(&COUCH));
    assert_eq!(target(&scene, &state, &actors), Some((COUCH, seat.base_id)));
    let event = dir.on_activate(
        seat.form_id,
        seat.base_id,
        PLAYER_REF_ID,
        &scene,
        &esm,
        &mut state,
        &mut ai,
        &mut actors,
        player.foot_pos,
        hour,
    );
    assert!(!event.activation_consumed);
    assert_eq!(var(&state, "iPlayerSitting"), 1.);
    seat_player(&mut player, &mut state, &seat);
    assert!(player.is_seated && state.player_furniture_ref_id == Some(COUCH));
    let sal = actors.iter().position(|a| a.form_id == SAL).unwrap();
    let mark = scene
        .markers
        .iter()
        .find(|m| m.form_id == 0x11c240)
        .unwrap()
        .pos;
    let timer = esm.scripts[&esm.resolve_object_script(seat.base_id).unwrap()]
        .find_var_index("fTimer")
        .unwrap();
    let mut locked = None;
    let mut released = None;
    let mut saw_package = false;
    let mut called = false;
    for step in 1..=600 {
        tick(
            &mut scene,
            &mut dir,
            &mut ai,
            &mut actors,
            &mut state,
            player.foot_pos,
        );
        let sitting = var(&state, "iPlayerSitting");
        if sitting == 2. {
            assert!(dir.player_controls.movement_disabled);
            locked.get_or_insert(step);
        }
        saw_package |= ai
            .actor_snapshot(sal)
            .is_some_and(|s| s.active_pack_id == Some(0x106d7b));
        // Hold the modal until the original seat timer has released controls.
        if sitting != 3. {
            continue;
        }
        let elapsed = state.script_locals[&(COUCH, timer)];
        assert!(locked.is_some() && elapsed >= 1. && !dir.player_controls.any_disabled());
        released.get_or_insert(step);
        if let Some((index, mut menu, _)) = dir.take_force_greet_dialogue(
            &scene,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
            player.foot_pos,
            hour,
        ) {
            if index != sal {
                continue;
            }
            println!(
                "[fixture] controls locked tick {}, released tick {}, fTimer={elapsed}, greeting tick {step}",
                locked.unwrap(), released.unwrap()
            );
            assert_eq!(menu.current_dial_id, 0x11c215);
            assert_eq!(menu.current_info_id, Some(0x11c22d));
            assert!(actors[sal].pos.sub(mark).length() <= 36.);
            assert!(menu
                .choices
                .iter()
                .any(|c| c.info_form_id == Some(0x11c543)));
            let pos = player.foot_pos;
            let hp = actors[sal].hp;
            let rounds = actors[cachino].shots_fired;
            assert!(hp > 1. && actors[nero].is_alive_active());
            assert!(state.ref_equipped(CACHINO).contains(&WEAPON));
            for goodbye in [false, true] {
                while menu.advance_page() {}
                menu.selected = menu.choices.iter().position(|c| if goodbye { c.is_goodbye }
                    else { c.info_form_id == Some(0x11c543) }).unwrap();
                let result = menu.choose_selected_with_scripts(&esm, &mut state, hour);
                assert_eq!(result.closed, goodbye);
                let report = result.script_report;
                assert!(report.unknown_opcodes.is_empty());
                if goodbye {
                    assert_eq!(report.actor_health_sets, [(SAL, 1.)]);
                    assert_eq!(report.actor_weapon_orders, [openbryo_world::script::ScriptWeaponFire {
                        shooter_ref_id: CACHINO, weapon_id: WEAPON, target_ref_id: Some(SAL), num_shots: 3,
                    }]);
                } else {
                    assert!(report.actor_health_sets.is_empty() && report.actor_weapon_orders.is_empty());
                }
                let effects = dir.ingest_external_report(report, &scene, &esm, &mut state,
                    &mut ai, &mut actors, pos, hour);
                assert!(effects.weapon_fires.is_empty() && effects.deaths.is_empty());
                assert_eq!(actors[sal].hp, if goodbye { 1. } else { hp });
            }
            assert_eq!(actors[cachino].combat_target, Some(NERO));
            assert_eq!(actors[nero].combat_target, Some(PLAYER_REF_ID));
            assert_eq!(state.world_snapshot.actors[&SAL].health, 1.);
            println!("[fixture] Sal HP={hp}→1, actor positions {:?} {:?} {:?}",actors[cachino].pos,actors[sal].pos,actors[nero].pos);
            let mut shots = 0;
            let mut hits = 0;
            let mut deaths = 0;
            // Let the existing actor cooldown elapse normally. Keep the same
            // event order as the world loop: OnFire → OnHit → queued OnDeath.
            for _ in 0..50 {
                let events = openbryo_world::rpg::step_actors_ai_rpg(1./30., pos,
                    state.player_dt(&esm), &scene.actors, &mut actors, &scene.collider,
                    ai.navmesh.is_empty(), Some(&esm), &mut state);
                shots += events.tracers.iter().filter(|tr| tr.shooter_idx == cachino && tr.ordered_weapon == Some(WEAPON)).count();
                for &(shooter, weapon) in &events.scripted_shots {
                    dir.on_weapon_fire(Some(weapon), shooter, &scene, &esm, &mut state, &mut ai, &mut actors, pos, hour);
                }
                for hit in &events.npc_hits {
                    if hit.victim_ref_id == SAL {
                        assert_eq!((hit.attacker_ref_id, hit.weapon_id), (CACHINO, Some(WEAPON)));
                        hits += 1;
                    }
                    dir.on_hit_with_limb(hit.victim_ref_id, hit.victim_base_id, hit.attacker_ref_id,
                        hit.weapon_id, Some(hit.limb), &scene, &esm, &mut state, &mut ai, &mut actors, pos, hour);
                }
                let result = dir.step(1./30., hour, pos, &scene, &esm, &mut state, &mut ai, &mut actors);
                deaths += result.deaths.iter().filter(|d| d.victim_ref==SAL && d.killer_ref==CACHINO).count();
                if deaths > 0 {break;}
            }
            println!("[fixture] directed shots={shots}, Sal hits={hits}, deaths={deaths}, HP={} killer={:x?} player={:x?}",actors[sal].hp,state.actor_killers.get(&SAL),state.equipped_weapon);
            assert_eq!((shots,hits,deaths),(1,1,1));
            assert_eq!(actors[cachino].shots_fired,rounds+1);
            assert_eq!(actors[sal].state,ActorAiState::Dead);
            assert_eq!(state.actor_killers.get(&SAL),Some(&CACHINO));
            assert!(state.dead_actors.contains(&SAL) && !state.dead_actors.contains(&NERO));
            assert!(!state.completed_objectives.contains(&(STORY,66)));
            assert_eq!(state.equipped_weapon,equipped);
            assert_eq!(state.container_contents.get(&0x12795c),confiscated.as_ref());
            assert!(dir.dispatch_pending_deaths(&scene,&esm,&mut state,&mut ai,&mut actors,pos,hour).deaths.is_empty());
            called = true;
            break;
        }
    }
    assert!(
        saw_package && called,
        "locked={locked:?} package={saw_package} called={called}, state={} actor={:?} location={:?} player={:?}",
        var(&state, "iPlayerSitting"), ai.actor_snapshot(sal), actors[sal].pos, player.foot_pos
    );
    assert!(player.is_seated && !dir.player_controls.any_disabled());
    assert_eq!(before, std::fs::read(file).unwrap());
    println!("[fixture] 62→66, Cachino 11C225, seat 117DAB 1→2→3, Sal 106D7B at 11C240 → 11C22D with 11C543");
}
