//! Opt-in UI component regression. The save must already have the displayed
//! objective. No dialogue, quest state, inventory or saved coordinates are edited.
use super::*;

#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_FORT_SAVE with VMQ02 objective 2 active"]
fn fort_compass_and_pipboy_use_the_same_eligible_target() {
    let data = PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let file = PathBuf::from(std::env::var_os("OPENBRYO_FORT_SAVE").unwrap());
    let before = std::fs::read(&file).unwrap();
    let save = SaveData::from_json(std::str::from_utf8(&before).unwrap()).unwrap();
    let packed = PackedDataset::try_open(&data).unwrap();
    let (esm, vfs) = match &packed {
        Some(ds) => (ds.load_esm_index().unwrap(), Vfs::empty()),
        None => {
            let vfs = Vfs::open(&data).unwrap();
            (
                EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap(),
                vfs,
            )
        }
    };
    let graph = CellPortalGraph::from_esm(&esm);
    let mut state = save.into_rpg_state(&esm);
    let quest = esm.find_quest_by_edid("VMQ02").unwrap().form_id;
    assert_eq!(state.effective_tracked_quest_id(&esm), Some(quest));
    assert!(state.displayed_objectives.contains(&(quest, 2)));
    assert!(!state.completed_objectives.contains(&(quest, 2)));
    let radio = RadioManager::from_esm(&esm, &[]);
    let door = esm
        .door_portals
        .iter()
        .find(|d| d.door_ref_id == 0x13d4a5)
        .unwrap();
    let arrival = esm.persistent_positions[&0x129539];
    let lang = if has_non_ascii(&esm.quests[&quest].full_name) {
        UiLang::Zh
    } else {
        UiLang::En
    };
    for (name, point) in [("WastelandNV", arrival), ("TheFortWorld", door.dest_pos)] {
        let origin = Vec3::from_array(point);
        let (x, y) = openbryo_world::streaming::world_pos_to_grid(point[0], point[1]);
        let (scene, _) = load_scene_and_streamer_filtered(
            packed.as_ref(),
            &vfs,
            &esm,
            name,
            &CellTarget::Grid(x, y),
            1,
            &mut NifCache::new(),
            Some(&state),
        )
        .unwrap();
        let player = PlayerController::spawn_grounded(origin, 0., 0., true, false, &scene.collider);
        let actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &state);
        let outside = name == "WastelandNV";
        let expected = if outside {
            Vec3::from_array(door.source_pos)
        } else {
            let i = scene
                .actors
                .iter()
                .position(|a| a.form_id == 0x121ff0)
                .unwrap();
            assert!(actors[i].is_alive_active());
            actors[i].pos
        };
        let world = esm.find_world(name).unwrap();
        let shown = esm.find_world("WastelandNV").unwrap();
        let xy = |p: Vec3| {
            esm.project_world_pos_to_ancestor(world, shown.form_id, [p.x, p.y])
                .unwrap()
        };
        let wm = WorldMapData::build(&esm, &state, name, origin, 0., false, false);
        assert_eq!(wm.world_edid, shown.edid);
        let selected = wm.nearest_marker_to_player();
        let landmark = &wm.markers[selected];
        assert_eq!(landmark.form_id, 0x0cdf0d);
        assert_eq!(landmark.world_edid, shown.edid);
        assert!(landmark.is_quest_target);
        for mode in [PipBoyMapMode::World, PipBoyMapMode::Local] {
            let overlay = AppOverlay::PipBoy(PipBoyState {
                tab: PipBoyTab::Map,
                map_mode: mode,
                world_map_selected: selected,
                ..Default::default()
            });
            let hud = build_hud_state(
                &esm,
                &graph,
                false,
                &scene,
                name,
                &player,
                &mut state,
                &actors,
                save.hour,
                60.,
                0.,
                640,
                false,
                false,
                false,
                StealthMovementKind::Still,
                LookHit::None,
                None,
                0.,
                None,
                None,
                None,
                &overlay,
                &UserSettings::default(),
                lang,
                &radio,
                RadioStation::Off,
                None,
                None,
                0,
                false,
            );
            assert_eq!(hud.compass.waypoint_is_door, outside);
            assert_eq!(
                hud.compass.waypoint_rel_deg,
                Some(openbryo_world::rpg::relative_bearing_deg(
                    0., origin, expected
                ))
            );
            let UiOverlay::PipBoy(pb) = hud.overlay else {
                panic!("map overlay missing")
            };
            assert_eq!(
                pb.quests
                    .iter()
                    .filter(|q| q.tracked)
                    .map(|q| q.quest_id)
                    .collect::<Vec<_>>(),
                [quest]
            );
            if mode == PipBoyMapMode::Local {
                assert_eq!(
                    pb.local_map.unwrap().quest_xy,
                    Some([expected.x, expected.y])
                );
            } else {
                let map = pb.world_map.unwrap();
                assert_eq!(map.selected, selected);
                assert_eq!(map.player_xy, xy(origin));
                assert_eq!(map.quest_target_xy, Some(xy(expected)));
                assert_eq!(map.markers[map.selected].form_id, landmark.form_id);
                assert!(map.markers[map.selected].is_quest_target);
                assert_eq!(map.markers.iter().filter(|m| m.is_quest_target).count(), 1);
                println!(
                    "{name} -> {} selected={:08x} name={} compass_door={} player={:?} quest={:?}",
                    wm.world_edid,
                    landmark.form_id,
                    landmark.name,
                    outside,
                    map.player_xy,
                    map.quest_target_xy
                );
            }
        }
    }
    assert_eq!(before, std::fs::read(file).unwrap());
}
