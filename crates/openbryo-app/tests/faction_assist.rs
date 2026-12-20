//! Isolated combat component replay from real school-arrival and post-fight saves.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex, math::Vec3};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    combat::CombatEnv,
    director::ScriptDirector,
    portal::{reconcile_scene_actors, sync_reconciled_runtimes, ActorTemplateCache},
    radiant::RadiantAiState,
    rpg::{step_actors_ai_rpg, sync_actor_enable_states, ActorRuntime},
    save::SaveData,
    scene::{load_scene, CellTarget},
    script::script_ref_factions,
};
use std::{env, fs, path::PathBuf};

const KING: u32 = 0x10d8e0;
const SINGER: u32 = 0x1558d0;
const PACER: u32 = 0x10e0ce;
const CAPTAIN: u32 = 0x1207aa;
const KINGS: u32 = 0x111484;
const PACER_FACTION: u32 = 0x11a4d8;
const SHARED: u32 = 0x13fb6a;
const QUEST: u32 = 0x11f95b;

#[test]
#[ignore = "requires OPENBRYO_KINGS_BEFORE, OPENBRYO_KINGS_AFTER, OPENBRYO_SOURCE_DATA and OPENBRYO_DATA"]
fn kings_encounter_uses_effective_factions_after_the_argument() {
    let [before, after] = ["OPENBRYO_KINGS_BEFORE", "OPENBRYO_KINGS_AFTER"].map(|name| {
        let path = PathBuf::from(env::var_os(name).unwrap());
        let text = fs::read_to_string(&path).unwrap();
        let save = SaveData::from_json(&text).unwrap();
        (path, text, save)
    });
    for name in ["OPENBRYO_SOURCE_DATA", "OPENBRYO_DATA"] {
        let root = PathBuf::from(env::var_os(name).unwrap());
        let pack = PackedDataset::try_open(&root).unwrap();
        assert_eq!(pack.is_some(), name == "OPENBRYO_DATA");
        let vfs = pack.is_none().then(|| Vfs::open(&root).unwrap());
        let target = CellTarget::Name(before.2.cell_spec.clone());
        let (esm, mut scene) = match &pack {
            Some(p) => (
                p.load_esm_index().unwrap(),
                p.try_load_scene("WastelandNV", &target).unwrap().unwrap(),
            ),
            None => {
                let vfs = vfs.as_ref().unwrap();
                let esm = EsmIndex::open(vfs.find_plugin("FalloutNV.esm").unwrap()).unwrap();
                let scene = load_scene(vfs, &esm, "WastelandNV", &target, 0).unwrap();
                (esm, scene)
            }
        };
        let mut rpg = before.2.into_rpg_state(&esm);
        let post = after.2.into_rpg_state(&esm);
        // Both the historical attribution and the actual affiliation edits
        // come from the original save. Never apply the post-fight state here.
        assert_eq!(post.actor_killers.get(&KING), Some(&SINGER));
        assert_eq!(post.actor_killers.get(&PACER), Some(&CAPTAIN));
        assert!(rpg.displayed_objectives.contains(&(QUEST, 70)));
        scene.restore_swing_doors(&esm, &rpg);
        let mut templates = ActorTemplateCache::new();
        reconcile_scene_actors(
            &mut scene,
            &esm,
            &rpg,
            &mut templates,
            vfs.as_ref(),
            |id, base| {
                pack.as_ref()
                    .and_then(|p| p.find_actor_instance_in_packed_cells(&esm, id, base))
            },
        );
        let index = |id| scene.actors.iter().position(|a| a.form_id == id).unwrap();
        let (king, singer, pacer) = (index(KING), index(SINGER), index(PACER));
        let mut actors = ActorRuntime::from_scene_actors_with_esm(&scene.actors, &esm, &rpg);
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut director = ScriptDirector::new();
        sync_reconciled_runtimes(&scene, &rpg, &mut actors, &mut ai);
        sync_actor_enable_states(&scene, &esm, &rpg, &mut actors);
        let hour = before.2.hour;
        let player = Vec3::new(-60.2, -2363.9, 448.0);
        director.refresh_world_snapshot(&scene, &esm, &mut rpg, &ai, &actors, player, true);
        let env = CombatEnv::new(Some(&esm), &rpg, &scene.actors);
        assert!(env.assists(singer, king));
        assert!(env.assists(singer, pacer));
        director.on_enter_cell(
            &scene,
            &esm,
            &mut rpg,
            &mut ai,
            &mut actors,
            Vec3::from_array(before.2.pos),
            hour,
        );
        // Reuse the player's recorded observation point. The King and the other
        // actors select their own packages, targets, weapons and hit locations.
        const DT: f32 = 1.0 / 30.0;
        let mut answer = None;
        for _ in 0..300 {
            let events = ai.step(DT, hour, player, true, None, &scene, &esm, &rpg, &mut actors);
            director.apply_radiant_events(
                &events,
                &scene,
                &esm,
                &mut rpg,
                &mut ai,
                &mut actors,
                player,
                hour,
            );
            director.step(DT, hour, player, &scene, &esm, &mut rpg, &mut ai, &mut actors);
            if let Some((i, menu, _)) =
                director.take_force_greet_dialogue(&scene, &esm, &mut rpg, &mut ai, &mut actors, player, hour)
            {
                if i == king {
                    answer = Some(menu);
                    break;
                }
            }
        }
        let mut menu = answer.expect("the King's dialogue package did not open");
        assert_eq!(menu.current_info_id, Some(0x1563fa));
        for choice in [Some(0x1563f8), None] {
            while menu.advance_page() {}
            menu.selected = menu
                .choices
                .iter()
                .position(|row| row.info_form_id == choice && row.is_goodbye == choice.is_none())
                .unwrap();
            let result = menu.choose_selected_with_scripts(&esm, &mut rpg, hour);
            assert_eq!(result.closed, choice.is_none());
            director.ingest_external_report(
                result.script_report,
                &scene,
                &esm,
                &mut rpg,
                &mut ai,
                &mut actors,
                player,
                hour,
            );
        }
        let mut lines = Vec::new();
        for _ in 0..1200 {
            let ev = ai.step(DT, hour, player, true, None, &scene, &esm, &rpg, &mut actors);
            director.apply_radiant_events(&ev, &scene, &esm, &mut rpg, &mut ai, &mut actors, player, hour);
            let out = director.step(DT, hour, player, &scene, &esm, &mut rpg, &mut ai, &mut actors);
            for line in out.speech_starts.iter().filter(|l| l.topic_id == 0x1563e9) {
                lines.push(line.info_form_id);
            }
            if rpg.displayed_objectives.contains(&(QUEST, 75)) {
                break;
            }
        }
        println!("{name} argument {lines:x?}");
        assert_eq!(lines, [0x1563fd, 0x1563fe, 0x1563ff, 0x156400, 0x156401]);
        assert!(rpg.displayed_objectives.contains(&(QUEST, 75)));
        for id in [PACER, 0x156411, 0x156412, 0x156413, 0x156414] {
            assert_eq!(
                rpg.faction_runtime.memberships[&id],
                post.faction_runtime.memberships[&id]
            );
            assert!(rpg.faction_runtime.memberships[&id].contains(&(KINGS, -1)));
        }
        let env = CombatEnv::new(Some(&esm), &rpg, &scene.actors);
        assert_eq!(
            script_ref_factions(&esm, &rpg, PACER, 0),
            env.profiles[pacer].factions
        );
        assert_eq!(env.profiles[singer].assistance, 2);
        assert_eq!(env.profiles[singer].aggression, 1);
        assert!(env.assists(singer, king) && !env.attacks_actor(singer, king));
        assert!(!env.assists(singer, pacer) && env.attacks_actor(singer, pacer));
        assert!(env.attacks_actor(pacer, singer) && !env.assists(pacer, singer));
        for f in [KINGS, 0xa46e7, 0x1b2a4] {
            for key in [(PACER_FACTION, f), (f, PACER_FACTION)] {
                assert_eq!(
                    rpg.faction_runtime.reaction_overrides[&key],
                    post.faction_runtime.reaction_overrides[&key]
                );
            }
        }
        assert!(env.profiles[pacer].factions.contains(&(PACER_FACTION, 0)));
        assert!(!env.profiles[pacer].factions.contains(&(KINGS, 0)));
        assert!(env.profiles[pacer].factions.contains(&(SHARED, 0)));
        assert!(env.profiles[singer].factions.contains(&(SHARED, 0)));
        assert!(env.profiles[singer].factions.contains(&(KINGS, 0)));
        // Compare ordinary affiliations with distinct source self-rows, and
        // check an unrelated shared group with no declared combat reaction.
        use openbryo_formats::factions::{REACTION_ALLY, REACTION_FRIEND, REACTION_NEUTRAL};
        for (faction, expected) in [
            (KINGS, REACTION_ALLY),
            (PACER_FACTION, REACTION_ALLY),
            (0xa46e7, REACTION_ALLY),
            (0xee68a, REACTION_ALLY),
            (0x134b6c, REACTION_FRIEND),
            (0x1736ff, REACTION_NEUTRAL),
            (0x711a6, REACTION_ALLY),
        ] {
            assert!(esm.faction_records.contains_key(&faction));
            assert_eq!(
                env.factions
                    .reaction_between(Some(&esm), &[(faction, 0)], &[(faction, 1)]),
                expected
            );
        }
        let mut singer_targeted_pacer = false;
        let mut singer_hit_pacer = false;
        let loyal = [KING, SINGER, 0x11a4da, 0x11849a, 0x10d8df, CAPTAIN];
        for frame in 0..180 {
            if frame % 8 == 0 {
                openbryo_world::rpg::sample_player_perception(
                    &esm,
                    &rpg,
                    &scene,
                    &mut actors,
                    player,
                    player.add(Vec3::Z.scale(108.0)),
                    hour,
                    openbryo_world::rpg::StealthMovementKind::Still,
                    false,
                );
            }
            let tick = step_actors_ai_rpg(
                DT,
                player,
                rpg.player_dt(&esm),
                &scene.actors,
                &mut actors,
                &scene.collider,
                false,
                Some(&esm),
                &mut rpg,
            );
            for hit in &tick.npc_hits {
                director.on_hit_with_limb(
                    hit.victim_ref_id,
                    hit.victim_base_id,
                    hit.attacker_ref_id,
                    hit.weapon_id,
                    Some(hit.limb),
                    &scene,
                    &esm,
                    &mut rpg,
                    &mut ai,
                    &mut actors,
                    player,
                    hour,
                );
            }
            let ev = ai.step(DT, hour, player, true, None, &scene, &esm, &rpg, &mut actors);
            director.apply_radiant_events(&ev, &scene, &esm, &mut rpg, &mut ai, &mut actors, player, hour);
            director.step(DT, hour, player, &scene, &esm, &mut rpg, &mut ai, &mut actors);
            singer_targeted_pacer |= actors[singer].combat_target == Some(PACER);
            for rt in actors.iter().filter(|a| loyal.contains(&a.form_id)) {
                assert!(
                    rt.combat_target.is_none_or(|id| id == PACER),
                    "frame {frame} unexpected target {:x} -> {:x?}",
                    rt.form_id,
                    rt.combat_target
                );
            }
            for h in &tick.npc_hits {
                if loyal.contains(&h.attacker_ref_id) {
                    assert_eq!(h.victim_ref_id, PACER);
                    singer_hit_pacer |= h.attacker_ref_id == SINGER;
                }
            }
        }
        assert!(singer_targeted_pacer && singer_hit_pacer);
        assert!(rpg.dead_actors.contains(&PACER));
        assert!(rpg.completed_objectives.contains(&(QUEST, 75)));
        assert!(rpg.displayed_objectives.contains(&(QUEST, 90)));
        assert!(!rpg.dead_actors.contains(&KING));
        assert!(loyal.iter().all(|id| actors[index(*id)].combat_target.is_none()));
        println!(
            "{name} singer targeted and hit Pacer, King health {}, Pacer killed by {:x?}, targets cleared",
            actors[king].hp,
            rpg.actor_killers.get(&PACER)
        );
    }
    for (path, text, _) in [before, after] {
        assert_eq!(fs::read_to_string(path).unwrap(), text);
    }
}
