//! Component checks only. No quest, save or placement is manufactured here.
use super::*;
use openbryo_pack::obcell::{decode_scene, encode_scene};

const PANEL: u32 = 0x153fce;
const BASE: u32 = 0x15423a;
const CONTROL: &str = "HooverDamIntPowerPlant01b";

fn fixture() -> (EsmIndex, Scene, Option<String>) {
    let root = PathBuf::from(std::env::var_os("OPENBRYO_DATA").unwrap());
    let ds = PackedDataset::try_open(&root).unwrap();
    let vfs = if ds.is_some() {
        Vfs::empty()
    } else {
        Vfs::open(&root).unwrap()
    };
    let plugin = std::env::var_os("OPENBRYO_ESM").map(PathBuf::from);
    let (esm, _) = load_esm_from_source(&root, plugin.as_deref(), ds.as_ref(), Some(&vfs)).unwrap();
    let cell = esm.find_interior_cell(CONTROL).unwrap();
    let expected = if ds.is_some() {
        None
    } else {
        let contents = esm.load_cell_meta_contents(cell).unwrap();
        let placement = contents.refrs.iter().find(|r| r.form_id == PANEL).unwrap();
        assert_eq!(placement.base_id, BASE);
        assert!(!placement.parent_activate_only);
        Some(
            placement
                .activation_prompt
                .as_deref()
                .expect("Missing original XATO")
                .to_owned(),
        )
    };
    let scene = load_scene_any(
        ds.as_ref(),
        &vfs,
        &esm,
        "WastelandNV",
        &CellTarget::Name(CONTROL.into()),
        0,
        &mut NifCache::new(),
    )
    .unwrap();
    assert_eq!(scene.cell_form_id, Some(cell.form_id));
    (esm, scene, expected)
}

fn ray(scene: &Scene, state: &RpgState, esm: &EsmIndex, camera: &Camera) -> bool {
    let hit = compute_look_hit_filtered(camera, scene, &[], &state.picked_up_refs, |id| {
        !state.destroyed_refs.contains(&id) && state.is_ref_enabled(esm, id)
    });
    hit.activation_target(scene, esm) == Some((PANEL, BASE))
}

fn camera_at_panel(scene: &Scene, state: &RpgState, esm: &EsmIndex) -> Camera {
    let panel = scene
        .activators
        .iter()
        .find(|a| a.form_id == PANEL)
        .unwrap();
    assert!(panel.aabb.is_valid());
    for yaw in (0..360).step_by(45) {
        for pitch_deg in [0., -15., -30.] {
            let mut cam = Camera {
                pos: panel.aabb.center(),
                yaw_deg: yaw as f32,
                pitch_deg,
                fov_y_deg: 70.,
                z_near: 4.,
                z_far: 12000.,
            };
            cam.pos = cam.pos.sub(cam.forward().scale(84.));
            if ray(scene, state, esm, &cam) {
                return cam;
            }
        }
    }
    panic!("No ordinary activation ray for the placed control panel");
}

#[test]
#[ignore = "requires OPENBRYO_DATA with the original master or cells baked with placement prompts"]
fn authored_activation_prompt_survives_raw_and_packed_rays() {
    let (esm, scene, source) = fixture();
    let base = &esm.base_objects[&BASE];
    assert_eq!(&base.sig, b"TACT");
    let state = RpgState::new_game(&esm);
    let packed = decode_scene(&encode_scene(&scene)).unwrap();
    let name = &scene
        .activators
        .iter()
        .find(|a| a.form_id == PANEL)
        .unwrap()
        .name;
    if let Some(label) = &source {
        assert_eq!(label, name);
    }
    for current in [&scene, &packed] {
        let a = current
            .activators
            .iter()
            .find(|a| a.form_id == PANEL)
            .unwrap();
        assert_eq!(a.base_id, BASE);
        assert_eq!(a.name, name.as_str());
        assert!(
            !a.name.trim().is_empty() && a.name != a.edid && a.name != base.edid,
            "Rebake this scene to preserve REFR XATO"
        );
        let cam = camera_at_panel(current, &state, &esm);
        assert!(ray(current, &state, &esm, &cam));
        let hidden =
            compute_look_hit_filtered(&cam, current, &[], &state.picked_up_refs, |id| id != PANEL);
        assert_ne!(hidden.activation_target(current, &esm), Some((PANEL, BASE)));
        for unlabelled in current
            .activators
            .iter()
            .filter(|a| a.name.trim().is_empty())
        {
            assert_ne!(unlabelled.form_id, PANEL);
        }
    }
    println!("Original placement label {name:?} survived the packed round trip. The disabled placement was not selectable.");
}

#[test]
#[ignore = "requires OPENBRYO_DATA with original or rebaked activation labels"]
fn panel_load_script_blocks_the_real_ray_outside_the_battle() {
    let (esm, scene, _) = fixture();
    let packed = decode_scene(&encode_scene(&scene)).unwrap();
    for current in [&scene, &packed] {
        let mut state = RpgState::new_game(&esm);
        let cam = camera_at_panel(current, &state, &esm);
        let trigger = current
            .triggers
            .iter()
            .find(|t| t.form_id == 0x15423c)
            .unwrap();
        let mut ai = RadiantAiState::new(current, &esm);
        let mut actors = ActorRuntime::from_scene_actors_with_esm(&current.actors, &esm, &state);
        let mut dir = ScriptDirector::new();
        let entry = current
            .doors
            .iter()
            .find(|d| d.form_id == 0x133881)
            .unwrap()
            .pos;
        assert!(!trigger.contains_actor(entry));
        dir.on_enter_cell(current, &esm, &mut state, &mut ai, &mut actors, entry, 12.);
        assert!(state.destroyed_refs.contains(&PANEL));
        assert!(!ray(current, &state, &esm, &cam));
        dir.step(
            1. / 30.,
            12.,
            trigger.pos,
            current,
            &esm,
            &mut state,
            &mut ai,
            &mut actors,
        );
        assert!(state.destroyed_refs.contains(&PANEL));
        assert!(!ray(current, &state, &esm, &cam));
        assert!(dir.pop_pending_mesg().is_none());
    }
}

mod panel;
