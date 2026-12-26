//! Legion Act III: Caesar's tumor surgery (`VMS35` Et Tumor, Brute?) and
//! President Kimball's assassination (`VMQ03b` Arizona Killer via Science 50
//! anti-aircraft gun), leading directly into `VMQ02 QOBJ 120` and Hoover Dam.
use super::{active, dist, lucky38, row, takeover, target, Goal, InputFrame, Vec3, View};
use openbryo_formats::esm::QuestRecord;
use openbryo_gfx::sdl::CONTROLLER_BUTTON_A;
use openbryo_world::script::get_quest_var;

const VMQ02: u32 = 0x0012_9d14;
const VMS35: u32 = 0x0012_52d6;
const VMQ03B: u32 = 0x0013_1f09;
const CAESAR: u32 = 0x0012_1ff0;
const LUCIUS: u32 = 0x0011_fc9e;
const LANIUS: u32 = 0x0013_7a9d;

pub(super) const CLINIC_MARKER: u32 = 0x000f_05db;
const CRIMSON_CARAVAN: u32 = 0x000e_ec30;
const FREESIDE_NORTH_GATE: u32 = 0x0013_a66a;
pub(super) const CLINIC_CELL: u32 = 0x000e_d19f;
pub(super) const CLINIC_EXT_DOOR: u32 = 0x000f_9dcc;
pub(super) const CLINIC_INT_EXIT: u32 = 0x000e_d1aa;
pub(super) const USANAGI: u32 = 0x000e_d4dd;
pub(super) const USANAGI_BASE: u32 = 0x000e_c7a3;
pub(super) const USANAGI_STORE_INFO: u32 = 0x0014_ccd8;
const SURGICAL_TOOLBOX: u32 = 0x0015_7377;
pub(super) const SURGICAL_TOOLS: u32 = 0x0015_7249;
const CLINIC_CABINET: u32 = 0x0017_a6ff;
pub(super) const DOCTOR_BAG: u32 = 0x000c_b05c;
const COMA_MSG: u32 = 0x0015_7247;
const SURGERY_OK_MSG: u32 = 0x0015_79ac;

const BOULDER_MARKER: u32 = 0x000c_df06;
const CATO: u32 = 0x0013_f372;
const CATO_CROWD_MARKER: u32 = 0x0013_f379;
pub(super) const NCR_TROOPER_ARMOR: u32 = 0x000e_e692;
const ODECK_CELL: u32 = 0x0013_0dde;
const ODECK_EXT_DOOR: u32 = 0x0013_155f;
const ODECK_INT_EXIT: u32 = 0x0013_151a;
const ODECK_INNER_DBL: u32 = 0x0013_1519;
const ODECK_OUTER_DBL: u32 = 0x0013_155e;
const GUN_CONSOLE: u32 = 0x0013_3083;
const GUN_CONSOLE_MSG: u32 = 0x0013_3085;
const GUN_CONTROLS_MSG: u32 = 0x0013_e5be;
const GUN_SUCCESS_MSG: u32 = 0x0013_e5c1;

#[derive(Default)]
pub(super) struct Caesar {
    visited_usanagi: bool,
}

pub(super) fn surgery_active(v: &View<'_>, q: &QuestRecord) -> bool {
    q.form_id == VMQ02
        && active(v, VMQ02, 90)
        && !v.quest_done("VMS35")
        && v.rpg.quest_stage(VMS35) >= 10
}

pub(super) fn assassination_active(v: &View<'_>, q: &QuestRecord) -> bool {
    q.form_id == VMQ02
        && active(v, VMQ02, 100)
        && !v.quest_done("VMQ03b")
        && v.rpg.quest_stage(VMQ03B) >= 10
}

pub(super) fn train(v: &View<'_>, q: &QuestRecord) -> bool {
    q.form_id == VMQ02
        && (active(v, VMQ02, 75)
            || active(v, VMQ02, 85)
            || active(v, VMQ02, 90)
            || active(v, VMQ02, 100)
            || active(v, VMQ02, 110)
            || active(v, VMQ02, 120))
}

pub(super) fn travelling(v: &View<'_>, q: &QuestRecord) -> bool {
    (surgery_active(v, q) || assassination_active(v, q))
        && v.world
            .is_some_and(|w| !w.scene.is_interior && w.world_edid == "WastelandNV")
}

pub(super) fn needs_ncr_disguise(v: &View<'_>, q: &QuestRecord) -> bool {
    assassination_active(v, q)
        && (active(v, VMQ03B, 15) || active(v, VMQ03B, 20))
        && v.rpg.item_count(NCR_TROOPER_ARMOR) > 0
}

pub(super) fn watching_speech(v: &View<'_>, q: &QuestRecord) -> bool {
    assassination_active(v, q) && active(v, VMQ03B, 20)
}

impl Caesar {
    pub(super) fn sneak_for_tools(&self, v: &View<'_>, q: &QuestRecord) -> bool {
        self.visited_usanagi
            && surgery_active(v, q)
            && v.rpg.item_count(SURGICAL_TOOLS) == 0
            && v.world
                .is_some_and(|w| w.scene.cell_form_id == Some(CLINIC_CELL))
    }

    pub(super) fn bartering(&self, v: &View<'_>, q: &QuestRecord, speaker_ref_id: u32) -> bool {
        surgery_active(v, q) && speaker_ref_id == USANAGI && !self.visited_usanagi
    }

    pub(super) fn is_usanagi_base(&self, base_id: u32) -> bool {
        base_id == USANAGI_BASE && !self.visited_usanagi
    }

    pub(super) fn finish_usanagi(&mut self) {
        self.visited_usanagi = true;
    }

    pub(super) fn fast_travel_marker(&self, v: &View<'_>, q: &QuestRecord) -> Option<u32> {
        let w = v.world?;
        if w.scene.is_interior || w.world_edid != "WastelandNV" {
            return None;
        }
        if surgery_active(v, q) {
            if v.rpg.item_count(SURGICAL_TOOLS) == 0 {
                let clinic_pos = Vec3::from_array(v.esm.find_map_marker_by_id(CLINIC_MARKER)?.pos);
                let marker = [CLINIC_MARKER, CRIMSON_CARAVAN, FREESIDE_NORTH_GATE]
                    .into_iter()
                    .find(|m| v.rpg.discovered_map_markers.contains(m))?;
                let jump_pos = Vec3::from_array(v.esm.find_map_marker_by_id(marker)?.pos);
                let cur_d = dist(w.player.foot_pos, clinic_pos);
                let jump_d = dist(jump_pos, clinic_pos);
                return (cur_d > 2_500.0 && cur_d > jump_d + 4_000.0).then_some(marker);
            }
            if !super::travel::arrived_at_fort(v) {
                return Some(takeover::FORT);
            }
            return None;
        }
        if assassination_active(v, q) && active(v, VMQ03B, 10) {
            let cato = v
                .esm
                .persistent_actors
                .get(&CATO)
                .map(|a| Vec3::from_array(a.home_pos))?;
            if dist(w.player.foot_pos, cato) > 20_000.0 {
                return Some(BOULDER_MARKER);
            }
            return None;
        }
        if q.form_id == VMQ02
            && (active(v, VMQ02, 100) || active(v, VMQ02, 110))
            && v.quest_done("VMQ03b")
            && !super::travel::arrived_at_fort(v)
        {
            return Some(takeover::FORT);
        }
        None
    }

    pub(super) fn goal(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        idx: i32,
    ) -> Result<Option<(u32, Goal)>, String> {
        if q.form_id != VMQ02 {
            return Ok(None);
        }
        let Some(w) = v.world else { return Ok(None) };
        let approach = |id| target(v, id, false, false).map(|(g, _)| (id, g));

        // 1. Et Tumor, Brute? (VMS35): acquire Surgical Tools & Doctor's Bag at
        //    New Vegas Medical Clinic, then return to Caesar's tent and operate.
        if surgery_active(v, q) {
            let has_tools = v.rpg.item_count(SURGICAL_TOOLS) > 0;
            if w.scene.cell_form_id == Some(CLINIC_CELL) {
                if !self.visited_usanagi {
                    if let Some(wp) = approach(USANAGI) {
                        return Ok(Some(wp));
                    }
                    self.visited_usanagi = true;
                }
                if w.scene
                    .containers
                    .iter()
                    .any(|c| c.form_id == CLINIC_CABINET && c.lock.is_none())
                    && !v
                        .rpg
                        .container_contents
                        .get(&CLINIC_CABINET)
                        .is_some_and(Vec::is_empty)
                {
                    if let Some(wp) = approach(CLINIC_CABINET) {
                        return Ok(Some(wp));
                    }
                }
                if !has_tools {
                    if let Some(wp) = approach(SURGICAL_TOOLBOX) {
                        return Ok(Some(wp));
                    }
                }
                return Ok(approach(CLINIC_INT_EXIT));
            }
            if !has_tools {
                if w.world_edid == "TheFortWorld" {
                    return Ok(approach(CLINIC_EXT_DOOR));
                }
                return Ok(approach(CLINIC_EXT_DOOR));
            }
            if !w.scene.is_interior
                && w.world_edid == "WastelandNV"
                && super::travel::arrived_at_fort(v)
            {
                return Ok(None);
            }
            return Ok(approach(CAESAR));
        }

        // 2. Arizona Killer (VMQ03b): rendezvous with Cato, infiltrate Hoover Dam
        //    in NCR Trooper Armor, activate the AA gun with Science 50, tell Cato,
        //    and watch Bear Force One go down.
        if assassination_active(v, q) {
            if active(v, VMQ03B, 10) {
                if get_quest_var(v.esm, v.rpg, VMQ03B, "bRunTimer").unwrap_or(0.0) >= 1.0 {
                    return Ok(Some((CATO, Goal::Reach(w.player.foot_pos))));
                }
                return Ok(approach(CATO));
            }
            if active(v, VMQ03B, 15) {
                let aa_active =
                    get_quest_var(v.esm, v.rpg, VMQ03B, "bAAGunActive").unwrap_or(0.0) >= 1.0;
                if !aa_active {
                    if w.scene.cell_form_id == Some(ODECK_CELL) {
                        return Ok(approach(ODECK_INNER_DBL));
                    }
                    if !w.scene.is_interior && w.world_edid == "WastelandNV" {
                        if w.player.foot_pos.z < 4_700.0 {
                            return Ok(approach(ODECK_EXT_DOOR));
                        }
                        if let Some(wp) = approach(GUN_CONSOLE) {
                            return Ok(Some(wp));
                        }
                    }
                    return Ok(approach(ODECK_EXT_DOOR));
                }
                // AA gun armed: return to ground-level crowd and signal Cato.
                if !w.scene.is_interior
                    && w.world_edid == "WastelandNV"
                    && w.player.foot_pos.z >= 4_700.0
                {
                    return Ok(approach(ODECK_OUTER_DBL));
                }
                if w.scene.cell_form_id == Some(ODECK_CELL) {
                    return Ok(approach(ODECK_INT_EXIT));
                }
                if w.runtimes
                    .iter()
                    .any(|rt| rt.form_id == CATO && rt.is_alive_active())
                {
                    return Ok(approach(CATO));
                }
                if let Some(&crowd) = v.esm.persistent_positions.get(&CATO_CROWD_MARKER) {
                    let pt = Vec3::from_array(crowd);
                    if dist(w.player.foot_pos, pt) <= 180.0 {
                        return Ok(Some((CATO_CROWD_MARKER, Goal::Reach(w.player.foot_pos))));
                    }
                    return Ok(Some((CATO_CROWD_MARKER, Goal::Reach(pt))));
                }
                return Ok(approach(CATO));
            }
            if active(v, VMQ03B, 20) {
                // Hold position while Bear Force One flies into the AA gun's firing arc.
                return Ok(Some((CATO, Goal::Reach(w.player.foot_pos))));
            }
        }

        // 3. Final readiness briefing with Caesar -> VEndGameWarningMsgLegion -> Lanius.
        if idx == 120 {
            if w.world_edid == "TheFortWorld" {
                if v.rpg.said_infos.contains(&0x0016_3c01) {
                    return Ok(Some((CAESAR, Goal::Reach(w.player.foot_pos))));
                }
                return Ok(approach(CAESAR));
            }
            if !w.scene.is_interior
                && w.world_edid == "WastelandNV"
                && w.player.foot_pos.x >= 94_000.0
            {
                // From the north canyon entry (102889, 23306), descend first to the
                // south canyon bend marker (102569, 18669) so the path does not cross
                // the x=102400 tile seam while targeting Lanius's tent door in (26,5).
                if w.player.foot_pos.y > 19_400.0 && w.player.foot_pos.x < 104_500.0 {
                    let bend = super::dam::LEGATE_CAMP_ROAD[0];
                    if let Some(&pos) = v.esm.persistent_positions.get(&bend) {
                        return Ok(Some((bend, Goal::Reach(Vec3::from_array(pos)))));
                    }
                }
                if let Some(wp) = super::dam::legate_camp_east_waypoint(v, w.player.foot_pos) {
                    return Ok(Some(wp));
                }
                return Ok(approach(LANIUS));
            }
        }
        Ok(None)
    }
}

pub(super) fn prompt(
    v: &View<'_>,
    q: &QuestRecord,
    m: &crate::MessageBoxState,
) -> Result<Option<InputFrame>, String> {
    if q.form_id != VMQ02 {
        return Ok(None);
    }
    let Some(id) = m.record_id else {
        return Ok(None);
    };
    let wanted = match id {
        COMA_MSG | GUN_CONSOLE_MSG | GUN_CONTROLS_MSG => 1,
        SURGERY_OK_MSG | GUN_SUCCESS_MSG => 0,
        _ => return Ok(None),
    };
    let record = v
        .esm
        .messages
        .get(&id)
        .ok_or_else(|| format!("Missing Legion message {id:08X}"))?;
    let choice = if wanted == 0 {
        0
    } else {
        lucky38::offered_floor(m, &record.buttons, wanted)
            .ok_or_else(|| format!("Choice {wanted} not offered on {id:08X}"))?
    };
    if m.selected == choice {
        println!("[route] Legion message {id:08X} ITXT={wanted}");
    }
    Ok(Some(row(m.selected, choice, CONTROLLER_BUTTON_A)))
}

pub(super) fn priority(v: &View<'_>, q: &QuestRecord, speaker: u32, info: u32) -> u8 {
    if q.form_id != VMQ02 {
        return 0;
    }
    match (speaker, info) {
        // Caesar QOBJ 85: Medicine 50 -> Medicine 75 to start VMS35 surgery.
        (CAESAR, 0x0016_4579) if active(v, VMQ02, 85) => 28,
        (CAESAR, 0x0016_457e) if active(v, VMQ02, 85) => 29,
        // Usanagi: ask about medical supplies to unlock ShowBarterMenu.
        (USANAGI, USANAGI_STORE_INFO) if active(v, VMQ02, 90) => 28,
        // Lucius when Caesar is in a coma: affirm we will perform the surgery.
        (LUCIUS, 0x0016_4bc1 | 0x0016_4bb8) if active(v, VMQ02, 90) => 28,
        // Caesar QOBJ 90 after curing tumor -> assign VMQ03b Arizona Killer.
        (CAESAR, 0x0014_4607) if v.quest_done("VMS35") => 29,
        // Cato Hostilius VMQ03b: brief -> rest till morning -> NCR disguise -> start speech.
        (CATO, 0x0013_f761 | 0x0015_ba04) if active(v, VMQ03B, 10) => 27,
        (CATO, 0x0013_f764 | 0x0013_f760) if active(v, VMQ03B, 10) => 28,
        (CATO, 0x0014_0708) if active(v, VMQ03B, 10) => 28,
        (CATO, 0x0014_0701) if active(v, VMQ03B, 10) => 29,
        (CATO, 0x0013_f36b)
            if active(v, VMQ03B, 15)
                && get_quest_var(v.esm, v.rpg, VMQ03B, "bAAGunActive").unwrap_or(0.0) >= 1.0 =>
        {
            29
        }
        // Caesar QOBJ 120: affirm readiness for Hoover Dam (triggers VEndGameWarningMsgLegion).
        (CAESAR, 0x0016_3c01) if active(v, VMQ02, 120) => 29,
        // Lanius tent briefing if VMQ02 is still the active quest during greeting.
        (LANIUS, 0x0014_4ed3 | 0x0014_4ed5) => 26,
        (LANIUS, 0x0014_658d) => 28,
        (LANIUS, 0x0014_658e) => 29,
        _ => 0,
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    assert!(esm.find_map_marker_by_id(CLINIC_MARKER).is_some());
    assert!(esm.find_map_marker_by_id(BOULDER_MARKER).is_some());
    assert!(esm.merchant_containers.contains_key(&USANAGI));
    assert_eq!(esm.persistent_actors[&USANAGI].base_id, USANAGI_BASE);
    assert!(esm.persistent_actors.contains_key(&CATO));
    assert!(esm.door_portals.iter().any(|p| p.door_ref_id == CLINIC_EXT_DOOR));
    assert!(esm.door_portals.iter().any(|p| p.door_ref_id == CLINIC_INT_EXIT));
    assert!(esm.door_portals.iter().any(|p| p.door_ref_id == ODECK_INNER_DBL));
    assert!(esm.door_portals.iter().any(|p| p.door_ref_id == ODECK_OUTER_DBL));
    for id in [COMA_MSG, SURGERY_OK_MSG, GUN_CONSOLE_MSG, GUN_CONTROLS_MSG, GUN_SUCCESS_MSG] {
        assert!(esm.messages.contains_key(&id), "Missing Legion MESG {id:08X}");
    }
    assert!(super::super::variable(esm, VMQ03B, "bAAGunActive").is_ok());
}
