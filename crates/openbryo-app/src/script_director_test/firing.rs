//! Isolated script events, without altering a pilot or save.
use openbryo_formats::{esm::EsmIndex, math::Vec3};
use openbryo_world::{
    combat::PlayerAttack,
    director::ScriptDirector,
    radiant::RadiantAiState,
    rpg::{ActorRuntime, RpgState, StealthMovementKind},
    scene::Scene,
    script::{has_fire_event, set_quest_var, BLOCK_ON_FIRE, PLAYER_REF_ID},
};

pub(super) fn check(esm: &EsmIndex, scene: &Scene) -> Result<(), String> {
    let quest = esm
        .find_quest_by_edid("VMS15")
        .ok_or("missing VMS15")?
        .form_id;
    let mut ai = RadiantAiState::new(scene, esm);
    let mut director = ScriptDirector::new();
    let mut state = RpgState::new_game(esm);
    let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, &state);
    let events = |dir: &ScriptDirector| {
        dir.block_type_counts
            .get(&BLOCK_ON_FIRE)
            .copied()
            .unwrap_or(0)
    };
    for id in [0x14c068, 0x130041, 0x14eb3c] {
        if !has_fire_event(esm, id) {
            return Err(format!("missing OnFire for {id:08x}"));
        }
        state.add_item(esm, id, 1);
        state.equipped_weapon = Some(id);
        state.weapon_holstered = false;
        state.ammo_in_clip.insert(id, 0);
        let attack = PlayerAttack::equipped(esm, &state, true, StealthMovementKind::Still);
        let mut fire = |dir: &mut ScriptDirector, state: &mut RpgState| {
            dir.commit_player_attack(
                attack,
                scene,
                esm,
                state,
                &mut ai,
                &mut actors,
                Vec3::ZERO,
                12.0,
            )
        };
        let before = events(&director);
        match id {
            0x14c068 => {
                if attack.pellets != 0 {
                    return Err("nonprojectile device would fire a bullet".into());
                }
                for (shown, present) in [(false, true), (true, false), (true, true), (true, true)] {
                    if shown {
                        state.displayed_objectives.insert((quest, 45));
                    }
                    if !set_quest_var(
                        esm,
                        &mut state,
                        quest,
                        "bAtLocation",
                        if present { 1.0 } else { 0.0 },
                    ) {
                        return Err("missing VMS15 location flag".into());
                    }
                    let report =
                        fire(&mut director, &mut state).ok_or("ammunition-free device blocked")?;
                    let fired = state.script_locals.get(&(id, 1)).copied().unwrap_or(0.0) == 1.0;
                    if fired != (shown && present) || !report.unknown_opcodes.is_empty() {
                        return Err(format!("wrong objective/location result {shown}/{present}, local={fired}, unknown={:x?}",report.unknown_opcodes));
                    }
                }
                if events(&director) != before + 4 {
                    return Err("lost device firing event".into());
                }
            }
            0x130041 => {
                let report = fire(&mut director, &mut state).ok_or("detonator did not fire")?;
                if report.detonate_explosives != [PLAYER_REF_ID]
                    || attack.pellets != 0
                    || events(&director) != before + 1
                {
                    return Err("expected one detonation by shooter and no physical shot".into());
                }
            }
            _ => {
                if fire(&mut director, &mut state).is_some() || events(&director) != before {
                    return Err("empty weapon dispatched a firing event".into());
                }
                state.ammo_in_clip.insert(id, 1);
                let report =
                    fire(&mut director, &mut state).ok_or("charged weapon did not fire")?;
                if events(&director) != before + 1
                    || state.ammo_in_clip.get(&id) != Some(&0)
                    || report.swap_textures.is_empty()
                {
                    return Err("charged device did not issue a display update".into());
                }
            }
        }
    }
    println!("[PASS] Three authored weapon firing scripts, charge checks and objective gates");
    Ok(())
}
