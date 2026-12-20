//! The two positions below are isolated samples on either side of a real
//! trigger boundary. All quest, inventory and control effects come from the
//! original scripts, starting with a read-only first-entry save.
use super::*;
use openbryo_world::script::get_quest_var;

const SIDE: u32 = 0x15d79d;
const AREA: u32 = 0xa46cc;
const GUARD: u32 = 0xa41b4;
const RAMOS: u32 = 0xe2807;
const STASH: u32 = 0xe3669;
const DIALOGUE: u32 = 0xe327c;
const DT: f32 = 1. / 30.;

struct Room<'a> {
    scene: Scene,
    dir: ScriptDirector,
    actors: Vec<ActorRuntime>,
    ai: RadiantAiState,
    esm: &'a EsmIndex,
    hour: f32,
}

impl<'a> Room<'a> {
    fn enter(esm: &'a EsmIndex, scene: Scene, state: &mut RpgState, pos: Vec3, hour: f32) -> Self {
        let mut dir = ScriptDirector::new();
        let mut ai = RadiantAiState::new(&scene, esm);
        let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, state);
        dir.on_enter_cell(&scene, esm, state, &mut ai, &mut actors, pos, hour);
        dir.refresh_world_snapshot(&scene, esm, state, &ai, &actors, pos, true);
        Self {
            scene,
            dir,
            actors,
            ai,
            esm,
            hour,
        }
    }

    fn tick(
        &mut self,
        state: &mut RpgState,
        pos: Vec3,
    ) -> openbryo_world::director::DirectorTickOutput {
        let events = self.ai.step(
            DT,
            self.hour,
            pos,
            true,
            None,
            &self.scene,
            self.esm,
            state,
            &mut self.actors,
        );
        self.dir.apply_radiant_events(
            &events,
            &self.scene,
            self.esm,
            state,
            &mut self.ai,
            &mut self.actors,
            pos,
            self.hour,
        );
        advance_swing_doors(&mut self.scene, self.esm, state, &self.actors, pos, DT);
        self.dir.step(
            DT,
            self.hour,
            pos,
            &self.scene,
            self.esm,
            state,
            &mut self.ai,
            &mut self.actors,
        )
    }

    fn pop(&mut self, state: &mut RpgState, pos: Vec3) -> Option<DialogueSession> {
        self.dir
            .take_force_greet_dialogue(
                &self.scene,
                self.esm,
                state,
                &mut self.ai,
                &mut self.actors,
                pos,
                self.hour,
            )
            .map(|(_, menu, report)| {
                assert!(report.unknown_opcodes.is_empty());
                menu
            })
    }

    fn accept(
        &mut self,
        state: &mut RpgState,
        pos: Vec3,
        mut menu: DialogueSession,
        first: u32,
        replies: &[u32],
    ) {
        assert_eq!(menu.current_info_id, Some(first));
        for id in replies.iter().copied().map(Some).chain([None]) {
            while menu.advance_page() {}
            menu.selected = menu
                .choices
                .iter()
                .position(|row| match id {
                    Some(i) => row.info_form_id == Some(i),
                    None => row.is_goodbye,
                })
                .unwrap_or_else(|| panic!("missing {id:X?} at {:X?}", menu.current_info_id));
            let turn = menu.choose_selected_with_scripts(self.esm, state, self.hour);
            assert_eq!(turn.closed, id.is_none());
            let result = self.dir.ingest_external_report(
                turn.script_report,
                &self.scene,
                self.esm,
                state,
                &mut self.ai,
                &mut self.actors,
                pos,
                self.hour,
            );
            assert!(
                result.unknown_opcodes.is_empty(),
                "{id:X?} {:?}",
                result.unknown_opcodes
            );
        }
    }
}

#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_ESCORT_SAVE at first entry to HiddenValleyBunker1"]
fn escort_waits_for_the_player_area_and_finishes_the_second_fade() {
    let (file, original, save, pack, esm, vfs) =
        super::door_state_tests::load_fixture("OPENBRYO_ESCORT_SAVE");
    assert_eq!(save.cell_spec, "HiddenValleyBunker1");
    let mut state = save.into_rpg_state(&esm);
    let read = |r: &RpgState, field| get_quest_var(&esm, r, DIALOGUE, field);
    let load = |target: &DoorCellTarget, r: &RpgState| {
        load_door_and_streamer_filtered(
            pack.as_ref(),
            &vfs,
            &esm,
            target,
            0,
            &mut NifCache::new(),
            Some(r),
        )
        .unwrap()
        .0
    };
    assert_eq!(state.quest_stage(SIDE), 0);
    assert_eq!(read(&state, "HowPlayerEntered"), Some(0.));
    let first = load(
        &DoorCellTarget::Interior {
            edid: save.cell_spec.clone(),
        },
        &state,
    );
    let mut foyer = Room::enter(
        &esm,
        first,
        &mut state,
        Vec3::from_array(save.pos),
        save.hour,
    );
    let contact = foyer
        .scene
        .triggers
        .iter()
        .find(|t| t.form_id == 0xe27fa)
        .unwrap()
        .pos;
    foyer.tick(&mut state, contact);
    assert_eq!(read(&state, "HowPlayerEntered"), Some(5.));
    assert!(state.is_ref_enabled(&esm, GUARD));
    let actor = foyer
        .scene
        .actors
        .iter()
        .find(|a| a.form_id == GUARD)
        .unwrap();
    let (intro, begin) = DialogueSession::start_interactive(
        &esm,
        &mut state,
        GUARD,
        actor.base_id,
        &actor.name,
        actor.race_id,
        actor.is_creature,
        foyer.scene.cell_form_id,
        save.hour,
    );
    foyer.dir.ingest_external_report(
        begin,
        &foyer.scene,
        &esm,
        &mut state,
        &mut foyer.ai,
        &mut foyer.actors,
        contact,
        save.hour,
    );
    foyer.accept(&mut state, contact, intro, 0xa3d0e, &[0xa3cf5, 0xe2849]);
    let held: Vec<_> = state.container_contents[&STASH]
        .iter()
        .map(|i| (i.form_id, i.count))
        .collect();
    assert!(!held.is_empty());
    let (where_to, arrival, ..) = (1..=180)
        .find_map(|_| foyer.tick(&mut state, contact).player_teleport)
        .expect("first escort did not move the player");
    let hall = load(&where_to, &state);
    let mut room = Room::enter(&esm, hall, &mut state, arrival, save.hour);
    assert_eq!(room.scene.cell_form_id, Some(0xd7506));
    let area = room
        .scene
        .triggers
        .iter()
        .find(|t| t.form_id == AREA)
        .unwrap();
    let outside = Vec3::new(5028., -5246.1, 14970.);
    let inside = Vec3::new(area.pos.x, area.pos.y + 160., outside.z);
    assert!(!area.contains_actor(outside) && area.contains_actor(inside));
    let package = &esm.packages[&0xa46dd];
    assert_eq!(package.location.unwrap().loc_id, 0xa46cd);
    assert_eq!(esm.dialogue_target_locations[&package.form_id].loc_id, AREA);
    let door = room
        .scene
        .swing_doors
        .iter_mut()
        .find(|d| d.refr_form_id == 0xa46cf)
        .unwrap();
    assert!(state.effective_lock(door.refr_form_id, door.lock).is_none());
    door.set_player_open(&mut state, true);
    let index = room.actors.iter().position(|a| a.form_id == RAMOS).unwrap();
    for _ in 0..240 {
        room.tick(&mut state, outside);
        assert!(
            !room.dir.pending_force_greets.contains(&RAMOS),
            "premature outside greeting"
        );
    }
    assert!(!state.talked_to_npcs.contains(&RAMOS));
    for _ in 0..180 {
        room.tick(&mut state, inside);
        if room.dir.pending_force_greets.contains(&RAMOS) {
            break;
        }
    }
    assert!(
        room.dir.pending_force_greets.contains(&RAMOS),
        "Ramos at {:?} {:?}, package {:?}, player {:?}, greeting queue {:?}",
        room.actors[index].pos,
        room.actors[index].state,
        room.ai.actor_snapshot(index),
        inside,
        room.dir.pending_force_greets
    );
    // A queued menu cannot open after the listener leaves, or consume the
    // actor's opportunity to greet them later.
    assert!(room.pop(&mut state, outside).is_none());
    assert!(!state.talked_to_npcs.contains(&RAMOS));
    let menu = (1..=90)
        .find_map(|_| {
            room.tick(&mut state, inside);
            room.pop(&mut state, inside)
        })
        .expect("guard must retry inside");
    assert_eq!(menu.speaker_ref_id, RAMOS);
    room.accept(&mut state, inside, menu, 0xe4b65, &[0xa3ce0]);
    assert!(room.dir.player_controls.movement_disabled);
    assert_eq!(read(&state, "MetWithBrotherhood"), Some(1.));
    let (frame, target, movement) = (1..=180)
        .find_map(|n| {
            let event = room.tick(&mut state, inside);
            event
                .player_teleport
                .map(|m| (n, event.player_move_target, m))
        })
        .expect("second fade never ended");
    assert!(frame >= 60);
    assert_eq!(target, Some(0xe815c));
    assert_eq!(
        movement.0,
        DoorCellTarget::Interior {
            edid: "HiddenValley02".into()
        }
    );
    assert!(!room.dir.player_controls.movement_disabled);
    assert_eq!(state.quest_stage(SIDE), 1);
    assert!(state.displayed_objectives.contains(&(SIDE, 1)));
    for (id, n) in &held {
        assert_eq!(
            state.container_contents[&STASH]
                .iter()
                .find(|i| i.form_id == *id)
                .map(|i| i.count),
            Some(*n)
        );
    }
    println!(
        "Ramos waited outside, retried inside, original transfer at tick {frame}, {} stacks held",
        held.len()
    );
    assert_eq!(std::fs::read(&file).unwrap(), original);
}
