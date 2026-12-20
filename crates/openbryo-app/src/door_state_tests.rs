//! Exercise the actual swing-door geometry through both production loaders.
//! Only reads the supplied save, earned after using the station console and
//! taking the elevator back from the vault. No script state is injected.
use super::*;

#[test]
#[ignore = "requires OPENBRYO_DATA and OPENBRYO_STATION_SAVE from a completed vault visit"]
fn saved_hatch_restores_its_leaf_and_real_collision_on_load_and_reentry() {
    const HATCH: u32 = 0x125214;
    const CONSOLE: u32 = 0x125217;
    let root = PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let file = PathBuf::from(std::env::var_os("OPENBRYO_STATION_SAVE").unwrap());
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
