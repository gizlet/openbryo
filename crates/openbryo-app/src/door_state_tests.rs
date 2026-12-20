//! Load actual door geometry and scripts from earned saves. These checks
//! open supplied save files read-only and never inject quest state.
use super::*;

pub(super) fn load_fixture(
    env: &str,
) -> (
    PathBuf,
    Vec<u8>,
    SaveData,
    Option<PackedDataset>,
    EsmIndex,
    Vfs,
) {
    let root = PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let file = PathBuf::from(std::env::var_os(env).unwrap());
    let before = std::fs::read(&file).unwrap();
    let save = SaveData::from_json(std::str::from_utf8(&before).unwrap()).unwrap();
    let pack = PackedDataset::try_open(&root).unwrap();
    let (esm, vfs) = match &pack {
        Some(p) => (p.load_esm_index().unwrap(), Vfs::empty()),
        None => (
            EsmIndex::open(root.join("FalloutNV.esm")).unwrap(),
            Vfs::open(&root).unwrap(),
        ),
    };
    (file, before, save, pack, esm, vfs)
}

#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_STATION_SAVE from a completed vault visit"]
fn saved_hatch_restores_its_leaf_and_real_collision_on_load_and_reentry() {
    const HATCH: u32 = 0x125214;
    const CONSOLE: u32 = 0x125217;
    let (file, before, save, pack, esm, vfs) = load_fixture("OPENBRYO_STATION_SAVE");
    let state = save.into_rpg_state(&esm);
    assert!(state.destroyed_refs.contains(&CONSOLE));
    assert_eq!(state.script_locals.get(&(HATCH, 0xff01)), Some(&1.));
    assert!(state.is_ref_enabled(&esm, HATCH));
    assert!(!state.destroyed_refs.contains(&HATCH));
    let target = CellTarget::Name(save.cell_spec.clone());
    let mut cache = NifCache::new();
    let closed = load_scene_any(
        pack.as_ref(),
        &vfs,
        &esm,
        &save.world_edid,
        &target,
        0,
        &mut cache,
    )
    .unwrap();
    let door = closed
        .swing_doors
        .iter()
        .find(|d| d.refr_form_id == HATCH)
        .unwrap();
    assert!(!door.is_open);
    // Probe a real leaf triangle from close to its face. This avoids walls,
    // floor slabs and decorative meshes that may occlude the door's center.
    let probe = |scene: &Scene, origin: Vec3, dir: Vec3| {
        scene
            .collider
            .raycast_surface(origin, dir, 8.)
            .and_then(|hit| hit.reference)
    };
    let (origin, dir) = closed
        .collider
        .raw_triangles()
        .iter()
        .filter(|tri| tri.refr_form_id == HATCH)
        .find_map(|tri| {
            let center = tri.v0.add(tri.v1).add(tri.v2).scale(1. / 3.);
            let origin = center.add(tri.normal.scale(4.));
            let dir = tri.normal.scale(-1.);
            (probe(&closed, origin, dir) == Some(HATCH)).then_some((origin, dir))
        })
        .expect("authored hatch has no ray-visible collision face");
    let (mut loaded, _) = load_scene_and_streamer_filtered(
        pack.as_ref(),
        &vfs,
        &esm,
        &save.world_edid,
        &target,
        0,
        &mut cache,
        Some(&state),
    )
    .unwrap();
    let dest = DoorCellTarget::Interior {
        edid: save.cell_spec.clone(),
    };
    let (mut returned, _) = load_door_and_streamer_filtered(
        pack.as_ref(),
        &vfs,
        &esm,
        &dest,
        0,
        &mut cache,
        Some(&state),
    )
    .unwrap();
    for scene in [&mut loaded, &mut returned] {
        assert_eq!(scene.cell_form_id, closed.cell_form_id);
        let d = scene
            .swing_doors
            .iter()
            .find(|d| d.refr_form_id == HATCH)
            .unwrap();
        assert!(d.is_open && d.open_progress == 1.);
        assert!(scene.collider.is_ref_disabled(HATCH));
        assert_ne!(probe(scene, origin, dir), Some(HATCH));
        for _ in 0..3 {
            sync_collider_disabled_refs(scene, &esm, &state);
            assert!(scene.collider.is_ref_disabled(HATCH));
            assert_ne!(probe(scene, origin, dir), Some(HATCH));
        }
    }
    // Reopening a scene must not mutate its authored cached mesh.
    let fresh = load_scene_any(
        pack.as_ref(),
        &vfs,
        &esm,
        &save.world_edid,
        &target,
        0,
        &mut cache,
    )
    .unwrap();
    assert_eq!(probe(&fresh, origin, dir), Some(HATCH));
    assert_eq!(std::fs::read(file).unwrap(), before);
    println!("Authored hatch blocked the ray before use. Save load, door return and repeated collision sync kept it open.");
}

/// Component check. Both scenes and the first quest state come from real data.
/// Only the first destination is supplied. The scripts must request each move.
#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_LIFT_SAVE in the casino after Victor retires"]
fn offered_lift_choices_move_from_portal_to_leaf_and_back() {
    exercise_lift(Lift::Casino);
}

/// Start from the actual terminal-confirmation save, not a manufactured
/// unlock. Unlike the main elevator, both private doors are moving leaves.
#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_PRIVATE_LIFT_SAVE after the inner terminal"]
fn private_lift_offers_only_the_opposite_floor_after_the_terminal_unlock() {
    exercise_lift(Lift::Private);
}

#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_GOMORRAH_SAVE on the main casino floor"]
fn gomorrah_lift_hides_current_floor_and_preserves_original_button_indices() {
    exercise_lift(Lift::Gomorrah);
}

#[derive(Clone, Copy, PartialEq)]
enum Lift {
    Casino,
    Private,
    Gomorrah,
}

fn exercise_lift(lift: Lift) {
    let key = match lift {
        Lift::Casino => "OPENBRYO_LIFT_SAVE",
        Lift::Private => "OPENBRYO_PRIVATE_LIFT_SAVE",
        Lift::Gomorrah => "OPENBRYO_GOMORRAH_SAVE",
    };
    let private = lift == Lift::Private;
    let (file, before, save, pack, esm, vfs) = load_fixture(key);
    let mut state = save.into_rpg_state(&esm);
    let penthouse = DoorCellTarget::Exterior {
        world_edid: "Lucky38World".into(),
        gx: -1,
        gy: 1,
    };
    let casino = DoorCellTarget::Interior {
        edid: "Lucky38CasinoFloor01".into(),
    };
    let control = DoorCellTarget::Interior {
        edid: "Lucky38ControlRoom".into(),
    };
    let (mut target, expected_menu, steps) = if lift == Lift::Gomorrah {
        assert_eq!(save.cell_spec, "Gomorrah01");
        assert!(state.displayed_objectives.contains(&(0x110a63, 1)));
        let inside = |name: &str| DoorCellTarget::Interior { edid: name.into() };
        (
            inside("Gomorrah01"),
            0x10ddbd,
            vec![
                (0x10d6ac, 0x10ddbc, 4, 0x10ddc1, inside("Gomorrah03")),
                (0x10ddb4, 0x10ddbc, 2, 0x10ddbf, inside("Gomorrah01")),
                (0x10d6ae, 0x10ddbc, 1, 0x10ddbe, inside("Gomorrah00")),
                (0x10da76, 0x10ddbc, 2, 0x10ddbf, inside("Gomorrah01")),
            ],
        )
    } else if private {
        assert_eq!(save.world_edid, "Lucky38World");
        assert!(state.unlocked_refs.contains(&0x14b266));
        (
            penthouse.clone(),
            0x14b260,
            vec![
                (0x14b266, 0x14b265, 2, 0x14b25f, control),
                (0x166664, 0x166663, 1, 0x14b267, penthouse),
            ],
        )
    } else {
        assert_eq!(save.cell_spec, "Lucky38CasinoFloor01");
        assert!(!state.is_ref_enabled(&esm, 0x15725f));
        (
            casino.clone(),
            0x116a54,
            vec![
                (0x116a5b, 0x112069, 1, 0x116a55, penthouse),
                (0x116a56, 0x112069, 4, 0x11206b, casino),
            ],
        )
    };
    let mut pos = Vec3::from_array(save.pos);
    let mut cache = NifCache::new();
    let mut dir = ScriptDirector::new();
    let lang = if pack.is_some() {
        UiLang::Zh
    } else {
        UiLang::En
    };
    for (door, expected_base, button, marker, destination) in steps {
        let (scene, _) = load_door_and_streamer_filtered(
            pack.as_ref(),
            &vfs,
            &esm,
            &target,
            1,
            &mut cache,
            Some(&state),
        )
        .unwrap();
        let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &state);
        let mut ai = RadiantAiState::new(&scene, &esm);
        dir.on_enter_cell(
            &scene,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
            pos,
            save.hour,
        );
        // In play the first simulation tick populates the current world before
        // the menu opens. A restored save has no live snapshot on its own.
        dir.refresh_world_snapshot(&scene, &esm, &mut state, &ai, &actors, pos, true);
        let hit = if scene.is_interior && !private {
            LookHit::Door(scene.doors.iter().position(|d| d.form_id == door).unwrap())
        } else {
            LookHit::SwingDoor(
                scene
                    .swing_doors
                    .iter()
                    .position(|d| d.refr_form_id == door)
                    .unwrap(),
            )
        };
        let (id, base) = hit.activation_target(&scene, &esm).unwrap();
        assert_eq!((id, base), (door, expected_base));
        let event = dir.on_activate(
            id,
            base,
            PLAYER_REF_ID,
            &scene,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
            pos,
            save.hour,
        );
        assert!(event.activation_consumed && event.player_teleport.is_none());
        let message = dir.pop_pending_mesg().unwrap();
        assert_eq!(message, expected_menu);
        let menu = build_mesg_from_esm(&esm, message, lang, &state, scene.cell_form_id);
        let record = &esm.messages[&message];
        assert!(menu.matches_record(record));
        let mut other = record.clone();
        other.form_id += 1;
        assert!(!menu.matches_record(&other));
        if record.cleaned_desc().is_empty() {
            assert_eq!(menu.body, record.edid);
        }
        if private {
            assert_eq!(menu.button_indices, [0, button]);
        } else if lift == Lift::Gomorrah {
            let rows = match door {
                0x10d6ac | 0x10d6ae => [0, 1, 4],
                0x10ddb4 => [0, 1, 2],
                0x10da76 => [0, 2, 4],
                _ => unreachable!(),
            };
            assert_eq!(menu.button_indices, rows);
        }
        let row = menu
            .button_indices
            .iter()
            .position(|&i| i == button)
            .expect("floor was hidden");
        assert_eq!(
            menu.buttons[row],
            esm.messages[&message].buttons[button as usize]
        );
        dir.notify_mesg_button(menu.button_indices[row]);
        let tick = dir.step(
            1. / 30.,
            save.hour,
            pos,
            &scene,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
        );
        assert!(!dir.has_unconsumed_button_press());
        assert_eq!(tick.player_move_target, Some(marker));
        let (next, arrival, ..) = tick
            .player_teleport
            .expect("door GameMode must issue MoveTo");
        assert_eq!(next, destination);
        assert_eq!(arrival.to_array(), esm.persistent_positions[&marker]);
        println!(
            "{:08X} offered {} at row {row}, reached marker {marker:08X} in {next:?}",
            id, menu.buttons[row]
        );
        target = next;
        pos = arrival;
    }
    assert_eq!(std::fs::read(file).unwrap(), before);
}
