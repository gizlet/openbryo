//! Opt-in component check using the supplied paper, holodisk and invisible records.
//! Probe real pickup rays in isolated cells. No route or save is modified.
use super::*;
use openbryo_world::{
    scene::WorldItemInstance,
    script::{ScriptContext, ScriptVm},
};

const WORLD: &str = "WastelandNV";

fn target(
    esm: &EsmIndex,
    state: &RpgState,
    scene: &Scene,
    actors: &[ActorRuntime],
    cam: &Camera,
) -> LookHit {
    compute_look_hit_filtered(cam, scene, actors, &state.picked_up_refs, |id| {
        !state.destroyed_refs.contains(&id) && state.is_ref_enabled(esm, id)
    })
}

fn camera_at_item(
    esm: &EsmIndex,
    state: &RpgState,
    scene: &Scene,
    actors: &[ActorRuntime],
    item: &WorldItemInstance,
) -> Camera {
    // Use ordinary item reach and wall occlusion without moving the authored object.
    for pitch_deg in [-60., -35., -80.] {
        for yaw in (0..360).step_by(45) {
            let mut cam = Camera {
                pos: item.aabb.center(),
                yaw_deg: yaw as f32,
                pitch_deg,
                fov_y_deg: 70.,
                z_near: 4.,
                z_far: 12000.,
            };
            cam.pos = cam.pos.sub(cam.forward().scale(62.));
            let hit = target(esm, state, scene, actors, &cam);
            if matches!(hit, LookHit::WorldItem(i) if scene.world_items[i].form_id == item.form_id)
            {
                return cam;
            }
        }
    }
    panic!("no local pickup ray for {:08x}", item.form_id);
}

fn check_ui(
    esm: &EsmIndex,
    state: &RpgState,
    scene: &Scene,
    actors: &[ActorRuntime],
    id: u32,
    count: u32,
) {
    let held = count > 0;
    assert_eq!(state.item_count(id), count);
    assert_eq!(state.has_note(esm, id), held);
    assert!(!state.notes.contains(&id));
    assert_eq!(filtered_inventory_ids(esm, state, 0).contains(&id), held);
    let player = PlayerController::spawn_grounded(
        scene.default_camera.pos,
        0.,
        0.,
        true,
        false,
        &scene.collider,
    );
    let wp = state.resolve_quest_waypoint(esm, player.foot_pos, 0., scene, actors);
    let radio = RadioManager::from_esm(esm, &[]);
    let note = &esm.notes[&id];
    let lang = if has_non_ascii(&note.full_name) {
        UiLang::Zh
    } else {
        UiLang::En
    };
    let ui = build_pipboy_ui(
        esm,
        &wp,
        scene,
        WORLD,
        &player,
        state,
        actors,
        12.,
        &PipBoyState {
            tab: PipBoyTab::Data,
            ..Default::default()
        },
        lang,
        &radio,
        RadioStation::Off,
        None,
        None,
    );
    let matches: Vec<_> = ui.notes.iter().filter(|n| n.form_id == id).collect();
    assert_eq!(matches.len(), usize::from(held));
    if held {
        assert_eq!(matches[0].title, esm.item_display_name(id).trim());
        assert!(!matches[0].body.is_empty());
        if !note.text.trim().is_empty() {
            assert_eq!(matches[0].body, note.text.trim());
        }
    }
}

#[test]
#[ignore = "requires OPENBRYO_DATA with original archives or cells rebaked with modeled NOTE pickups"]
fn placed_notes_use_the_normal_ray_inventory_and_pipboy_through_reentry() {
    let root = PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let ds = PackedDataset::try_open(&root).unwrap();
    let vfs = if ds.is_some() {
        Vfs::empty()
    } else {
        Vfs::open(&root).unwrap()
    };
    let plugin = std::env::var_os("OPENBRYO_ESM").map(PathBuf::from);
    let (esm, _) = load_esm_from_source(&root, plugin.as_deref(), ds.as_ref(), Some(&vfs)).unwrap();
    let mut cache = NifCache::new();
    let mut load = |name: &str, state: &RpgState| {
        load_scene_any_filtered(
            ds.as_ref(),
            &vfs,
            &esm,
            WORLD,
            &CellTarget::Name(name.into()),
            0,
            &mut cache,
            Some(state),
        )
        .unwrap()
    };
    // An optional pre-pickup embassy save is read only. The HELIOS fixture
    // has two references for one base, which should produce one Pip-Boy row.
    let embassy = std::env::var_os("OPENBRYO_EMBASSY_SAVE").map(PathBuf::from);
    for (name, refs, base) in [
        ("2ENCREmbassy01", &[0x163976][..], 0x162ac4),
        ("HELIOSOneTower", &[0xe361d, 0x153ab7][..], 0xe361a),
    ] {
        let mut state = if let Some(path) = embassy.as_ref().filter(|_| name == "2ENCREmbassy01") {
            let save = SaveData::read_from_file(path).unwrap();
            assert_eq!(save.cell_spec, name);
            save.into_rpg_state(&esm)
        } else {
            RpgState::new_game(&esm)
        };
        let scene = load(name, &state);
        let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &state);
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut director = ScriptDirector::new();
        check_ui(&esm, &state, &scene, &actors, base, 0);
        for (n, &id) in refs.iter().enumerate() {
            let mut items = scene.world_items.iter().filter(|item| item.form_id == id);
            let item = items
                .next()
                .unwrap_or_else(|| panic!("missing {id:08x} in {name}, check the cell bake"));
            assert!(items.next().is_none());
            assert_eq!(item.base_id, base);
            assert!(item.aabb.is_valid() && item.batches.iter().any(|m| !m.indices.is_empty()));
            assert!(!combined_hidden_refs(&state, &esm, &scene).contains(&id));
            let cam = camera_at_item(&esm, &state, &scene, &actors, item);
            let hit = target(&esm, &state, &scene, &actors, &cam);
            assert_eq!(hit.activation_target(&scene, &esm), Some((id, base)));
            let foot = cam.pos.sub(Vec3::Z.scale(64.));
            let event = director.on_activate(
                id,
                base,
                PLAYER_REF_ID,
                &scene,
                &esm,
                &mut state,
                &mut ai,
                &mut actors,
                foot,
                12.,
            );
            assert!(!event.activation_consumed && event.player_teleport.is_none());
            assert!(state.is_ref_enabled(&esm, id) && !state.destroyed_refs.contains(&id));
            // Ordinary LookHit::WorldItem inventory transfer and OnAdd event.
            state.add_item(&esm, item.base_id, 1);
            assert!(state.picked_up_refs.insert(item.form_id));
            director.on_item_add(
                base,
                PLAYER_REF_ID,
                &scene,
                &esm,
                &mut state,
                &mut ai,
                &mut actors,
                foot,
                12.,
            );
            check_ui(&esm, &state, &scene, &actors, base, n as u32 + 1);
            let next = target(&esm, &state, &scene, &actors, &cam);
            assert_ne!(next.activation_target(&scene, &esm), Some((id, base)));
            assert!(combined_hidden_refs(&state, &esm, &scene).contains(&id));
        }
        let save = SaveData::from_runtime(name, WORLD, [0.; 3], 0., 0., true, 12., &state);
        let mut restored = SaveData::from_json(&save.to_json())
            .unwrap()
            .into_rpg_state(&esm);
        let returned = load(name, &restored);
        let actors = ActorRuntime::from_scene_actors_with_esm(&returned.actors, &esm, &restored);
        let rules = restored.gmst;
        evaluate_scene_cell_respawn(&returned, &esm, &rules, &mut restored, 0.);
        evaluate_scene_cell_respawn(&returned, &esm, &rules, &mut restored, 10000.);
        check_ui(&esm, &restored, &returned, &actors, base, refs.len() as u32);
        for count in (0..refs.len()).rev() {
            assert!(restored.remove_item(base, 1));
            check_ui(&esm, &restored, &returned, &actors, base, count as u32);
        }
        let hidden = combined_hidden_refs(&restored, &esm, &returned);
        assert!(refs
            .iter()
            .all(|id| hidden.contains(id) && restored.picked_up_refs.contains(id)));
        println!("{name}: {refs:x?} transferred once apiece, saved, depleted and remained hidden on reload and reset");
    }
    // The itinerary is initially disabled. The native INFO end result enables
    // that placement, without giving a copy to the player or moving the item.
    let state = RpgState::new_game(&esm);
    let disabled = load("HooverDamIntODeck", &state);
    let item = disabled
        .world_items
        .iter()
        .find(|it| it.form_id == 0x142dce)
        .unwrap();
    assert_eq!(item.base_id, 0x132f2d);
    assert!(!state.is_ref_enabled(&esm, item.form_id));
    assert!(combined_hidden_refs(&state, &esm, &disabled).contains(&item.form_id));
    let mut enabled = state.clone();
    let speaker = &esm.persistent_actors[&0x13f372];
    let reply = esm
        .dialogue()
        .infos
        .iter()
        .find(|i| i.form_id == 0x140701)
        .unwrap();
    assert!(reply.allows_speaker(speaker.base_id));
    let script = reply
        .end_scripts
        .iter()
        .find(|sc| sc.refs.contains(&item.form_id))
        .unwrap();
    let ctx = ScriptContext {
        owner_id: speaker.ref_id,
        self_ref_id: speaker.ref_id,
        self_base_id: speaker.base_id,
        ..Default::default()
    };
    ScriptVm::execute_compiled(script, &esm, &mut enabled, &ctx);
    assert!(enabled.is_ref_enabled(&esm, item.form_id));
    assert!(!combined_hidden_refs(&enabled, &esm, &disabled).contains(&item.form_id));
    assert!(!enabled.has_note(&esm, item.base_id));
    let actors = ActorRuntime::from_scene_actors_with_esm(&disabled.actors, &esm, &enabled);
    let cam = camera_at_item(&esm, &enabled, &disabled, &actors, item);
    let blocked = target(&esm, &state, &disabled, &actors, &cam);
    assert_ne!(
        blocked.activation_target(&disabled, &esm),
        Some((item.form_id, item.base_id))
    );
    println!(
        "The original INFO end result made the disabled placement selectable without granting it"
    );
    let model_less = load("NiptonHouse8Paranoid", &state);
    assert!(esm.is_note(0x13a6a0));
    assert!(esm.base_objects[&0x13a6a0].model.is_none());
    assert!(!model_less
        .world_items
        .iter()
        .any(|it| it.base_id == 0x13a6a0));
}
