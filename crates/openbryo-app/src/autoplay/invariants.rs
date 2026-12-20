//! These checks run after **every** completed frame, for both generated and
//! recorded input. Nothing here can repair the state being measured.
use super::{
    input::InputFrame,
    nav::{dist, Goal},
    View,
};
use crate::{AppOverlay, Vec3, CONTROLLER_BUTTON_A};
use std::collections::HashSet;

pub(super) fn available_topic(
    topic: Option<&openbryo_formats::esm::DialogueTopic>,
    linked: &[u32],
    known: &HashSet<u32>,
) -> bool {
    topic.is_some_and(|t| {
        t.is_top_level() || linked.contains(&t.form_id) || known.contains(&t.form_id)
    })
}

// A shared INFO retains its original DIAL for voice playback. The chosen
// topic must actually contain that same indexed record, including on replay.
pub(super) fn topic_member(esm: &crate::EsmIndex, topic: u32, idx: usize, id: Option<u32>) -> bool {
    let db = esm.dialogue();
    db.topic_infos
        .get(&topic)
        .is_some_and(|rows| rows.contains(&idx))
        && db
            .infos
            .get(idx)
            .is_some_and(|info| Some(info.form_id) == id)
}

// Check the pre-input menu in replay as well as generated play. Page turns,
// continuations, goodbyes and built-in merchant services have no player DIAL.
pub(super) fn check_answer(
    view: &View<'_>,
    previous: InputFrame,
    next: InputFrame,
) -> Result<(), String> {
    let AppOverlay::Dialogue(s) = view.overlay else {
        return Ok(());
    };
    if !next.held(CONTROLLER_BUTTON_A) || previous.held(CONTROLLER_BUTTON_A) || s.has_more_pages() {
        return Ok(());
    }
    if let Some(c) = s.choices.get(s.selected) {
        if !c.is_goodbye
            && !c.is_continue_followup
            && !c.is_barter_shortcut
            && !view.available_topic(s, c.dial_id)
        {
            return Err(format!(
                "Unlinked, unlearned dialogue topic {:08X} for {}",
                c.dial_id, s.speaker_edid
            ));
        }
        if let Some(idx) = c.info_idx {
            let ctx = s.condition_context(view.esm, view.rpg);
            let db = view.esm.dialogue();
            if !db.infos.get(idx).is_some_and(|info| {
                topic_member(view.esm, c.dial_id, idx, c.info_form_id)
                    && info.speaker_id.is_none_or(|base| base == s.speaker_base_id)
                    && !(info.is_say_once() && view.rpg.said_infos.contains(&info.form_id))
                    && info.conditions_pass(&ctx, view.esm)
            }) {
                return Err(format!(
                    "Ineligible dialogue reply {:08X?} in {:08X} for {}",
                    c.info_form_id, c.dial_id, s.speaker_edid
                ));
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Timer {
    current: f32,
    high: f32,
}

impl Timer {
    fn check(&mut self, active: bool, dt: f32, limit: f32, label: &str) -> Result<(), String> {
        self.current = if active { self.current + dt } else { 0.0 };
        self.high = self.high.max(self.current);
        if self.current > limit {
            Err(format!("{label} for {:.2}s", self.current))
        } else {
            Ok(())
        }
    }
}

// A jump must leave the floor. A ground snap that retains upward velocity
// can otherwise float over the entire map without starting the airborne timer.
fn rising_on_ground(walking: bool, grounded: bool, seated: bool, swimming: bool, vz: f32) -> bool {
    walking && grounded && !seated && !swimming && vz > 0.01
}

#[derive(Default)]
pub(super) struct Watch {
    opaque: Timer,
    locked: Timer,
    airborne: Timer,
    wakeup: Timer,
    sitting: Timer,
    seated_lock: Timer,
    idle: Timer,
    escort: Option<(u32, u16, Vec3, f32)>,
    objective: Option<(u16, usize, usize)>,
    dialogue: Option<(u32, Option<u32>, usize, usize)>,
    accepts: u32,
    turns: u32,
    stand_requests: u32,
    pub void_recoveries: u32,
}

impl Watch {
    pub(super) fn maxima(&self) -> String {
        format!(
            r#"{{"opaque_secs":{},"movement_locked_secs":{},"airborne_secs":{},"seated_secs":{},"void_recoveries":{}}}"#,
            self.opaque.high,
            self.locked.high,
            self.airborne.high,
            self.sitting.high,
            self.void_recoveries
        )
    }
    pub(super) fn check(&mut self, v: &View<'_>, pad: InputFrame, dt: f32) -> Result<(), String> {
        let Some(w) = v.world else { return Ok(()) };
        if matches!(v.overlay, AppOverlay::Death(_)) || v.rpg.hp <= 0.0 {
            return Err("Death".into());
        }
        let p = &w.player;
        let f = p.foot_pos;
        if ![f.x, f.y, f.z, p.vel.z, p.yaw_deg, p.pitch_deg]
            .iter()
            .all(|n| n.is_finite())
        {
            return Err("Non-finite player motion or view".into());
        }
        self.void_recoveries = self.void_recoveries.max(p.void_recoveries);
        if p.void_recoveries != 0 {
            return Err("Interior void recovery".into());
        }
        let col = &w.scene.collider;
        if rising_on_ground(p.walk_mode, p.grounded, p.is_seated, p.is_swimming, p.vel.z) {
            return Err(format!(
                "Grounded ascent in {} at {f:?} vz={} terrain={:?} normal={:?} water={:?} depth={}",
                w.current_cell,
                p.vel.z,
                col.terrain().sample(f.x, f.y),
                col.terrain().sample_normal(f.x, f.y),
                w.scene
                    .water_at(f.x, f.y)
                    .map(|water| (water.height, water.water_id)),
                p.submerged_depth
            ));
        }
        if w.scene.is_interior && col.min_z().is_some_and(|z| f.z < z - 64.0) {
            return Err("Below interior floor".into());
        }
        if !w.scene.is_interior
            && col
                .terrain()
                .sample(f.x, f.y)
                .is_some_and(|z| f.z < z - 256.0)
        {
            return Err("Below exterior terrain".into());
        }
        self.airborne.check(
            !p.is_seated && !p.grounded && !p.is_swimming,
            dt,
            3.0,
            "Airborne",
        )?;
        let d = &w.director;
        let mut seen = HashSet::new();
        for &id in &d.pending_force_greets {
            if !seen.insert(id) {
                return Err(format!("Duplicate ForceGreet {id:08X}"));
            }
        }
        let modal = !matches!(v.overlay, AppOverlay::None) || d.has_blocking_modal_prompt(v.esm);
        let busy = modal || d.active_subtitle().is_some() || !d.pending_force_greets.is_empty();
        self.opaque.check(
            !modal && d.imad_state.has_static_opaque_imad(v.esm),
            dt,
            12.0,
            "Opaque IMAD without prompt",
        )?;
        self.wakeup.check(v.wakeup, dt, 10.0, "Wake-up overlay")?;
        self.locked.check(
            d.player_controls.movement_disabled && !busy,
            dt,
            30.0,
            "Idle movement lock",
        )?;
        self.seated_lock.check(
            p.is_seated && d.player_controls.movement_disabled && !busy,
            dt,
            60.0,
            "Idle seated lock",
        )?;
        let objective = (
            v.stage("VCG01"),
            v.rpg.displayed_objectives.len(),
            v.rpg.completed_objectives.len(),
        );
        let same = self.objective == Some(objective);
        self.objective = Some(objective);
        self.sitting
            .check(p.is_seated && same, dt, 90.0, "Seated without progress")?;
        if !p.is_seated || !same {
            self.stand_requests = 0;
        } else if !modal && pad.held(CONTROLLER_BUTTON_A) {
            self.stand_requests += 1;
            if self.stand_requests >= 6 {
                return Err("Repeated blocked stand requests".into());
            }
        }
        if let AppOverlay::Dialogue(s) = v.overlay {
            let key = (
                s.speaker_ref_id,
                s.current_info_id,
                s.current_page,
                s.choices.len(),
            );
            if self.dialogue == Some(key) && pad.held(CONTROLLER_BUTTON_A) {
                self.accepts += 1;
                if self.accepts >= 6 || s.choices.is_empty() {
                    return Err(format!("Dialogue stuck {key:?}"));
                }
            } else if self.dialogue != Some(key) {
                self.accepts = 0;
            }
            if self.dialogue.is_some() && pad.held(CONTROLLER_BUTTON_A) {
                self.turns += 1;
            }
            if self.turns > 64 {
                return Err("Dialogue exceeded 64 recurrences".into());
            }
            self.dialogue = Some(key);
        } else {
            self.dialogue = None;
            self.turns = 0;
        }
        let goal = super::goals::objective(v);
        self.idle.check(
            goal.is_none()
                && !v.quest_done("VCG02")
                && !busy
                && !d.player_controls.movement_disabled
                && !p.is_seated
                && !v.wakeup
                && d.scene_queue.is_empty()
                && d.pending_chargen_hooks.is_empty()
                && d.pending_mesg_queue.is_empty(),
            dt,
            20.0,
            "No active objective, scene or prompt",
        )?;
        let escort = match goal {
            Some(Goal::Follow(i)) if !busy && dist(w.runtimes[i].pos, f) < 300.0 => {
                Some(&w.runtimes[i])
            }
            _ => None,
        };
        if let Some(rt) = escort {
            let stage = v
                .rpg
                .effective_tracked_quest_id(v.esm)
                .map_or(0, |id| v.rpg.quest_stage(id));
            let next = match self.escort {
                Some((id, st, old, time))
                    if id == rt.form_id && stage == st && dist(old, rt.pos) < 64.0 =>
                {
                    (id, st, old, time + dt)
                }
                _ => (rt.form_id, stage, rt.pos, 0.0),
            };
            if next.3 > 20.0 {
                return Err(format!("Escort {} stalled at {:?}", rt.form_id, rt.pos));
            }
            self.escort = Some(next);
        } else {
            self.escort = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_eligible_skill_reply_still_requires_access_to_its_topic() {
        let topic = openbryo_formats::esm::DialogueTopic {
            form_id: 42,
            edid: "Question".into(),
            full_name: String::new(),
            dialogue_type: 0,
            flags: 0,
        };
        let other = HashSet::from([41]);
        assert!(!available_topic(None, &[42], &other));
        assert!(!available_topic(Some(&topic), &[41], &other));
        assert!(available_topic(Some(&topic), &[42], &other));
        assert!(available_topic(Some(&topic), &[], &HashSet::from([42])));
        let top = openbryo_formats::esm::DialogueTopic { flags: 2, ..topic };
        assert!(available_topic(Some(&top), &[], &other));
    }

    #[test]
    fn watch_rejects_residual_grounded_jump_velocity() {
        assert!(rising_on_ground(true, true, false, false, 9.999998));
        assert!(!rising_on_ground(true, true, false, false, 0.0));
        assert!(!rising_on_ground(true, false, false, false, 310.0));
        assert!(!rising_on_ground(false, true, false, false, 10.0));
        assert!(!rising_on_ground(true, true, true, false, 10.0));
        assert!(!rising_on_ground(true, true, false, true, 10.0));
    }
    #[test]
    fn watchdog_counts_contiguous_ticks_and_retains_peak() {
        let mut t = Timer::default();
        t.check(true, 0.5, 1.0, "idle").unwrap();
        t.check(false, 0.5, 1.0, "idle").unwrap();
        assert_eq!(t.high, 0.5);
        for _ in 0..2 {
            t.check(true, 0.5, 1.0, "idle").unwrap();
        }
        assert!(t
            .check(true, 0.5, 1.0, "idle")
            .unwrap_err()
            .contains("idle"));
        assert_eq!(t.high, 1.5);
    }
}
