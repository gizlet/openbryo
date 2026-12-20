//! Pacer controls admission to the stage. Ask him to open the door, then
//! approach the King about a diplomatic solution.
use super::{active, target, Goal, View};
use openbryo_formats::esm::{QuestObjective, QuestRecord};

const KING: u32 = 0x0010_d8e0;
const PACER: u32 = 0x0010_e0ce;
const STAGE_DOOR: u32 = 0x0011_14bc;
const HSU: u32 = 0x000e_ea78;
pub(super) const CAMP_GATE: u32 = 0x0012_87f5;
const CAMP_EXIT: u32 = 0x0012_87f8;
const TERMINAL: u32 = 0x0012_7eb8;
const TERMINAL_EXIT: u32 = 0x000f_e977;
pub(super) const ADMISSION: u32 = 50;

// Keep a record of changing targets after Pacer leaves the Kings. Include
// the singer, NCR captain, two nearby Kings and Rex alongside both speakers.
const PARTICIPANTS: [u32; 7] = [
    KING, PACER, 0x1558d0, 0x1207aa, 0x11849a, 0x11a4da, 0x10d8df,
];

#[derive(Clone, Copy, PartialEq)]
struct Combatant {
    hp: i32,
    target: Option<u32>,
    killer: Option<u32>,
}

// Quest 10 stays visible alongside its later diplomatic objectives. Observe
// the actual assignment, door state and package dialogue on play and replay.
#[derive(PartialEq)]
pub(super) struct Observation {
    assignment: Option<i32>,
    caps: u32,
    door: Option<(bool, bool)>,
    dialogue: Option<(u32, u32)>,
    argument: Option<(u32, u8)>,
    crossfire: [Option<Combatant>; PARTICIPANTS.len()],
}

impl super::Pilot {
    pub(in super::super) fn observe_kings(&mut self, v: &View<'_>, q: &QuestRecord, frame: u64) {
        let Some(w) = v.world else { return };
        let assignment = super::objective(v, q)
            .filter(|o| active(v, q.form_id, o.index))
            .map(|o| o.index);
        let door = w
            .scene
            .swing_doors
            .iter()
            .find(|d| d.refr_form_id == STAGE_DOOR)
            .map(|d| {
                (
                    v.rpg.effective_lock(STAGE_DOOR, d.lock).is_some(),
                    d.is_open,
                )
            });
        let dialogue = match v.overlay {
            crate::AppOverlay::Dialogue(d) => {
                d.current_info_id.map(|info| (d.speaker_ref_id, info))
            }
            _ => None,
        };
        let argument = w
            .director
            .current_scene_line
            .as_ref()
            .filter(|line| line.started && line.topic_id == 0x0015_63e9)
            .map(|line| (line.info_form_id, line.response_num));
        let crossfire = PARTICIPANTS.map(|who| {
            if door.is_none() || !matches!(assignment, Some(70 | 75 | 90)) {
                return None;
            }
            let rt = w.runtimes.iter().find(|rt| rt.form_id == who)?;
            Some(Combatant {
                hp: rt.hp.ceil() as i32,
                target: rt.combat_target,
                killer: v.rpg.actor_killers.get(&who).copied(),
            })
        });
        let sample = Observation {
            crossfire,
            assignment,
            caps: v.rpg.caps,
            door,
            dialogue,
            argument,
        };
        if self.kings.as_ref() != Some(&sample) {
            println!("[kings] f={frame} assignment={assignment:?} caps={} door(locked,open)={door:?} speaker/info={dialogue:X?} argument={argument:X?}",sample.caps);
            for (i, id) in PARTICIPANTS.into_iter().enumerate() {
                if self
                    .kings
                    .as_ref()
                    .is_some_and(|old| old.crossfire[i] == crossfire[i])
                {
                    continue;
                }
                if let Some(Combatant { hp, target, killer }) = crossfire[i] {
                    println!("[crossfire] f={frame} actor={id:08X} hp={hp} target={target:X?} killer={killer:X?}");
                }
            }
            self.kings = Some(sample);
        }
    }
}

// Pacer and his followers break with the Kings at the end of the argument.
// Firing through the King's supporters can turn them against the courier.
// Close on Pacer without firing, then take the front exit for the report.
pub(super) fn crossfire(v: &View<'_>, q: &QuestRecord) -> bool {
    q.edid == "VMS29"
        && v.rpg.completed_objectives.contains(&(q.form_id, 70))
        && (active(v, q.form_id, 75) || active(v, q.form_id, 90))
        && v.world.is_some_and(|w| {
            w.scene
                .swing_doors
                .iter()
                .any(|d| d.refr_form_id == STAGE_DOOR)
        })
}

fn needs_admission(v: &View<'_>) -> bool {
    v.world.is_some_and(|w| {
        w.scene.swing_doors.iter().any(|door| {
            door.refr_form_id == STAGE_DOOR
                && !door.is_open
                && v.rpg
                    .effective_lock(STAGE_DOOR, door.lock)
                    .is_some_and(|lock| lock.key_form_id.is_none_or(|id| v.rpg.item_count(id) == 0))
        })
    })
}

pub(super) fn goal(
    v: &View<'_>,
    q: &QuestRecord,
    o: Option<&QuestObjective>,
) -> Option<(u32, Goal)> {
    let o = o?;
    if q.edid != "VMS29" || !active(v, q.form_id, o.index) {
        return None;
    }
    let w = v.world?;
    let candidates = v.rpg.eligible_quest_targets(v.esm, o, w.scene.cell_form_id);
    let approach = |id| target(v, id, false, false).map(|(g, _)| (id, g));
    // The direct portal between the wasteland and the terminal is on the
    // elevated monorail platform. Enter through the courtyard at street level.
    if o.index == 51 && candidates.contains(&HSU) && !w.scene.is_interior {
        return match w.world_edid.as_str() {
            "WastelandNV" => approach(CAMP_GATE),
            "WastelandNVmini" => approach(TERMINAL),
            _ => None,
        };
    }
    if o.index == 70 && candidates.contains(&KING) {
        if w.scene.doors.iter().any(|d| d.form_id == TERMINAL_EXIT) {
            return approach(TERMINAL_EXIT);
        }
        if !w.scene.is_interior && w.world_edid == "WastelandNVmini" {
            return approach(CAMP_EXIT);
        }
    }
    if o.index == 75 && candidates.contains(&PACER) && crossfire(v, q) {
        let actor = w
            .runtimes
            .iter()
            .position(|rt| rt.form_id == PACER && rt.is_alive_active())?;
        return Some((PACER, Goal::Follow(actor)));
    }
    if o.index != 10 {
        return None;
    }
    if needs_admission(v) && candidates.contains(&PACER) {
        return approach(PACER);
    }
    if candidates.contains(&KING) {
        return approach(KING);
    }
    None
}

pub(super) fn priority(topic: &str) -> u8 {
    // Prefer asking the King for peace, then seeking Hsu's offer of supplies
    // if he declines. The linked answers include an ultimatum and a threat.
    match topic {
        "VFreeformFreesideFSPacerTopic001" => 16,
        "VFreeformFreesideVFSPacerTopic006" => 18,
        "VFreeformFreesideFSPacerTopic015" => 17,
        "VMS29VStreetDennisCrockerTopic000" => 12,
        "VMS29VStreetDennisCrockerTopic002"
        | "VMS29VStreetDennisCrockerTopic005"
        | "VMS29VStreetDennisCrockerTopic013"
        | "VMS29VStreetDennisCrockerTopic049"
        | "VMS29VStreetDennisCrockerTopic050"
        | "VFreeformFreesideVFSTheKingTopic076"
        | "VMS29VStreetDennisCrockerTopic031"
        | "VMS29VStreetDennisCrockerTopic035"
        | "VMS29VStreetDennisCrockerTopic038"
        | "VMS08ColonelHsuTopic028"
        | "VMS08ColonelHsuTopic029"
        | "VMS29VFSTheKingTopic004"
        | "VMS29VStreetDennisCrockerTopic042" => 15,
        "VMS29VStreetDennisCrockerTopic003" | "VMS29VFSTheKingTopic003" => 13,
        _ => 0,
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    let db = esm.dialogue();
    let quest = esm.find_quest_by_edid("VMS29").unwrap();
    for (index, actor) in [
        (10, KING),
        (10, PACER),
        (41, 0x116840),
        (51, HSU),
        (70, KING),
        (90, 0x116840),
    ] {
        assert!(quest
            .objectives
            .iter()
            .any(|o| o.index == index && o.target_refs.contains(&actor)));
    }
    for (entry, exit) in [(CAMP_GATE, CAMP_EXIT), (TERMINAL, TERMINAL_EXIT)] {
        for (from, to) in [(entry, exit), (exit, entry)] {
            assert!(esm
                .door_portals
                .iter()
                .any(|p| p.door_ref_id == from && p.dest_door_ref_id == to));
        }
    }
    let info = |id| db.infos.iter().find(|i| i.form_id == id).unwrap();
    for (opening, choice) in [
        (0x10ea70, 0x11147d),
        (0x11147d, 0x111471),
        (0x10ea71, 0x11d8b3),
        (0x1205af, 0x12058b),
        (0x12058b, 0x1205ab),
        (0x1205ab, 0x12058d),
        (0x12058d, 0x120f97),
        (0x120f97, 0x120f9a),
        (0x1205b1, 0x120592),
        (0x120592, 0x1205a5),
        (0x1205a5, 0x1205a9),
        (0x1563fb, 0x1563f5),
        (0x1563fa, 0x1563f8),
        (0x1205b4, 0x12059a),
    ] {
        let id = info(choice).dial_id;
        assert!(info(opening).linked_topics.contains(&id));
        assert!(priority(&db.topics[&id].edid) > 0);
    }
    let payment = info(0x111471);
    assert!(payment.conditions.iter().any(|c| c.func_id
        == openbryo_formats::esm::CTDA_GET_ITEM_COUNT
        && c.param1 == 0xf
        && c.cmp_op() == 3
        && c.comp_val == ADMISSION as f32));
    for reply in [payment, info(0x11d8b3)] {
        assert!(reply
            .result_scripts
            .iter()
            .chain(&reply.end_scripts)
            .any(|script| script.refs.contains(&STAGE_DOOR)
                && super::scda_calls_function(
                    &script.bytecode,
                    openbryo_world::script::FN_UNLOCK
                )));
    }
    assert!(info(0x1563f5).follow_up_infos.contains(&0x1563f6));
    assert!(info(0x12059a).follow_up_infos.contains(&0x1374a3));
    assert_eq!(priority(&db.topics[&info(0x1563f3).dial_id].edid), 0);
}
