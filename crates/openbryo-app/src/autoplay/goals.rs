use super::{
    nav::{dist, Goal},
    View,
};
use crate::WaypointTargetKind;
use openbryo_formats::esm::{PACK_TYPE_ACCOMPANY, PACK_TYPE_ESCORT, PACK_TYPE_FOLLOW};

pub(super) fn objective(v: &View<'_>) -> Option<Goal> {
    let w = v.world?;
    let s = &w.scene;
    let p = &w.player;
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
