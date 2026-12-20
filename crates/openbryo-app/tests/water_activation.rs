//! Isolated source/pack check. The paid flag is a test input. The original
//! VFSWaterPump OnActivate must consume it and request the default action.
use openbryo_formats::{
    bsa::Vfs,
    esm::{eval_condition_with_esm, Condition, EsmIndex, CTDA_IS_WATER_OBJECT},
};
use openbryo_pack::{activation, runtime::PackedDataset};
use openbryo_world::{
    actors::{
        build_player_actor, evaluate_actor_pose_blended, ActorAnimState, AnimLibrary,
        FirstPersonRig,
    },
    director::{DirectorTickOutput, IdlePlayback, ScriptDirector},
    radiant::RadiantAiState,
    rpg::{ActorRuntime, RpgState},
    scene::{load_scene, CellTarget, Scene},
    script::{ScriptExecReport, PLAYER_REF_ID},
};
use std::{env, fs, path::PathBuf};

const PUMP: u32 = 0x123c83;
const BASE: u32 = 0x123c8e;
const DAM: u32 = 0x14dafd;
const VALVE: u32 = 0x154351;
const FIRST: u32 = 0x26eb4;
const THIRD: u32 = 0x26eb5;

fn check(rpg: &RpgState, esm: &EsmIndex, who: u32) -> Option<bool> {
    let ctx = rpg.build_condition_context(0, None, false, None);
    let row = Condition {
        operator: 0,
        comp_val: 1.,
        func_id: CTDA_IS_WATER_OBJECT,
        param1: 0,
        param2: 0,
        run_on: 2,
        reference: who,
    };
    eval_condition_with_esm(&row, &ctx, esm)
}

fn operate(
    esm: &EsmIndex,
    scene: &Scene,
    id: u32,
    base: u32,
    available: bool,
) -> Vec<IdlePlayback> {
    let device = scene
        .activators
        .iter()
        .find(|a| a.form_id == id)
        .expect("loaded water reference");
    assert_eq!(device.base_id, base);
    let mut rpg = RpgState::default();
    let mut ai = RadiantAiState::new(scene, esm);
    let mut live = ActorRuntime::from_scene_actors_with_esm(&scene.actors, esm, &rpg);
    let mut dir = ScriptDirector::new();
    let pos = device.pos;
    dir.refresh_world_snapshot(scene, esm, &mut rpg, &ai, &live, pos, false);
    assert_eq!(check(&rpg, esm, PLAYER_REF_ID), None);
    let mut delivered = Vec::new();
    for view in [Some(true), Some(false), None] {
        if id == PUMP {
            assert_eq!(esm.resolve_object_script(base), Some(0x123c8f));
            rpg.script_locals.insert((PUMP, 2), 1.0);
            rpg.ref_ownership_overrides.remove(&PUMP);
        } else {
            assert_eq!(esm.resolve_object_script(base), None);
        }
        dir.first_person = view;
        let action = dir.on_activate(
            id,
            base,
            PLAYER_REF_ID,
            scene,
            esm,
            &mut rpg,
            &mut ai,
            &mut live,
            pos,
            12.,
        );
        assert!(!action.activation_consumed && action.unknown_opcodes.is_empty());
        if id == PUMP {
            assert_eq!(rpg.script_locals.get(&(PUMP, 2)), Some(&0.));
            assert_eq!(
                rpg.ref_ownership_overrides.get(&PUMP),
                Some(&Some(0x111484))
            );
        }
        assert_eq!(check(&rpg, esm, PLAYER_REF_ID), available.then_some(true));
        for who in [id, base, 0x7] {
            assert_eq!(check(&rpg, esm, who), None);
        }
        let mut out = DirectorTickOutput::default();
        out.merge(action);
        if available && view.is_some() {
            assert_eq!(out.play_idles.len(), 1);
            let idle = out.play_idles[0];
            assert_eq!(idle.actor_ref, PLAYER_REF_ID);
            assert_eq!(idle.idle_id, if view == Some(true) { FIRST } else { THIRD });
            assert_eq!(idle.player_first_person, view);
            delivered.push(idle);
        } else {
            assert!(out.play_idles.is_empty());
        }
    }
    dir.first_person = Some(false);
    // Script-invoked native Activate skips SCRI but still performs one action.
    rpg.script_locals.insert((id, 2), 1.0);
    let mut report = ScriptExecReport::default();
    report.activate_requests.push((id, PLAYER_REF_ID, false));
    let native =
        dir.ingest_external_report(report, scene, esm, &mut rpg, &mut ai, &mut live, pos, 12.);
    assert_eq!(native.play_idles.len(), usize::from(available));
    assert_eq!(rpg.script_locals[&(id, 2)], 1.0);
    dir.on_item_equip(
        0x15169,
        PLAYER_REF_ID,
        scene,
        esm,
        &mut rpg,
        &mut ai,
        &mut live,
        pos,
        12.,
    );
    assert_eq!(check(&rpg, esm, PLAYER_REF_ID), None);
    for (reference, object) in [(id, if base == BASE { VALVE } else { BASE }), (base, base)] {
        let bad = dir.on_activate(
            reference,
            object,
            PLAYER_REF_ID,
            scene,
            esm,
            &mut rpg,
            &mut ai,
            &mut live,
            pos,
            12.,
        );
        assert!(bad.activation_consumed && bad.play_idles.is_empty());
        assert_eq!(check(&rpg, esm, PLAYER_REF_ID), None);
    }
    dir.on_activate(
        id,
        base,
        PLAYER_REF_ID,
        scene,
        esm,
        &mut rpg,
        &mut ai,
        &mut live,
        pos,
        12.,
    );
    dir.refresh_world_snapshot(scene, esm, &mut rpg, &ai, &live, pos, false);
    assert_eq!(check(&rpg, esm, PLAYER_REF_ID), None);
    delivered
}

fn playback(esm: &EsmIndex, vfs: &Vfs, pack: Option<&PackedDataset>, events: &[IdlePlayback]) {
    let mut lib = AnimLibrary::new();
    if let Some(pk) = pack {
        pk.populate_anim_library(&mut lib);
    }
    let mut state = ActorAnimState::default();
    let first = events[0];
    let third = events[1];
    assert!(!first.play(esm, &mut lib, vfs, &mut state, Some(false)));
    assert!(!third.play(esm, &mut lib, vfs, &mut state, Some(true)));
    assert!(third.play(esm, &mut lib, vfs, &mut state, Some(false)));
    let key = state.oneshot_idle_key.as_deref().unwrap();
    let clip = lib.peek_by_key(key).unwrap();
    let duration = clip.duration;
    eprintln!("body {key} {duration} s, {} tracks", clip.tracks.len());
    assert!(duration > 0. && !clip.tracks.is_empty());
    // The body mesh comes from raw data on raw runs only. Never use the raw
    // asset reader as a fallback when checking archive animation or hands.
    let body = pack.is_none().then(|| {
        build_player_actor(vfs, esm, false, None, &[], None, false, &Default::default()).unwrap()
    });
    state.advance(duration * 0.2, &lib);
    if let Some(body) = &body {
        assert!(evaluate_actor_pose_blended(body, &mut state, &lib, Default::default()) > 0);
        let start = state.pose_buf.clone();
        state.advance(duration * 0.4, &lib);
        evaluate_actor_pose_blended(body, &mut state, &lib, Default::default());
        assert!(start.iter().zip(&state.pose_buf).any(|(a, b)| a != b));
    }
    state.advance(duration, &lib);
    assert!(state.oneshot_idle_key.is_none());
    let mut rig = FirstPersonRig::build_with_reader(
        |p| match pack {
            Some(pk) => pk.read_fp_nif(p),
            None => vfs.read(p).ok(),
        },
        esm,
        false,
        None,
        None,
        true,
    )
    .unwrap();
    assert!(first.play(esm, &mut lib, vfs, &mut rig.anim_state, Some(true)));
    let key = rig.anim_state.upper_clip_key.as_deref().unwrap();
    let clip = lib.peek_by_key(key).unwrap();
    let duration = clip.duration;
    eprintln!("hands {key} {duration} s, {} tracks", clip.tracks.len());
    assert!(duration > 0. && !clip.tracks.is_empty());
    let mut verts = vec![];
    assert!(rig.step_and_skin(duration * 0.2, &lib, &mut verts).valid);
    let sample: Vec<_> = verts.iter().flatten().map(|v| v.pos).collect();
    assert!(rig.step_and_skin(duration * 0.4, &lib, &mut verts).valid);
    let moved = verts
        .iter()
        .flatten()
        .zip(sample)
        .filter(|(v, old)| v.pos != *old)
        .count();
    eprintln!("moving first-person vertices {moved}");
    assert!(moved > 0);
    rig.step_and_skin(duration, &lib, &mut verts);
    assert!(rig.anim_state.upper_clip_key.is_none());
}

fn exercise(esm: &EsmIndex, vfs: &Vfs, pack: Option<&PackedDataset>, available: bool) {
    let load = |world, target| match pack {
        Some(pk) => pk.try_load_scene(world, &target).unwrap().unwrap(),
        None => load_scene(vfs, esm, world, &target, 0).unwrap(),
    };
    let water = esm.activation.activators.values().flatten().count();
    eprintln!(
        "{} activators, {water} water, {} activation IDLEs",
        esm.activation.activators.len(),
        esm.activation.water_idle_ids(&esm.idles).len()
    );
    if available {
        assert_eq!(esm.activation.activators.len(), 1143);
        assert_eq!(esm.activation.water_idle_ids(&esm.idles).len(), 6);
        assert_eq!(water, 31);
        assert_eq!(esm.activation.activators[&BASE], Some(0x20d75));
        assert_eq!(esm.activation.activators[&VALVE], Some(0x20d75));
        assert_eq!(
            esm.activation.idle_conditions[&0x221b4][0].func_id,
            CTDA_IS_WATER_OBJECT
        );
        assert_eq!(esm.activation.idle_conditions[&FIRST].len(), 2);
        assert!(esm.activation.idle_conditions[&THIRD].is_empty());
    }
    let events = operate(
        esm,
        &load("FreesideNorthWorld", CellTarget::Grid(0, 1)),
        PUMP,
        BASE,
        available,
    );
    if available {
        assert_eq!(
            operate(
                esm,
                &load(
                    "WastelandNV",
                    CellTarget::Name("HooverDamIntPowerPlant01".into())
                ),
                DAM,
                VALVE,
                true
            ),
            events
        );
        playback(esm, vfs, pack, &events);
    }
}

#[test]
#[ignore = "requires OPENBRYO_SOURCE_DATA, OPENBRYO_LOCALIZED_ESM and OPENBRYO_DATA"]
fn source_and_packed_water_activation_agree() {
    let path = |key| PathBuf::from(env::var_os(key).unwrap());
    let vfs = Vfs::open(path("OPENBRYO_SOURCE_DATA")).unwrap();
    let mut source = None;
    for file in [
        vfs.find_plugin("FalloutNV.esm").unwrap(),
        path("OPENBRYO_LOCALIZED_ESM"),
    ] {
        let esm = EsmIndex::open(file).unwrap();
        exercise(&esm, &vfs, None, true);
        let table = activation::encode(&esm).unwrap();
        eprintln!("companion {} bytes", table.len());
        if let Some(prev) = &source {
            assert!(
                prev == &table,
                "English and translated activation tables differ"
            );
        }
        source = Some(table);
    }
    let pack = PackedDataset::try_open(path("OPENBRYO_DATA"))
        .unwrap()
        .unwrap();
    let mut esm = pack.load_esm_index().unwrap();
    let empty = Vfs::empty();
    let source = source.unwrap();
    if pack.resolve_pack_file(activation::FILE_NAME).is_file() {
        assert!(
            activation::encode(&esm).unwrap() == source,
            "mounted activation table differs from source"
        );
    } else {
        exercise(&esm, &empty, Some(&pack), false);
        let tmp = env::temp_dir().join(format!("water-activation-{}.bin", std::process::id()));
        fs::write(&tmp, source).unwrap();
        let loaded = activation::load(&mut esm, &tmp);
        fs::remove_file(tmp).unwrap();
        loaded.unwrap();
    }
    exercise(&esm, &empty, Some(&pack), true);
}
