//! Opt-in component check with supplied WEAP, CPTH, CAMS and placed geometry.
//! Each shot runs in an isolated in-memory RPG state, without a campaign save.
use openbryo_formats::{
    bsa::Vfs,
    esm::{eval_condition_with_esm, EsmIndex},
    math::Vec3,
};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    effects::{KillCamController, KillCamKind},
    gameplay::VatsSession,
    polish::PLAYER_BASE_ID,
    radiant::RadiantAiState,
    rpg::{ActorRuntime, RpgState},
    scene::{load_scene, CellTarget},
};

#[test]
#[ignore = "requires raw or packed OPENBRYO_DATA with camera records"]
fn ordinary_vats_shot_matches_the_original_camera_path_and_clears() {
    let data = std::path::PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let target = CellTarget::Grid(-18, 0);
    let (mut esm, scene) = match PackedDataset::try_open(&data).unwrap() {
        Some(ds) => (
            ds.load_esm_index().unwrap(),
            ds.try_load_scene("WastelandNV", &target).unwrap().unwrap(),
        ),
        None => {
            let vfs = Vfs::open(&data).unwrap();
            let esm = EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap();
            let scene = load_scene(&vfs, &esm, "WastelandNV", &target, 0).unwrap();
            (esm, scene)
        }
    };
    // The two paths use the same random threshold and right-hand clearance.
    // Their action tests differ. Isolate each path without editing its CTDAs.
    let ordinary = esm.camera_paths[&0x74943].clone();
    let special = esm.camera_paths[&0x11e6a9].clone();
    let action = |path: &openbryo_formats::esm::CpthRecord| {
        *path
            .conditions
            .iter()
            .find(|c| c.func_id == 408 && c.param1 == 6)
            .unwrap()
    };
    assert_eq!(
        (action(&ordinary).param2, action(&ordinary).comp_val),
        (18, 0.)
    );
    assert_eq!(
        (action(&special).param2, action(&special).comp_val),
        (18, 1.)
    );
    for (weapon, expected) in [(0x4333, 4), (0x4335, 3), (0x161246, 19)] {
        let mut rpg = RpgState::new_game(&esm);
        rpg.add_item(&esm, weapon, 1);
        rpg.equipped_weapon = Some(weapon);
        rpg.weapon_holstered = false;
        let thrown = expected == 19;
        if !thrown {
            rpg.ammo_in_clip.insert(weapon, 1);
        }
        rpg.ap = 100.;
        rpg.rng_seed = 1;
        let ai = RadiantAiState::new(&scene, &esm);
        let mut director = ScriptDirector::new();
        let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &rpg);
        let mut order: Vec<_> = (0..actors.len())
            .filter(|&i| actors[i].is_alive_active())
            .collect();
        order.sort_by_key(|&i| actors[i].form_id);
        let (i, eye, mut session) = order
            .into_iter()
            .find_map(|i| {
                let at = actors[i].world_aabb.center();
                let eye = at.sub(Vec3::Y.scale(180.));
                let mut v = VatsSession::try_open(eye, Vec3::Y, &esm, &scene, &actors, &rpg)?;
                v.selected_target = v.targets.iter().position(|&j| j == i)?;
                v.queue_selected_with_esm(Some(&esm), eye, &scene, &actors, &rpg)
                    .ok()?;
                Some((i, eye, v))
            })
            .expect("no exposed target");
        actors[i].hp = 1.;
        director.refresh_world_snapshot(&scene, &esm, &mut rpg, &ai, &actors, eye, false);
        let ap = rpg.ap;
        assert!(session.start_execution());
        let (event, done) = session.step_execution(0.1, &esm, &scene, &mut actors, &mut rpg);
        let shot = event.unwrap();
        println!(
            "weapon={weapon:08x} target={:08x} action={:?} hit={} killed={} damage={}",
            actors[i].form_id, shot.action, shot.hit, shot.killed, shot.damage
        );
        assert!(done && shot.hit && shot.killed);
        assert_eq!((shot.weapon, shot.action), (Some(weapon), Some(expected)));
        assert_eq!(rpg.ap, ap - session.queued[0].ap_cost);
        if thrown {
            assert_eq!(rpg.equipped_weapon, None);
            assert_eq!(rpg.item_count(weapon), 0);
        } else {
            assert_eq!(rpg.ammo_in_clip[&weapon], 0);
        }
        let before = (
            actors[i].hp,
            rpg.ap,
            rpg.xp,
            rpg.rng_seed,
            rpg.item_count(weapon),
        );
        director.set_vats_shot(&mut rpg, Some(&shot), &actors, eye);
        let context = rpg.build_condition_context(PLAYER_BASE_ID, None, false, None);
        assert_eq!(
            eval_condition_with_esm(&action(&ordinary), &context, &esm),
            Some(true)
        );
        assert_eq!(
            eval_condition_with_esm(&action(&special), &context, &esm),
            Some(false)
        );
        let mut camera = KillCamController::new();
        // For these CPTH IDs, seed 37 yields rolls 9 and 23, each below 25.
        let play = |cam: &mut KillCamController, esm: &EsmIndex, rpg: &RpgState| {
            cam.try_trigger_vats(
                esm,
                KillCamKind::VatsLethal,
                eye,
                shot.hit_point,
                37,
                &scene.collider,
                rpg,
            )
        };
        esm.camera_paths.clear();
        esm.camera_paths.insert(special.form_id, special.clone());
        assert!(!play(&mut camera, &esm, &rpg));
        assert!(!camera.is_active());
        esm.camera_paths.clear();
        esm.camera_paths.insert(ordinary.form_id, ordinary.clone());
        assert!(play(&mut camera, &esm, &rpg));
        assert!(ordinary.shot_ids.contains(&camera.shot_id().unwrap()));
        println!(
            "accepted path={:08x} shot={:08x} rejected={:08x}",
            ordinary.form_id,
            camera.shot_id().unwrap(),
            special.form_id
        );
        director.set_vats_shot(&mut rpg, None, &actors, eye);
        let cleared = rpg.build_condition_context(PLAYER_BASE_ID, None, false, None);
        assert_eq!(
            eval_condition_with_esm(&action(&ordinary), &cleared, &esm),
            None
        );
        camera.cancel();
        assert!(!play(&mut camera, &esm, &rpg));
        assert_eq!(
            before,
            (
                actors[i].hp,
                rpg.ap,
                rpg.xp,
                rpg.rng_seed,
                rpg.item_count(weapon)
            )
        );
    }
}
