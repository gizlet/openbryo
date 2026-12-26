//! Pre-battle armory & medical restock at already-discovered wasteland locations
//! before committing to Hoover Dam. Uses only fast-travel, walking, unowned
//! unlocked containers, and standard merchant bartering.
use super::{active, dist, target, Goal, Vec3, View};
use openbryo_formats::esm::QuestRecord;

pub(super) const NELLIS_MARKER: u32 = 0x000c_defa;
pub(super) const NELLIS_HANGARS_MARKER: u32 = 0x0015_da0a;
pub(super) const NOVAC_MARKER: u32 = 0x0009_289b;
pub(super) const GOODSPRINGS_MARKER: u32 = 0x000c_df51;

const BARRACKS02_CELL: u32 = 0x0010_2197;
const BARRACKS02_EXT_DOOR: u32 = 0x0010_4a3d;
const BARRACKS02_INT_EXIT: u32 = 0x0010_4a30;
// Unowned, unlocked Gun Cabinets (Combat Armor + Missiles + Frag Grenades),
// Boomer Footlockers, and Drug/First Aid Kits inside NellisBarracks02.
const BARRACKS02_CONTAINERS: &[u32] = &[
    0x0010_57a2,
    0x0010_57b4,
    0x0010_7382,
    0x0010_8460,
    0x0010_7383,
    0x0010_8461,
    0x0010_21c5,
];

pub(super) const ADA_STRAUS: u32 = 0x000c_e94e;
pub(super) const ADA_STRAUS_BASE: u32 = 0x000c_e88c;
pub(super) const DOC_MITCHELL: u32 = 0x0010_4c0f;
pub(super) const DOC_MITCHELL_BASE: u32 = 0x0010_4c0c;
const DOC_HOUSE: u32 = 0x0010_3df9;
const DOC_HOUSE_EXIT: u32 = 0x0010_3e61;
const DOC_HOUSE_KITS: &[u32] = &[0x0010_62c3, 0x0010_62c5, 0x0010_62c6, 0x0010_62c2];

pub(super) const MED_X: u32 = 0x0005_0f8f;
pub(super) const BUFFOUT: u32 = 0x0001_5163;

fn target_stimpaks(q: &QuestRecord) -> u32 {
    if q.edid == "VMQ02" { 34 } else { 28 }
}

#[derive(Default)]
pub(super) struct Restock {
    visited_barracks: bool,
    visited_ada: bool,
    visited_mitchell: bool,
    visited_usanagi: bool,
    done: bool,
}

fn stimpak_count(v: &View<'_>) -> u32 {
    v.rpg
        .inventory
        .iter()
        .filter(|i| openbryo_world::rpg::is_engine_stimpak(v.esm, i.form_id))
        .map(|i| i.count)
        .sum()
}

fn pre_battle_return(v: &View<'_>, q: &QuestRecord, idx: i32) -> bool {
    (matches!(
        (q.edid.as_str(), idx),
        ("VMQHouse7", 78) | ("VMQYesMan03", 90) | ("VMQ05", 65)
    ) || (q.edid == "VMQ02" && matches!(idx, 100 | 110) && v.quest_done("VMQ03b")))
        && active(v, q.form_id, idx)
}

fn next_unlooted(v: &View<'_>, ids: &[u32]) -> Option<u32> {
    let w = v.world?;
    ids.iter().copied().find(|&kit| {
        w.scene
            .containers
            .iter()
            .any(|c| c.form_id == kit && c.lock.is_none())
            && !v
                .rpg
                .container_contents
                .get(&kit)
                .is_some_and(Vec::is_empty)
    })
}

impl Restock {
    pub(super) fn bartering(&self, speaker_ref_id: u32) -> bool {
        !self.done
            && ((speaker_ref_id == ADA_STRAUS && !self.visited_ada)
                || (speaker_ref_id == DOC_MITCHELL && !self.visited_mitchell)
                || (speaker_ref_id == super::caesar::USANAGI && !self.visited_usanagi))
    }

    pub(super) fn is_doctor_base(&self, base_id: u32) -> bool {
        !self.done
            && (matches!(base_id, ADA_STRAUS_BASE | DOC_MITCHELL_BASE)
                || (base_id == super::caesar::USANAGI_BASE && !self.visited_usanagi))
    }

    pub(super) fn finish_speaker(&mut self, speaker_ref_id: u32) {
        if speaker_ref_id == ADA_STRAUS {
            self.visited_ada = true;
        } else if speaker_ref_id == DOC_MITCHELL {
            self.visited_mitchell = true;
        } else if speaker_ref_id == super::caesar::USANAGI {
            self.visited_usanagi = true;
        }
    }

    pub(super) fn finish_base(&mut self, base_id: u32) {
        if base_id == ADA_STRAUS_BASE {
            self.visited_ada = true;
        } else if base_id == DOC_MITCHELL_BASE {
            self.visited_mitchell = true;
        } else if base_id == super::caesar::USANAGI_BASE {
            self.visited_usanagi = true;
        }
    }

    fn can_visit_usanagi(&self, v: &View<'_>) -> bool {
        !self.visited_usanagi
            && v.rpg
                .discovered_map_markers
                .contains(&super::caesar::CLINIC_MARKER)
    }

    pub(super) fn is_active(&self, v: &View<'_>, q: &QuestRecord, idx: i32) -> bool {
        if self.done || !pre_battle_return(v, q, idx) {
            return false;
        }
        v.world.is_some_and(|w| {
            matches!(
                w.scene.cell_form_id,
                Some(BARRACKS02_CELL | DOC_HOUSE) | Some(super::caesar::CLINIC_CELL)
            ) || (!w.scene.is_interior
                && w.world_edid == "WastelandNV"
                && (!self.visited_barracks
                    || (stimpak_count(v) < target_stimpaks(q)
                        && (!self.visited_ada
                            || !self.visited_mitchell
                            || self.can_visit_usanagi(v)))))
        })
    }

    pub(super) fn travelling(&self, v: &View<'_>, q: &QuestRecord, idx: i32) -> bool {
        self.is_active(v, q, idx)
            && v.world
                .is_some_and(|w| !w.scene.is_interior && w.world_edid == "WastelandNV")
    }

    pub(super) fn fast_travel_marker(&self, v: &View<'_>, q: &QuestRecord, idx: i32) -> Option<u32> {
        if self.done || !pre_battle_return(v, q, idx) {
            return None;
        }
        let w = v.world?;
        if w.scene.is_interior || w.world_edid != "WastelandNV" {
            return None;
        }
        let (marker, threshold) = if !self.visited_barracks {
            let m = if v.rpg.discovered_map_markers.contains(&NELLIS_HANGARS_MARKER) {
                NELLIS_HANGARS_MARKER
            } else {
                NELLIS_MARKER
            };
            (m, 18_000.0)
        } else if !self.visited_ada && stimpak_count(v) < target_stimpaks(q) {
            (NOVAC_MARKER, 4_500.0)
        } else if !self.visited_mitchell && stimpak_count(v) < target_stimpaks(q) {
            (GOODSPRINGS_MARKER, 4_500.0)
        } else if self.can_visit_usanagi(v) && stimpak_count(v) < target_stimpaks(q) {
            (super::caesar::CLINIC_MARKER, 2_500.0)
        } else {
            return None;
        };
        let pos = v
            .esm
            .find_map_marker_by_id(marker)
            .map(|m| Vec3::from_array(m.pos))?;
        (dist(w.player.foot_pos, pos) > threshold).then_some(marker)
    }

    pub(super) fn goal(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        idx: i32,
    ) -> Result<Option<(u32, Goal)>, String> {
        if self.done || !pre_battle_return(v, q, idx) {
            return Ok(None);
        }
        let Some(w) = v.world else { return Ok(None) };
        let in_barracks = w.scene.cell_form_id == Some(BARRACKS02_CELL);
        let in_doc_house = w.scene.cell_form_id == Some(DOC_HOUSE);
        let in_clinic = w.scene.cell_form_id == Some(super::caesar::CLINIC_CELL);
        if w.scene.is_interior && !in_barracks && !in_doc_house && !in_clinic {
            return Ok(None);
        }
        if !w.scene.is_interior && w.world_edid != "WastelandNV" {
            return Ok(None);
        }

        // Step 0: Pick up fresh Combat Armor, Drug/First Aid Kits, and surplus
        // armory ordnance from NellisBarracks02.
        if in_barracks {
            if let Some(kit) = next_unlooted(v, BARRACKS02_CONTAINERS) {
                if let Some((g, _)) = target(v, kit, false, false) {
                    return Ok(Some((kit, g)));
                }
            }
            self.visited_barracks = true;
            if let Some((g, _)) = target(v, BARRACKS02_INT_EXIT, false, false) {
                return Ok(Some((BARRACKS02_INT_EXIT, g)));
            }
        }
        if !self.visited_barracks && !in_doc_house && !in_clinic {
            if let Some((g, _)) = target(v, BARRACKS02_EXT_DOOR, false, false) {
                return Ok(Some((BARRACKS02_EXT_DOOR, g)));
            }
            self.visited_barracks = true;
        }

        // Step 1: Trade surplus ordnance/armor for Super Stimpaks & chems with Ada Straus.
        let stims = stimpak_count(v);
        let goal_stims = target_stimpaks(q);
        if !self.visited_ada && !in_doc_house && !in_clinic && stims < goal_stims {
            if let Some((g, _)) = target(v, ADA_STRAUS, false, false) {
                return Ok(Some((ADA_STRAUS, g)));
            }
            self.visited_ada = true;
        }

        // Step 2: Loot Doc Mitchell's First Aid Kits & Sunset Sarsaparilla Crate and trade.
        if !self.visited_mitchell && !in_clinic && stims < goal_stims {
            if in_doc_house {
                if let Some(kit) = next_unlooted(v, DOC_HOUSE_KITS) {
                    if let Some((g, _)) = target(v, kit, false, false) {
                        return Ok(Some((kit, g)));
                    }
                }
            }
            if let Some((g, _)) = target(v, DOC_MITCHELL, false, false) {
                return Ok(Some((DOC_MITCHELL, g)));
            }
            self.visited_mitchell = true;
        }
        if in_doc_house {
            if let Some((g, _)) = target(v, DOC_HOUSE_EXIT, false, false) {
                return Ok(Some((DOC_HOUSE_EXIT, g)));
            }
        }

        // Step 3: If still below target Stimpaks and the New Vegas Medical Clinic
        // was already discovered earlier in the run, trade remaining surplus with Usanagi.
        if self.can_visit_usanagi(v) && stims < goal_stims {
            if in_clinic {
                if let Some((g, _)) = target(v, super::caesar::USANAGI, false, false) {
                    return Ok(Some((super::caesar::USANAGI, g)));
                }
                self.visited_usanagi = true;
            } else if let Some((g, _)) = target(v, super::caesar::CLINIC_EXT_DOOR, false, false) {
                return Ok(Some((super::caesar::CLINIC_EXT_DOOR, g)));
            } else {
                self.visited_usanagi = true;
            }
        }
        if in_clinic {
            if let Some((g, _)) = target(v, super::caesar::CLINIC_INT_EXIT, false, false) {
                return Ok(Some((super::caesar::CLINIC_INT_EXIT, g)));
            }
        }

        self.done = true;
        println!(
            "[route] pre-battle restock complete stimpaks={} caps={} dt={:.1}",
            stims,
            v.rpg.caps,
            v.rpg.player_dt(v.esm)
        );
        Ok(None)
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    assert!(esm.find_map_marker_by_id(NELLIS_MARKER).is_some());
    assert!(esm.find_map_marker_by_id(NOVAC_MARKER).is_some());
    assert!(esm.find_map_marker_by_id(GOODSPRINGS_MARKER).is_some());
    assert!(esm.merchant_containers.contains_key(&ADA_STRAUS));
    assert!(esm.merchant_containers.contains_key(&DOC_MITCHELL));
    assert!(esm.door_portals.iter().any(|p| p.door_ref_id == BARRACKS02_EXT_DOOR));
    assert!(esm.door_portals.iter().any(|p| p.door_ref_id == BARRACKS02_INT_EXIT));
    assert_eq!(esm.persistent_actors[&ADA_STRAUS].base_id, ADA_STRAUS_BASE);
    assert_eq!(
        esm.persistent_actors[&DOC_MITCHELL].base_id,
        DOC_MITCHELL_BASE
    );
}
