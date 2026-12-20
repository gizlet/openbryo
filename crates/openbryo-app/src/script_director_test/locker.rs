//! Disposable component states for the original door → Activate → locker scripts.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex, math::Vec3};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    radiant::RadiantAiState,
    rpg::{ActorRuntime, RpgState},
    save::SaveData,
    scene::{CellTarget, NifCache, Scene},
    script::PLAYER_REF_ID,
};

const LOCKER: u32 = 0x127d84;
const PISTOL: u32 = 0xe3778;
const RIFLE: u32 = 0x7ea24;
const HOLDOUT: u32 = 0xe377a;

fn exit(
    esm: &EsmIndex,
    scene: &Scene,
    state: &mut RpgState,
    pos: Vec3,
    hour: f32,
) -> Result<(), String> {
    let door = scene
        .doors
        .iter()
        .find(|d| d.form_id == 0x12858d)
        .ok_or("missing casino exit")?;
    let base = door
        .activation_base(esm)
        .ok_or("missing casino exit base")?;
    if esm.resolve_object_script(base) != Some(0x1287e4) {
        return Err(format!("casino exit selected wrong script on {base:08x}"));
    }
    let mut runtimes = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, state);
    let mut ai = RadiantAiState::new(scene, esm);
    let mut director = ScriptDirector::new();
    let contents = state
        .container_contents
        .get(&LOCKER)
        .cloned()
        .ok_or("missing deposited items")?;
    if contents.is_empty() {
        return Err("empty weapons locker before exit".into());
    }
    let expected: Vec<_> = contents
        .iter()
        .map(|it| {
            (
                it.form_id,
                state.item_count(it.form_id) + it.count,
                state.item_condition(it.form_id),
            )
        })
        .collect();
    let clips = state.ammo_in_clip.clone();
    let equipped = state.equipped_weapon;
    for _ in 0..2 {
        let event = director.on_activate(
            door.form_id,
            base,
            PLAYER_REF_ID,
            scene,
            esm,
            state,
            &mut ai,
            &mut runtimes,
            pos,
            hour,
        );
        if event.activation_consumed
            || state
                .container_contents
                .get(&LOCKER)
                .is_none_or(|it| !it.is_empty())
        {
            return Err(format!(
                "casino exit consumed={} locker={:?}",
                event.activation_consumed,
                state.container_contents.get(&LOCKER)
            ));
        }
        for &(id, count, wear) in &expected {
            if state.item_count(id) != count || state.item_condition(id) != wear {
                return Err(format!("wrong count or wear for returned item {id:08x}"));
            }
        }
        if state.ammo_in_clip != clips || state.equipped_weapon != equipped {
            return Err("locker return equipped a weapon or changed ammunition".into());
        }
    }
    println!(
        "[PASS] Door returned {} stored stacks once, wear and clips intact",
        expected.len()
    );
    Ok(())
}

pub(super) fn check(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
) -> Result<(), String> {
    let scene = crate::load_scene_any(
        packed,
        vfs,
        esm,
        "TheStripWorldNew",
        &CellTarget::Name("TOPSCasino".into()),
        1,
        &mut NifCache::new(),
    )
    .map_err(|e| e.to_string())?;
    for holdout in [false, true] {
        let mut state = RpgState::new_game(esm);
        for id in [PISTOL, RIFLE, HOLDOUT] {
            state.add_item(esm, id, 1);
        }
        state.set_item_condition(PISTOL, 63.25);
        state.ammo_in_clip.extend([(PISTOL, 4), (RIFLE, 0)]);
        state.equipped_weapon = Some(PISTOL);
        let mut ai = RadiantAiState::new(&scene, esm);
        let mut runtimes = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, &state);
        let (trigger, base) = if holdout {
            (0x1287e9, 0x1287e5)
        } else {
            (0x1287e8, 0x1287e6)
        };
        let pos = scene
            .doors
            .iter()
            .find(|d| d.form_id == 0x12858d)
            .ok_or("missing exit")?
            .pos;
        ScriptDirector::new().on_activate(
            trigger,
            base,
            0x128594,
            &scene,
            esm,
            &mut state,
            &mut ai,
            &mut runtimes,
            pos,
            10.0,
        );
        if state.item_count(PISTOL) != 0
            || state.item_count(RIFLE) != 0
            || state.equipped_weapon.is_some()
            || state.item_count(HOLDOUT) != u32::from(holdout)
            || state.ref_item_count(esm, LOCKER, PISTOL) != 1
            || state.ref_item_count(esm, LOCKER, RIFLE) != 1
        {
            return Err(format!(
                "wrong weapons deposited on holdout={holdout}: {:?}",
                state.container_contents.get(&LOCKER)
            ));
        }
        let saved = SaveData::from_runtime(
            "TOPSCasino",
            "TheStripWorldNew",
            pos.to_array(),
            0.0,
            0.0,
            false,
            10.0,
            &state,
        );
        let mut restored = SaveData::from_json(&saved.to_json())?.into_rpg_state(esm);
        exit(esm, &scene, &mut restored, pos, 10.0)?;
        if restored.item_condition(PISTOL) != 63.25 || restored.item_count(HOLDOUT) != 1 {
            return Err("weapon transfer lost saved condition or duplicated a holdout".into());
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires OPENBRYO_DATA and an unmodified pre-exit OPENBRYO_TOPS_SAVE"]
fn actual_locker_and_activated_door() {
    let data = std::path::PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let save = SaveData::read_from_file(std::env::var_os("OPENBRYO_TOPS_SAVE").unwrap()).unwrap();
    assert_eq!(save.cell_spec, "TOPSCasino");
    let packed = PackedDataset::try_open(&data).unwrap();
    let esm = match &packed {
        Some(p) => p.load_esm_index().unwrap(),
        None => EsmIndex::open(data.join("FalloutNV.esm")).unwrap(),
    };
    let vfs = Vfs::open(&data).unwrap();
    let scene = crate::load_scene_any(
        packed.as_ref(),
        &vfs,
        &esm,
        &save.world_edid,
        &CellTarget::Name(save.cell_spec.clone()),
        1,
        &mut NifCache::new(),
    )
    .unwrap();
    let mut state = save.into_rpg_state(&esm);
    println!(
        "Pre-exit state: {:?} clips {:?}",
        state.container_contents.get(&LOCKER),
        state.ammo_in_clip
    );
    exit(
        &esm,
        &scene,
        &mut state,
        Vec3::from_array(save.pos),
        save.hour,
    )
    .unwrap();
    check(packed.as_ref(), &vfs, &esm).unwrap();
}
