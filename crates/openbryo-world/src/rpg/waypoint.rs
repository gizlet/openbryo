//! A compass point must use the player's coordinate system. A portal target is
//! the source door of the first usable XTEL hop, never the far-side landing.

use super::{ActorRuntime, RpgState, WaypointTargetKind as Kind};
use crate::portal::{CellPortalGraph, PortalNode};
use crate::scene::Scene;
use openbryo_formats::esm::{DoorOwner, EsmIndex};
use openbryo_formats::math::Vec3;
use std::collections::{HashSet, VecDeque};

struct Destination {
    node: PortalNode,
    pos: Option<Vec3>,
}

struct Exit {
    id: u32,
    paired: u32,
    next: PortalNode,
    source: Vec3,
    arrival: Vec3,
}

fn finite(p: Vec3) -> bool {
    p.to_array().iter().all(|x| x.is_finite())
}

struct Compass<'a> {
    state: &'a RpgState,
    esm: &'a EsmIndex,
    scene: Option<&'a Scene>,
    graph: Option<&'a CellPortalGraph>,
    player: Option<Vec3>,
}

impl Compass<'_> {
    fn destination(&self, id: u32) -> Option<Destination> {
        let esm = self.esm;
        if let Some(actor) = self.state.world_actors.get(id) {
            // Never silently replace a moved actor's unresolved placement with
            // its original home or mix a moved position with the old owner.
            let node = PortalNode::from_cell_id(esm, actor.cell_id)
                .or_else(|| {
                    (!actor.cell_name.is_empty())
                        .then(|| esm.find_interior_cell(&actor.cell_name))
                        .flatten()
                        .map(|c| PortalNode::InteriorCell(c.form_id))
                })
                .or_else(|| {
                    (!actor.world_edid.is_empty())
                        .then(|| esm.find_world(&actor.world_edid))
                        .flatten()
                        .map(|w| PortalNode::Worldspace(w.form_id))
                })?;
            return Some(Destination {
                node,
                pos: Some(Vec3::from_array(actor.pos)).filter(|p| finite(*p)),
            });
        }
        if let Some(actor) = esm.persistent_actors.get(&id) {
            return Some(Destination {
                node: PortalNode::from_owner(esm, actor.home_owner)?,
                pos: Some(Vec3::from_array(actor.home_pos)).filter(|p| finite(*p)),
            });
        }
        if let Some(marker) = esm.find_map_marker_by_id(id) {
            let world = esm.find_world_by_id(marker.world_id).or_else(|| {
                (!marker.world_edid.is_empty())
                    .then(|| esm.find_world(&marker.world_edid))
                    .flatten()
            })?;
            return Some(Destination {
                node: PortalNode::Worldspace(world.form_id),
                pos: Some(Vec3::from_array(marker.pos)).filter(|p| finite(*p)),
            });
        }
        Some(Destination {
            node: PortalNode::from_owner(esm, *esm.door_owners.get(&id)?)?,
            pos: esm
                .persistent_positions
                .get(&id)
                .copied()
                .map(Vec3::from_array)
                .filter(|p| finite(*p)),
        })
    }

    fn usable(&self, source: u32, destination: u32) -> bool {
        let valid = |id| {
            id != 0
                && self.state.is_ref_enabled(self.esm, id)
                && !self.state.destroyed_refs.contains(&id)
                && !self.state.disabled_path_links.contains(&id)
        };
        if !valid(source) || !valid(destination) {
            return false;
        }
        let lock = self
            .scene
            .and_then(|scene| scene.doors.iter().find(|d| d.form_id == source))
            .and_then(|d| d.lock);
        self.state.effective_lock(source, lock).is_none_or(|l| {
            l.key_form_id
                .is_some_and(|key| self.state.item_count(key) > 0)
        })
    }

    fn door_position(&self, id: u32, source: Vec3) -> Vec3 {
        self.scene
            .and_then(|scene| scene.doors.iter().find(|d| d.form_id == id))
            .map(|d| d.aabb.center())
            .filter(|&p| finite(p))
            .unwrap_or(source)
    }

    // Live callers always pass the cached graph. Other callers can still walk
    // the original XTEL records without constructing a second adjacency map.
    fn exits(&self, from: PortalNode) -> impl Iterator<Item = Exit> + '_ {
        let links = self.graph.map_or(&[][..], |g| g.outgoing(from));
        let rows = if self.graph.is_some() {
            &[][..]
        } else {
            self.esm.door_portals.as_slice()
        };
        links
            .iter()
            .map(|hop| Exit {
                id: hop.door_ref_id,
                paired: hop.dest_door_ref_id,
                next: hop.to_node,
                source: hop.door_pos,
                arrival: hop.dest_pos,
            })
            .chain(rows.iter().filter_map(move |row| {
                if PortalNode::from_owner(self.esm, row.source_owner)? != from {
                    return None;
                }
                let owner = *self.esm.door_owners.get(&row.dest_door_ref_id)?;
                Some(Exit {
                    id: row.door_ref_id,
                    paired: row.dest_door_ref_id,
                    next: PortalNode::from_owner(self.esm, owner)?,
                    source: Vec3::from_array(row.source_pos),
                    arrival: Vec3::from_array(row.dest_pos),
                })
            }))
    }

    fn first_door(&self, from: PortalNode, dest: &Destination) -> Option<Vec3> {
        let distance = |p: Vec3| {
            self.player
                .map_or(0., |from| (p.x - from.x).hypot(p.y - from.y))
        };
        // Usually there is a direct connection. Score both sides in their own
        // coordinate systems. Avoid a graph search or lock checks for unrelated doors.
        let direct = self
            .exits(from)
            .filter(|e| e.next == dest.node && finite(e.source) && self.usable(e.id, e.paired))
            .map(|e| {
                let point = self.door_position(e.id, e.source);
                let remaining = dest
                    .pos
                    .filter(|_| finite(e.arrival))
                    .map_or(0., |p| (p.x - e.arrival.x).hypot(p.y - e.arrival.y));
                (distance(point) + remaining, point)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, point)) = direct {
            return Some(point);
        }

        // Breadth first with the nearest viable first door as a tiebreaker.
        // A disabled later link must not validate an unrelated first exit.
        let mut starts: Vec<_> = self
            .exits(from)
            .filter(|e| {
                e.next != from
                    && e.next != dest.node
                    && finite(e.source)
                    && self.usable(e.id, e.paired)
            })
            .map(|e| (e.next, self.door_position(e.id, e.source)))
            .collect();
        starts.sort_by(|a, b| distance(a.1).total_cmp(&distance(b.1)));
        let mut seen = HashSet::from([from]);
        let mut queue: VecDeque<_> = starts
            .into_iter()
            .filter(|(node, _)| seen.insert(*node))
            .collect();
        while let Some((node, first)) = queue.pop_front() {
            for exit in self.exits(node) {
                if seen.contains(&exit.next)
                    || !finite(exit.source)
                    || !self.usable(exit.id, exit.paired)
                {
                    continue;
                }
                if exit.next == dest.node {
                    return Some(first);
                }
                seen.insert(exit.next);
                queue.push_back((exit.next, first));
            }
        }
        None
    }
}

impl RpgState {
    pub(super) fn tracked_waypoint_refs(&self, esm: &EsmIndex, cell: Option<u32>) -> Vec<u32> {
        let Some(qid) = self.effective_tracked_quest_id(esm) else {
            return Vec::new();
        };
        let Some(quest) = esm.quests.get(&qid) else {
            return Vec::new();
        };
        let active = quest
            .objectives
            .iter()
            .filter(|o| {
                self.displayed_objectives.contains(&(qid, o.index))
                    && !self.completed_objectives.contains(&(qid, o.index))
            })
            .max_by_key(|o| o.index);
        let Some(obj) = active else { return Vec::new() };
        let mut refs = self.eligible_quest_targets(esm, obj, cell);
        refs.retain(|&id| {
            self.is_ref_enabled(esm, id)
                && !self.dead_actors.contains(&id)
                && !self.destroyed_refs.contains(&id)
                && !self.picked_up_refs.contains(&id)
                && !self.world_actors.get(id).is_some_and(|a| a.is_dead)
        });
        refs
    }

    /// Headless map callers have no live scene. Resolve the same objective using
    /// only indexed destinations and the player's known exterior worldspace.
    pub(crate) fn map_quest_point(
        &self,
        esm: &EsmIndex,
        world: u32,
        player: Option<Vec3>,
    ) -> Option<Vec3> {
        let context = Compass {
            state: self,
            esm,
            scene: None,
            graph: None,
            player,
        };
        let from = PortalNode::Worldspace(world);
        self.tracked_waypoint_refs(esm, None)
            .into_iter()
            .find_map(|id| {
                let dest = context.destination(id)?;
                if from == dest.node {
                    dest.pos
                } else {
                    context.first_door(from, &dest)
                }
            })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn compass_point(
        &self,
        esm: &EsmIndex,
        scene: &Scene,
        runtimes: &[ActorRuntime],
        player: Vec3,
        world_edid: &str,
        graph: Option<&CellPortalGraph>,
        refs: &[u32],
    ) -> Option<(Vec3, Kind)> {
        let here = if scene.is_interior {
            PortalNode::from_scene(scene, esm)
        } else if !world_edid.is_empty() {
            esm.find_world(world_edid)
                .map(|w| PortalNode::Worldspace(w.form_id))
        } else {
            // A missing exterior cell cannot establish a default worldspace.
            scene
                .cell_form_id
                .and_then(|id| esm.world_for_cell_id(id))
                .map(|w| PortalNode::Worldspace(w.form_id))
        };
        let compass = Compass {
            state: self,
            esm,
            scene: Some(scene),
            graph,
            player: Some(player),
        };
        let mut local: Option<(f32, Vec3, Kind)> = None;
        let mut offscreen = Vec::new();
        for &id in refs {
            let moved = self.world_actors.get(id);
            let actor = scene.actors.iter().position(|a| a.form_id == id);
            let found = if let Some(i) = actor {
                runtimes
                    .get(i)
                    .filter(|rt| rt.is_alive_active())
                    .filter(|_| {
                        moved.is_none()
                            || self.world_actors.actor_presence_in_scene(id, scene, esm)
                                == Some(true)
                    })
                    .map(|rt| (rt.pos, Kind::Actor))
            } else if moved.is_some() {
                None
            } else if let Some(door) = scene.doors.iter().find(|d| d.form_id == id) {
                Some((compass.door_position(id, door.pos), Kind::Door))
            } else {
                scene
                    .activators
                    .iter()
                    .find(|a| a.form_id == id)
                    .map(|a| a.pos)
                    .or_else(|| {
                        scene
                            .furniture
                            .iter()
                            .find(|f| f.form_id == id)
                            .map(|f| f.pos)
                    })
                    .or_else(|| {
                        scene
                            .markers
                            .iter()
                            .find(|m| m.form_id == id)
                            .map(|m| m.pos)
                    })
                    .or_else(|| {
                        scene
                            .terminals
                            .iter()
                            .find(|t| t.form_id == id)
                            .map(|t| t.pos)
                    })
                    .or_else(|| {
                        scene
                            .containers
                            .iter()
                            .find(|c| c.form_id == id)
                            .map(|c| c.pos)
                    })
                    .or_else(|| {
                        scene
                            .world_items
                            .iter()
                            .find(|it| it.form_id == id)
                            .map(|it| it.pos)
                    })
                    .map(|p| (p, Kind::Location))
            };
            if let Some((p, kind)) = found.filter(|(p, _)| finite(*p)) {
                let d = p.sub(player).length_sq();
                if local.is_none_or(|(prev, _, _)| d < prev) {
                    local = Some((d, p, kind));
                }
            } else if actor.is_none() || moved.is_some() {
                offscreen.push(id);
            }
        }
        if let Some((_, p, kind)) = local {
            return Some((p, kind));
        }
        for id in offscreen {
            if let (Some(from), Some(target)) = (here, compass.destination(id)) {
                if from == target.node {
                    if let Some(p) = target.pos {
                        return Some((p, Kind::Location));
                    }
                } else if let Some(p) = compass.first_door(from, &target) {
                    return Some((p, Kind::Door));
                }
            } else if self.world_actors.get(id).is_none() && graph.is_none() {
                // Minimal legacy indexes may lack CELL tables but still identify
                // a loaded door's exact destination by matching owner index.
                if let Some(owner @ DoorOwner::Interior { .. }) = esm.door_owners.get(&id) {
                    if let Some(d) = scene.doors.iter().find(|d| {
                        esm.door_owners.get(&d.dest_door_ref_id) == Some(owner)
                            && compass.usable(d.form_id, d.dest_door_ref_id)
                    }) {
                        return Some((compass.door_position(d.form_id, d.pos), Kind::Door));
                    }
                }
            }
        }
        None
    }
}
