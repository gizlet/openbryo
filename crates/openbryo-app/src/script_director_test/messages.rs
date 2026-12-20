//! Multi-reader component check. This does not enter a campaign or use its profile.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    radiant::RadiantAiState,
    rpg::{ActorRuntime, RpgState, Skill},
    scene::{CellTarget, NifCache},
    script::{get_quest_var, set_quest_var, PLAYER_REF_ID},
};

pub(super) fn check(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
) -> Result<(), String> {
    let scene = crate::load_scene_any(
        packed,
        vfs,
        esm,
        "WastelandNV",
        &CellTarget::Name("NellisMedHut".into()),
        1,
        &mut NifCache::new(),
    )
    .map_err(|e| e.to_string())?;
    let quest = esm
        .find_quest_by_edid("VFreeformNellis")
        .ok_or("missing medical quest")?
        .form_id;
    let readers = [
        (0x1009f6, 0x1009d0, 40),
        (0x1009f5, 0x1009fe, 50),
        (0x1009f4, 0x1009ff, 60),
    ];
    for (selected, prompt, reward) in readers {
        let mut state = RpgState::new_game(esm);
        state.skill_points_spent[Skill::Medicine.index()] = 60;
        if !set_quest_var(esm, &mut state, quest, "iMedicineManActive", 1.0) {
            return Err("missing medical quest variable".into());
        }
        let mut director = ScriptDirector::new();
        let mut ai = RadiantAiState::new(&scene, esm);
        let mut runtimes = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, &state);
        let actor = scene
            .actors
            .iter()
            .find(|a| a.form_id == selected)
            .ok_or("missing medical actor")?;
        let pos = runtimes
            .iter()
            .find(|a| a.form_id == selected)
            .ok_or("missing actor state")?
            .pos;
        let event = director.on_activate(
            selected,
            actor.base_id,
            PLAYER_REF_ID,
            &scene,
            esm,
            &mut state,
            &mut ai,
            &mut runtimes,
            pos,
            12.0,
        );
        if !event.activation_consumed || director.pop_pending_mesg() != Some(prompt) {
            return Err(format!(
                "wrong actor prompt for {selected:x}: {:x?}",
                event.queued_messages
            ));
        }
        director.notify_mesg_button(1);
        director.step(
            0.01,
            12.0,
            pos,
            &scene,
            esm,
            &mut state,
            &mut ai,
            &mut runtimes,
        );
        for (id, _, _) in readers {
            let button = state.script_locals.get(&(id, 2)).copied();
            let expected = if id == selected { 1.0 } else { -1.0 };
            if button != Some(expected) {
                return Err(format!("message {prompt:x} from {selected:x}: reader {id:x} saw {button:?} instead of {expected}, XP {}", state.xp));
            }
        }
        if director.has_unconsumed_button_press()
            || state.xp != reward
            || get_quest_var(esm, &state, quest, "iMedicineMan") != Some(1.0)
        {
            return Err(format!(
                "wrong single-response outcome for {selected:x}: XP {}",
                state.xp
            ));
        }
        director.step(
            0.25,
            12.0,
            pos,
            &scene,
            esm,
            &mut state,
            &mut ai,
            &mut runtimes,
        );
        if state.xp != reward {
            return Err("a message response ran twice".into());
        }
    }
    println!(
        "[PASS] Three simultaneous GameMode listeners received only their own message replies"
    );
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires OPENBRYO_DATA with the medical interior"]
fn simultaneous_message_readers() {
    let data = std::path::PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let packed = PackedDataset::try_open(&data).unwrap();
    let esm = match &packed {
        Some(p) => p.load_esm_index().unwrap(),
        None => EsmIndex::open(data.join("FalloutNV.esm")).unwrap(),
    };
    check(packed.as_ref(), &Vfs::open(&data).unwrap(), &esm).unwrap();
}
