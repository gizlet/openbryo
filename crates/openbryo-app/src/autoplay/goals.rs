use super::{
    nav::{dist, Goal},
    View,
};
use crate::{DoorCellTarget, WaypointTargetKind};
use openbryo_formats::esm::{PACK_TYPE_ACCOMPANY, PACK_TYPE_ESCORT, PACK_TYPE_FOLLOW};

fn exterior(v: &View<'_>) -> Option<Goal> {
    let w = v.world?;
    let f = w.player.foot_pos;
    w.scene
        .doors
        .iter()
        .enumerate()
        .filter(|(_, d)| {
            matches!(d.dest_target, Some(DoorCellTarget::Exterior { .. }))
                && v.rpg.is_ref_enabled(v.esm, d.form_id)
                && v.rpg.effective_lock(d.form_id, d.lock).is_none()
        })
        .min_by(|(_, a), (_, b)| dist(f, a.pos).total_cmp(&dist(f, b.pos)))
        .map(|(i, _)| Goal::Door(i))
}

pub(super) fn objective(v: &View<'_>) -> Option<Goal> {
    let w = v.world?;
    let s = &w.scene;
    if s.is_interior
        && (10..=20).contains(&v.stage("VCG02"))
        && !v.quest_done("VCG02")
        && w.current_cell.to_ascii_lowercase().contains("saloon")
    {
        if let Some(goal) = exterior(v) {
            return Some(goal);
        }
    }
    let p = &w.player;
    if !s.is_interior && v.stage("VCG02") == 20 {
        // The patrol trigger is wider than talk range. Wait for its real
        // script to show the bottle objective before taking aim.
        let id = v.esm.find_quest_by_edid("VCG02")?.form_id;
        if !v.rpg.displayed_objectives.contains(&(id, 10)) {
            let i = s
                .actors
                .iter()
                .position(|a| a.edid.eq_ignore_ascii_case("GSSunnySmiles"))?;
            return Some(Goal::Reach(w.runtimes[i].pos));
        }
        let broken = s
            .target_bottles
            .iter()
            .filter(|b| v.rpg.destroyed_refs.contains(&b.form_id))
            .count();
        if broken >= 3 || v.rpg.completed_objectives.contains(&(id, 10)) {
            let i = s
                .actors
                .iter()
                .position(|a| a.edid.eq_ignore_ascii_case("GSSunnySmiles"))?;
            return Some(Goal::Actor(i));
        }
        if let Some(b) = s
            .target_bottles
            .iter()
            .filter(|b| {
                !v.rpg.destroyed_refs.contains(&b.form_id) && v.rpg.is_ref_enabled(v.esm, b.form_id)
            })
            .min_by(|a, b| dist(p.foot_pos, a.pos).total_cmp(&dist(p.foot_pos, b.pos)))
        {
            return Some(Goal::Shoot(b.aabb.center()));
        }
    }
    if let Some(q) = v.esm.find_quest_by_edid("VCG02") {
        let active = |i| {
            v.rpg.displayed_objectives.contains(&(q.form_id, i))
                && !v.rpg.completed_objectives.contains(&(q.form_id, i))
        };
        if active(20) {
            let ids = &q.objectives.iter().find(|o| o.index == 20)?.target_refs;
            if let Some(i) = s.actors.iter().position(|a| ids.contains(&a.form_id)) {
                return Some(Goal::Follow(i));
            }
        }
    }
    let wp = v
        .rpg
        .resolve_quest_waypoint(v.esm, p.foot_pos, p.yaw_deg, s, &w.runtimes);
    let pos = wp.world_pos?;
    match wp.target_kind {
        WaypointTargetKind::Actor => {
            let i = w
                .runtimes
                .iter()
                .position(|a| a.is_alive_active() && dist(a.pos, pos) < 1.0)?;
            if w.runtimes[i].hostile {
                return Some(Goal::Shoot(w.runtimes[i].world_aabb.center()));
            }
            if w.radiant.actor_snapshot(i).is_some_and(|a| {
                matches!(
                    a.active_pack_type,
                    PACK_TYPE_ESCORT | PACK_TYPE_FOLLOW | PACK_TYPE_ACCOMPANY
                )
            }) {
                return Some(Goal::Follow(i));
            }
            Some(Goal::Actor(i))
        }
        WaypointTargetKind::Door => Some(
            s.doors
                .iter()
                .position(|d| dist(d.aabb.center(), pos) < 1.0)
                .map(Goal::Door)
                .unwrap_or(Goal::Reach(pos)),
        ),
        WaypointTargetKind::Location => Some(
            s.activators
                .iter()
                .position(|a| dist(a.pos, pos) < 1.0)
                .map(Goal::Activator)
                .or_else(|| {
                    s.furniture
                        .iter()
                        .position(|f| dist(f.pos, pos) < 1.0)
                        .map(Goal::Furniture)
                })
                .unwrap_or(Goal::Reach(pos)),
        ),
        WaypointTargetKind::None => None,
    }
}
