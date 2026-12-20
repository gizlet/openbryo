//! Route A · Phase 1 Architecture Purity Audit (`zero_glue_architecture_audit`).
//!
//! Enforces strict OpenMW-style clean-room separation:
//! - Hardcoded Chapter-1 Rust glue (`DocClinicPhase`, `GuidedDialogueAction`, `GUIDED_STAGE_*`,
//!   `DOC_CLINIC_STAGE_*`, `grant_doc_mitchell_*`, `grant_sunny_varmint_*`,
//!   `begin_ghost_town_gunfight`, `begin_evil_raid`, `sync_scripted_actors`,
//!   `saloon_cobb_exit_walk`) MUST NOT exist in normal runtime files.
//! - Normal `RpgState::new_game()` starts empty-handed with zero hardcoded quests or gear so
//!   New Game boots exclusively from real `FalloutNV.esm` `StartQuest VCG00` + Start-Game-Enabled
//!   `QUST` / `SCDA` bytecode via `ScriptDirector::start_new_game`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use openbryo_formats::esm::EsmIndex;
use openbryo_world::rpg::RpgState;

const FORBIDDEN_GLUE_IDENTIFIERS: &[&str] = &[
    "DocClinicPhase",
    "GuidedDialogueAction",
    "GUIDED_STAGE_",
    "DOC_CLINIC_STAGE_",
    "grant_doc_mitchell_",
    "grant_sunny_varmint_",
    "begin_ghost_town_gunfight",
    "begin_evil_raid",
    "sync_scripted_actors",
    "saloon_cobb_exit_walk",
    "populate_goodsprings_",
    "0x00F1_A001",
    "0x00F1_A002",
    "0x00F1_A011",
    "0x00F1_A012",
    "0x00F1_B001",
    "0x00F1_B002",
    "0x00F1_B003",
    "0x00F1_C001",
    "0x00F1_C002",
    "0x00F1_C003",
    "0x00F1_D001",
    "0x00F1_E001",
    // M12: retired identity-driven hostility / raid / kill-counter / discovery / bottle glue.
    "FactionGroup",
    "ActorRaidRole",
    "TownRecruitKind",
    "recruit_test_townsfolk",
    "sync_test_raid_actors",
    "gunfight_started",
    "gunfight_victory",
    "gunfight_enemies_remaining",
    "evil_raid_started",
    "evil_raid_victory",
    "evil_raid_defenders_remaining",
    "evil_route_started",
    "sunny_following",
    "recruited_doc_mitchell",
    "recruited_trudy",
    "recruited_chet",
    "recruited_easy_pete",
    "shakedown_chet_done",
    "shakedown_doc_done",
    "saloon_argument_seen",
    "geckos_killed",
    "powder_gangers_killed",
    "goodsprings_defenders_killed",
    "joe_cobb_killed",
    "ringo_killed",
    "bottles_shot",
    "check_exterior_discoveries",
    "GOODSPRINGS_SOURCE_POS",
    "GOODSPRINGS_CEMETERY_EXT_POS",
    "GOODSPRINGS_GAS_STATION_EXT_POS",
    "classify_npc_faction",
    "classify_creature_faction",
    "fallback_creature_loot",
    "npc_has_ranged_weapon",
];

/// Character / location identity matchers from `openbryo_world::identity`. Gameplay runtime
/// modules must drive behaviour from ESM data (factions, scripts, packages, XMRC, XLOC, ...),
/// never by recognising a specific NPC, item or door. Only the explicitly allowlisted
/// debug / screenshot / test hosts below may call them.
const FORBIDDEN_IDENTITY_MATCHERS: &[&str] = &[
    "is_doc_mitchell",
    "is_sunny_smiles",
    "is_joe_cobb",
    "is_trudy",
    "is_victor",
    "is_cheyenne",
    "is_powder_ganger",
    "is_gecko",
    "door_targets_saloon",
    "is_doc_mitchell_house_cell",
    "is_stimpak_item",
    "is_iconic_stealable_item",
];

/// Gameplay runtime modules: no identity matcher may appear outside their `#[cfg(test)]` tail.
const GAMEPLAY_RUNTIME_MODULES: &[&str] = &[
    "crates/openbryo-world/src/rpg.rs",
    "crates/openbryo-world/src/radiant.rs",
    "crates/openbryo-world/src/director.rs",
    "crates/openbryo-world/src/script.rs",
    "crates/openbryo-world/src/scene.rs",
    "crates/openbryo-world/src/streaming.rs",
    "crates/openbryo-world/src/portal.rs",
    "crates/openbryo-world/src/worldmap.rs",
    "crates/openbryo-world/src/companion.rs",
    "crates/openbryo-world/src/gameplay.rs",
    "crates/openbryo-world/src/polish.rs",
    "crates/openbryo-world/src/actors.rs",
    "crates/openbryo-world/src/combat.rs",
    "crates/openbryo-world/src/layer3.rs",
    "crates/openbryo-world/src/stage2.rs",
    "crates/openbryo-world/src/effects.rs",
    "crates/openbryo-world/src/minigames.rs",
    "crates/openbryo-world/src/save.rs",
    "crates/openbryo-formats/src/factions.rs",
];

/// Explicit allowlist of modules that may use identity matchers, with the reason.
/// `main.rs` hosts the `--test-*` / `--screenshot-*` CLI drivers (debug camera framing and
/// scripted test routes); `cheats.rs` is the debug console; `identity.rs` defines them.
const IDENTITY_MATCHER_ALLOWLIST: &[&str] = &[
    "crates/openbryo-world/src/identity.rs",
    "crates/openbryo-world/src/cheats.rs",
    "crates/openbryo-app/src/main.rs",
];

const RUNTIME_FILES_TO_AUDIT: &[&str] = &[
    "crates/openbryo-world/src/rpg.rs",
    "crates/openbryo-world/src/radiant.rs",
    "crates/openbryo-world/src/director.rs",
    "crates/openbryo-world/src/script.rs",
    "crates/openbryo-world/src/scene.rs",
    "crates/openbryo-world/src/streaming.rs",
    "crates/openbryo-world/src/portal.rs",
    "crates/openbryo-world/src/worldmap.rs",
    "crates/openbryo-world/src/companion.rs",
    "crates/openbryo-world/src/gameplay.rs",
    "crates/openbryo-world/src/polish.rs",
    "crates/openbryo-world/src/actors.rs",
    "crates/openbryo-world/src/combat.rs",
    "crates/openbryo-world/src/layer3.rs",
    "crates/openbryo-world/src/stage2.rs",
    "crates/openbryo-world/src/cheats.rs",
    "crates/openbryo-formats/src/factions.rs",
    "crates/openbryo-app/src/main.rs",
];

#[test]
fn zero_glue_architecture_audit() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root two levels above crates/openbryo-app");

    let mut violations = Vec::new();
    for rel in RUNTIME_FILES_TO_AUDIT {
        let full = repo_root.join(rel);
        let src = fs::read_to_string(&full)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", full.display()));
        for (line_idx, line) in src.lines().enumerate() {
            for &ident in FORBIDDEN_GLUE_IDENTIFIERS {
                if line.contains(ident) {
                    violations.push(format!(
                        "{}:{}: forbidden Chapter-1 glue identifier `{}`",
                        rel,
                        line_idx + 1,
                        ident
                    ));
                }
            }
        }
    }

    for rel in GAMEPLAY_RUNTIME_MODULES {
        assert!(
            !IDENTITY_MATCHER_ALLOWLIST.contains(rel),
            "{rel} cannot be both a gameplay runtime module and identity-matcher allowlisted"
        );
        let full = repo_root.join(rel);
        let src = fs::read_to_string(&full)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", full.display()));
        for (line_idx, line) in src.lines().enumerate() {
            if line.trim_start().starts_with("#[cfg(test)]") {
                break; // unit-test tail of the module
            }
            if line.trim_start().starts_with("//") {
                continue;
            }
            for &ident in FORBIDDEN_IDENTITY_MATCHERS {
                let hit = line.match_indices(ident).any(|(pos, _)| {
                    let tail = &line[pos + ident.len()..];
                    !tail.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                });
                if hit {
                    violations.push(format!(
                        "{}:{}: identity matcher `{}` in gameplay runtime (drive it from ESM data)",
                        rel,
                        line_idx + 1,
                        ident
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "Route A Zero-Glue Architecture Audit FAILED! Hardcoded Chapter-1 glue leaked into normal runtime:\n{}",
        violations.join("\n")
    );

    // Normal New Game MUST start empty-handed so real `VCG00` / `VCG01` ESM bytecode drives everything!
    let empty_esm = EsmIndex::from_parts(
        PathBuf::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        Vec::new(),
        Vec::new(),
        HashMap::new(),
        None,
        None,
    );
    let fresh = RpgState::new_game(&empty_esm);
    assert!(
        fresh.quests.is_empty(),
        "RpgState::new_game() must not pre-seed hardcoded quests"
    );
    assert!(
        fresh.inventory.is_empty(),
        "RpgState::new_game() must start empty-handed (starter gear comes from VCG01 Farewell SCDA)"
    );
    assert!(
        !fresh.has_pipboy,
        "RpgState::new_game() must not pre-grant Pip-Boy 3000 before Doc Mitchell's real ESM handoff"
    );
    assert_eq!(
        fresh.caps, 0,
        "RpgState::new_game() must start with 0 caps (caps come from VCG01 Farewell SCDA)"
    );
}
