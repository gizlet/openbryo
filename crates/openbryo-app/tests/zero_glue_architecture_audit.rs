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
