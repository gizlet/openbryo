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
    let p = &w.player;
    if let Some(q) = v
        .esm
        .find_quest_by_edid("VCG02")
        .filter(|_| !v.quest_done("VCG02"))
    {
        let done = |i| v.rpg.completed_objectives.contains(&(q.form_id, i));
        let active = |i| v.rpg.displayed_objectives.contains(&(q.form_id, i)) && !done(i);
        let actor = |index| {
            let ids = &q.objectives.iter().find(|o| o.index == index)?.target_refs;
            s.actors
                .iter()
                .enumerate()
                .position(|(i, a)| ids.contains(&a.form_id) && w.runtimes[i].is_alive_active())
        };
        // Meet the guide outside. An actor still walking to the exit can also
        // be the compass target, so choose an unlocked door to the same world.
        if active(5) {
            if s.is_interior {
                return exterior(v);
            }
            if let Some(i) = actor(5) {
                return Some(Goal::Reach(w.runtimes[i].pos));
            }
        }
        // This objective has no QSTA. The player sees enabled shooting targets.
        if active(10) {
            return s
                .target_bottles
                .iter()
                .filter(|b| {
                    !v.rpg.destroyed_refs.contains(&b.form_id)
                        && v.rpg.is_ref_enabled(v.esm, b.form_id)
                })
                .min_by(|a, b| dist(p.foot_pos, a.pos).total_cmp(&dist(p.foot_pos, b.pos)))
                .map(|b| Goal::Shoot(b.aabb.center()));
        }
        if done(10) && !v.rpg.displayed_objectives.contains(&(q.form_id, 20)) {
            return actor(5).map(Goal::Actor);
        }
        if active(20) {
            return actor(20).map(Goal::Follow);
        }
        if done(20) && !v.rpg.displayed_objectives.contains(&(q.form_id, 30)) {
            // The guide asks the player to crouch before approaching the well.
            return actor(20).map(Goal::Follow);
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
