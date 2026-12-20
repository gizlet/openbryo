//! Opt-in verification of both quest rewards and the original armor script.
//! Only reads the supplied master and an existing standalone pack.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex, math::Vec3};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::{
    director::ScriptDirector,
    gameplay::{BarterActionOutcome, BarterSession},
    radiant::RadiantAiState,
    rpg::RpgState,
    save::SaveData,
    scene::Scene,
    script::{ScriptContext, ScriptVm, BLOCK_GAME_MODE, BLOCK_ON_EQUIP, PLAYER_REF_ID},
};

const ARMOR: u32 = 0x0010_0633;
const SCRIPT: u32 = 0x0010_062e;
const ENCHANTMENT: u32 = 0x0010_062f;
const ABILITY: u32 = 0x0010_0630;
const EFFECT: u32 = 0x0005_876d;

fn reload(esm: &EsmIndex, rpg: &RpgState) -> RpgState {
    let save = SaveData::from_runtime("test", "", [0.0; 3], 0.0, 0.0, false, 12.0, rpg)
        .with_loaded_plugins(&esm.loaded_plugins);
    SaveData::from_json(&save.to_json())
        .unwrap()
        .into_rpg_state(esm)
}

fn reward(esm: &EsmIndex, info_id: u32) -> RpgState {
    let info = esm
        .dialogue()
        .infos
        .iter()
        .find(|i| i.form_id == info_id)
        .unwrap();
    assert_eq!(info.quest_id, 0x000f_ed44);
    let mut rpg = RpgState::default();
    let ctx = ScriptContext {
        owner_id: info.quest_id,
        ..Default::default()
    };
    for script in &info.end_scripts {
        let report = ScriptVm::execute_compiled(script, esm, &mut rpg, &ctx);
        assert!(report.unknown_opcodes.is_empty());
    }
    assert_eq!(rpg.item_count(ARMOR), 1);
    // The VM auto-equips the first armor given to an empty outfit. This
    // path has a real ENCH but no script grant. Taking it off must suffice.
    assert_eq!(rpg.equipped_armor, Some(ARMOR));
    assert!(rpg.can_breathe_underwater(esm));
    assert!(!rpg.script_locals.contains_key(&(ARMOR, 1)));
    rpg.equip_or_use(esm, ARMOR);
    assert_eq!(rpg.equipped_armor, None);
    assert!(!rpg.can_breathe_underwater(esm));
    rpg
}

fn check(esm: &EsmIndex, scene: &Scene) {
    let armor = &esm.armors[&ARMOR];
    assert_eq!(armor.script_id, Some(SCRIPT));
    assert_eq!(esm.resolve_object_script(ARMOR), Some(SCRIPT));
    assert_eq!(armor.enchantment_id, Some(ENCHANTMENT));
    let enchantment = &esm.enchantments[&ENCHANTMENT];
    assert_eq!(enchantment.ench_type, 3);
    assert_eq!(enchantment.effects, esm.spells[&ABILITY].effects);
    let entry = enchantment.effects[0];
    assert_eq!(
        (
            entry.mgef_id,
            entry.actor_value,
            entry.magnitude,
            entry.duration
        ),
        (EFFECT, 53, 0.0, 0)
    );
    assert_eq!(esm.magic_effects[&EFFECT].actor_value, 53);
    for reward_info in [0x0010_7ae7, 0x0010_7ad4] {
        let mut rpg = reward(esm, reward_info);
        let mut director = ScriptDirector::new();
        let mut ai = RadiantAiState::new(scene, esm);
        let ticks = |d: &ScriptDirector| {
            d.block_type_counts
                .get(&BLOCK_GAME_MODE)
                .copied()
                .unwrap_or(0)
        };
        let tick =
            |director: &mut ScriptDirector, rpg: &mut RpgState, ai: &mut RadiantAiState, n| {
                let before = ticks(director);
                director.step(0.25, 12.0, Vec3::ZERO, scene, esm, rpg, ai, &mut []);
                assert_eq!(ticks(director) - before, n);
            };
        tick(&mut director, &mut rpg, &mut ai, 0);
        for (index, action) in ["unequip", "drop", "sell", "deposit", "remove"]
            .into_iter()
            .enumerate()
        {
            if rpg.item_count(ARMOR) == 0 {
                rpg.add_item(esm, ARMOR, 1);
            }
            assert!(!rpg.can_breathe_underwater(esm));
            rpg.equip_or_use(esm, ARMOR);
            // ENCH works on its own, including saves predating AddSpell support.
            assert!(rpg.can_breathe_underwater(esm));
            assert!(reload(esm, &rpg).can_breathe_underwater(esm));
            director.on_item_equip(
                ARMOR,
                PLAYER_REF_ID,
                scene,
                esm,
                &mut rpg,
                &mut ai,
                &mut [],
                Vec3::ZERO,
                12.0,
            );
            assert_eq!(
                director.block_type_counts[&BLOCK_ON_EQUIP],
                index as u64 + 1
            );
            assert_eq!(rpg.script_locals[&(ARMOR, 1)], 1.0);
            rpg = reload(esm, &rpg);
            rpg.add_item(esm, ARMOR, 1);
            tick(&mut director, &mut rpg, &mut ai, 1);
            let effects = &rpg.world_snapshot.condition_frame().unwrap().effects;
            for source in [ABILITY, ENCHANTMENT] {
                assert_eq!(
                    effects
                        .iter()
                        .filter(|e| e.target == PLAYER_REF_ID
                            && e.source == source
                            && e.effect == EFFECT)
                        .count(),
                    1
                );
            }
            assert_eq!(rpg.drop_item(ARMOR, 1), 1);
            assert!(rpg.can_breathe_underwater(esm));
            let hp = rpg.hp;
            rpg.breath_secs = 0.0;
            assert!(!rpg.step_breath(esm, true, 0.25));
            assert_eq!(rpg.breath_fraction(esm), None);
            assert_eq!(rpg.hp, hp);
            match action {
                "unequip" => {
                    rpg.equip_or_use(esm, ARMOR);
                    director.on_item_unequip(
                        ARMOR,
                        PLAYER_REF_ID,
                        scene,
                        esm,
                        &mut rpg,
                        &mut ai,
                        &mut [],
                        Vec3::ZERO,
                        12.0,
                    );
                }
                "drop" => assert_eq!(rpg.drop_item(ARMOR, 1), 1),
                "sell" => {
                    let mut session = BarterSession::open(esm, &mut rpg, 123, "test", 0);
                    session.toggle_pane();
                    session.player_selected = rpg
                        .inventory
                        .iter()
                        .position(|i| i.form_id == ARMOR)
                        .unwrap();
                    rpg.merchant_caps.insert(123, 10_000);
                    assert!(matches!(
                        session.trade_selected(esm, &mut rpg),
                        BarterActionOutcome::Sold { .. }
                    ));
                }
                "deposit" => assert_eq!(rpg.deposit_into_container(123, false, ARMOR, 1), 1),
                "remove" => assert!(rpg.remove_item(ARMOR, 1)),
                _ => unreachable!(),
            }
            assert_eq!(rpg.equipped_armor, None);
            assert_eq!(rpg.item_count(ARMOR), u32::from(action == "unequip"));
            assert_eq!(rpg.script_locals[&(ARMOR, 1)], 1.0);
            assert!(!rpg.can_breathe_underwater(esm));
            // The pending GameMode cleanup also survives a save on this frame.
            rpg = reload(esm, &rpg);
            assert!(!rpg.can_breathe_underwater(esm));
            rpg.breath_secs = 0.25;
            assert!(rpg.step_breath(esm, true, 0.25));
            assert_eq!(rpg.breath_fraction(esm), Some(0.0));
            tick(&mut director, &mut rpg, &mut ai, 1);
            assert_eq!(rpg.script_locals[&(ARMOR, 1)], 0.0);
            tick(&mut director, &mut rpg, &mut ai, 0);
            assert!(!rpg
                .world_snapshot
                .condition_frame()
                .unwrap()
                .effects
                .iter()
                .any(|e| e.target == PLAYER_REF_ID && e.effect == EFFECT));
            assert!(!reload(esm, &rpg).can_breathe_underwater(esm));
        }
    }
}

// Optional local save from a character who earned the reward while wearing
// another outfit. Exercise switching back without an explicit OnUnequip.
fn check_earned_reward(esm: &EsmIndex, scene: &Scene, path: &std::path::Path) {
    let bytes = std::fs::read(path).unwrap();
    let save = SaveData::from_json(std::str::from_utf8(&bytes).unwrap())
        .unwrap()
        .for_load_order(&esm.loaded_plugins)
        .unwrap();
    let mut rpg = save.into_rpg_state(esm);
    let original = rpg.equipped_armor.unwrap();
    assert_ne!(original, ARMOR);
    assert_eq!(rpg.item_count(ARMOR), 1);
    assert!(!rpg.can_breathe_underwater(esm));
    let mut director = ScriptDirector::new();
    let mut ai = RadiantAiState::new(scene, esm);
    for _ in 0..2 {
        rpg.equip_or_use(esm, ARMOR);
        director.on_item_equip(
            ARMOR,
            PLAYER_REF_ID,
            scene,
            esm,
            &mut rpg,
            &mut ai,
            &mut [],
            Vec3::ZERO,
            save.hour,
        );
        assert_eq!(rpg.script_locals[&(ARMOR, 1)], 1.0);
        rpg = reload(esm, &rpg);
        let hp = rpg.hp;
        for _ in 0..300 {
            assert!(!rpg.step_breath(esm, true, 0.25));
        }
        assert_eq!(rpg.breath_secs, rpg.max_breath_secs());
        assert_eq!(rpg.hp, hp);
        rpg.equip_or_use(esm, original);
        assert_eq!(rpg.equipped_armor, Some(original));
        assert!(!rpg.can_breathe_underwater(esm));
        assert!(!rpg.step_breath(esm, true, 0.25));
        assert_eq!(rpg.breath_secs, rpg.max_breath_secs() - 0.25);
        director.step(
            0.25,
            save.hour,
            Vec3::ZERO,
            scene,
            esm,
            &mut rpg,
            &mut ai,
            &mut [],
        );
        assert_eq!(rpg.script_locals[&(ARMOR, 1)], 0.0);
        assert!(!reload(esm, &rpg).can_breathe_underwater(esm));
    }
    assert_eq!(director.block_type_counts[&BLOCK_ON_EQUIP], 2);
    assert_eq!(director.block_type_counts[&BLOCK_GAME_MODE], 2);
    assert!(std::fs::read(path).unwrap() == bytes);
    eprintln!("earned rebreather save passed two 75-second dives and outfit changes in memory");
}

#[test]
#[ignore = "requires OPENBRYO_SOURCE_DATA and OPENBRYO_DATA with a full FalloutNV.esm and a standalone pack"]
fn real_quest_rebreather_lifecycle_in_source_and_pack() {
    let pack = PackedDataset::try_open(std::env::var_os("OPENBRYO_DATA").unwrap())
        .unwrap()
        .unwrap();
    let entry = pack
        .manifest()
        .cells
        .iter()
        .filter(|e| e.is_interior)
        .min_by_key(|e| e.byte_len)
        .unwrap();
    let scene = pack.load_scene_entry(entry).unwrap();
    assert!(scene.actors.is_empty());
    {
        let packed = pack.load_esm_index().unwrap();
        check(&packed, &scene);
        if let Some(path) = std::env::var_os("OPENBRYO_REBREATHER_SAVE") {
            check_earned_reward(&packed, &scene, path.as_ref());
        }
    }
    let source = Vfs::open(std::env::var_os("OPENBRYO_SOURCE_DATA").unwrap()).unwrap();
    let master = source.find_plugin("FalloutNV.esm").unwrap();
    check(&EsmIndex::open_at_path(&master).unwrap(), &scene);
}
