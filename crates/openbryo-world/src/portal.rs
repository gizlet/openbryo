//! Generic Cross-Cell NPC Portal Navigation (`CellPortalGraph`) & Persistent
//! `WorldActorRegistry` for zero-glue interior ↔ exterior door transitions,
//! time-skip Radiant AI scheduling, and seamless companion portal following.

use std::collections::{HashMap, HashSet, VecDeque};

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    eval_conditions_with_esm, DoorOwner, EsmIndex, PackageRecord, PlacedActor, PACK_TYPE_ACCOMPANY,
    PACK_TYPE_DIALOGUE, PACK_TYPE_EAT, PACK_TYPE_FLEE_NOT_COMBAT, PACK_TYPE_FOLLOW,
    PACK_TYPE_SANDBOX, PACK_TYPE_SLEEP, PACK_TYPE_TRAVEL,
};
use openbryo_formats::math::{Aabb, Mat3, Vec3};

use crate::actors::{build_actor_instances, build_actor_instances_for_level, ActorInstance};
use crate::navmesh::NavMeshGraph;
use crate::rpg::{ActorAiState, ActorRuntime, RpgState};
use crate::scene::Scene;
use crate::script::PLAYER_REF_ID;
use crate::terrain::TerrainHeightMap;

/// Canonical graph node inside `CellPortalGraph`: either a specific interior `CELL`
/// or a continuous exterior `WRLD` worldspace (whose grid cells are walkable on foot).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PortalNode {
    InteriorCell(u32),
    Worldspace(u32),
}

impl PortalNode {
    /// Resolve a `DoorOwner` (`Interior { cell_idx }` or `World { world_idx }`) into its `PortalNode`.
    pub fn from_owner(esm: &EsmIndex, owner: DoorOwner) -> Option<Self> {
        match owner {
            DoorOwner::Interior { cell_idx } => esm
                .interior_cells
                .get(cell_idx)
                .map(|c| Self::InteriorCell(c.form_id)),
            DoorOwner::World { world_idx } => esm
                .worlds
                .get(world_idx)
                .map(|w| Self::Worldspace(w.form_id)),
        }
    }

    /// Resolve any interior `CELL`, exterior `CELL`, or `WRLD` FormID into its `PortalNode`.
    pub fn from_cell_id(esm: &EsmIndex, cell_or_world_id: u32) -> Option<Self> {
        if cell_or_world_id == 0 {
            return None;
        }
        if esm
            .interior_cells
            .iter()
            .any(|c| c.form_id == cell_or_world_id)
        {
            return Some(Self::InteriorCell(cell_or_world_id));
        }
        for w in &esm.worlds {
            if w.form_id == cell_or_world_id
                || w.cells.iter().any(|c| c.form_id == cell_or_world_id)
            {
                return Some(Self::Worldspace(w.form_id));
            }
        }
        None
    }

    /// Resolve a loaded `Scene` into its `PortalNode`.
    pub fn from_scene(scene: &Scene, esm: &EsmIndex) -> Option<Self> {
        if scene.is_interior {
            if let Some(cid) = scene.cell_form_id {
                return Some(Self::InteriorCell(cid));
            }
            esm.find_interior_cell(&scene.name)
                .map(|c| Self::InteriorCell(c.form_id))
        } else {
            if let Some(cid) = scene.cell_form_id {
                if let Some(node) = Self::from_cell_id(esm, cid) {
                    return Some(node);
                }
            }
            esm.default_world()
                .or_else(|| esm.worlds.first())
                .map(|w| Self::Worldspace(w.form_id))
        }
    }
}

/// One directed `XTEL` door hop in `CellPortalGraph`.
#[derive(Clone, Debug, PartialEq)]
pub struct PortalHop {
    pub door_ref_id: u32,
    pub door_pos: Vec3,
    pub from_node: PortalNode,
    pub to_node: PortalNode,
    pub dest_door_ref_id: u32,
    pub dest_cell_id: u32,
    pub dest_cell_name: String,
    pub dest_world_edid: String,
    pub dest_pos: Vec3,
    pub dest_yaw_rad: f32,
}

/// Resolved destination cell/world info for a `PACK` location or target.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPackDestination {
    pub node: PortalNode,
    pub cell_id: u32,
    pub cell_name: String,
    pub world_edid: String,
    pub pos: Option<Vec3>,
}

/// Generic directed graph of all `XTEL` teleport doors across `FalloutNV.esm` for BFS cross-cell
/// pathfinding (interior ↔ exterior, interior ↔ interior via exterior, and multi-hop routes).
#[derive(Clone, Debug, Default)]
pub struct CellPortalGraph {
    adjacency: HashMap<PortalNode, Vec<PortalHop>>,
    edge_total: usize,
}

impl CellPortalGraph {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build the complete Mojave-wide `CellPortalGraph` directly from `EsmIndex::door_portals`
    /// (`XTEL` doors) and `EsmIndex::door_owners`.
    pub fn from_esm(esm: &EsmIndex) -> Self {
        let mut graph = Self::new();
        for dp in &esm.door_portals {
            let Some(from_node) = PortalNode::from_owner(esm, dp.source_owner) else {
                continue;
            };
            let Some(&dest_owner) = esm.door_owners.get(&dp.dest_door_ref_id) else {
                continue;
            };
            let Some(to_node) = PortalNode::from_owner(esm, dest_owner) else {
                continue;
            };
            if from_node == to_node {
                continue;
            }
            let (dest_cell_id, dest_cell_name, dest_world_edid) =
                describe_owner_at_pos(esm, dest_owner, dp.dest_pos);
            graph.add_edge(PortalHop {
                door_ref_id: dp.door_ref_id,
                door_pos: Vec3::from_array(dp.source_pos),
                from_node,
                to_node,
                dest_door_ref_id: dp.dest_door_ref_id,
                dest_cell_id,
                dest_cell_name,
                dest_world_edid,
                dest_pos: Vec3::from_array(dp.dest_pos),
                dest_yaw_rad: dp.dest_rot[2],
            });
        }
        graph
    }

    /// Insert a single directed portal edge (used by `from_esm` and unit tests).
    pub fn add_edge(&mut self, hop: PortalHop) {
        self.adjacency.entry(hop.from_node).or_default().push(hop);
        self.edge_total += 1;
    }

    pub fn is_empty(&self) -> bool {
        self.edge_total == 0
    }

    pub fn edge_count(&self) -> usize {
        self.edge_total
    }

    pub fn node_count(&self) -> usize {
        self.adjacency.len()
    }

    /// Return all distinct exterior `WRLD` FormIDs participating as portal nodes (sorted).
    pub fn worldspace_nodes(&self) -> Vec<u32> {
        let mut set: HashSet<u32> = HashSet::new();
        for (&node, edges) in &self.adjacency {
            if let PortalNode::Worldspace(wid) = node {
                set.insert(wid);
            }
            for e in edges {
                if let PortalNode::Worldspace(wid) = e.to_node {
                    set.insert(wid);
                }
            }
        }
        let mut out: Vec<u32> = set.into_iter().collect();
        out.sort_unstable();
        out
    }

    /// Return all outgoing `XTEL` portal hops from `node`.
    pub fn outgoing(&self, node: PortalNode) -> &[PortalHop] {
        self.adjacency.get(&node).map(Vec::as_slice).unwrap_or(&[])
    }

    /// BFS shortest door-hop path between any two `CELL`/`WRLD` FormIDs.
    pub fn find_portal_path(
        &self,
        from_cell_id: u32,
        to_cell_id: u32,
        esm: &EsmIndex,
    ) -> Option<Vec<PortalHop>> {
        let from_node = PortalNode::from_cell_id(esm, from_cell_id)?;
        let to_node = PortalNode::from_cell_id(esm, to_cell_id)?;
        self.find_portal_path_nodes(from_node, to_node, None, None)
    }

    /// BFS shortest door-hop path between two `PortalNode`s, choosing spatially nearest doors
    /// when multiple parallel doors connect the same pair of nodes (e.g. front vs back Saloon door).
    pub fn find_portal_path_nodes(
        &self,
        from_node: PortalNode,
        to_node: PortalNode,
        start_pos: Option<Vec3>,
        dest_pos: Option<Vec3>,
    ) -> Option<Vec<PortalHop>> {
        if from_node == to_node {
            return Some(Vec::new());
        }
        let mut visited: HashSet<PortalNode> = HashSet::new();
        let mut parent: HashMap<PortalNode, PortalNode> = HashMap::new();
        let mut queue: VecDeque<(PortalNode, u8)> = VecDeque::new();
        visited.insert(from_node);
        queue.push_back((from_node, 0));

        let mut found = false;
        while let Some((cur, depth)) = queue.pop_front() {
            if depth >= 8 {
                continue;
            }
            for edge in self.outgoing(cur) {
                if visited.insert(edge.to_node) {
                    parent.insert(edge.to_node, cur);
                    if edge.to_node == to_node {
                        found = true;
                        break;
                    }
                    queue.push_back((edge.to_node, depth + 1));
                }
            }
            if found {
                break;
            }
        }
        if !found {
            return None;
        }

        // Reconstruct node sequence: [from_node, n1, n2, ..., to_node]
        let mut nodes = vec![to_node];
        let mut cur = to_node;
        while cur != from_node {
            let prev = *parent.get(&cur)?;
            nodes.push(prev);
            cur = prev;
        }
        nodes.reverse();

        // Pick the spatially closest concrete door edge for each hop.
        let mut hops = Vec::with_capacity(nodes.len().saturating_sub(1));
        let mut cur_pos = start_pos;
        for w in nodes.windows(2) {
            let (u, v) = (w[0], w[1]);
            let is_last = v == to_node;
            let best = self
                .outgoing(u)
                .iter()
                .filter(|e| e.to_node == v)
                .min_by(|a, b| {
                    let score_a = hop_spatial_cost(a, cur_pos, if is_last { dest_pos } else { None });
                    let score_b = hop_spatial_cost(b, cur_pos, if is_last { dest_pos } else { None });
                    score_a.total_cmp(&score_b)
                })?
                .clone();
            cur_pos = Some(best.dest_pos);
            hops.push(best);
        }
        Some(hops)
    }

    /// Resolve a `PACK`'s `PLDT` (or `PTDT`) destination cell/worldspace and optional world position.
    pub fn resolve_package_destination(
        &self,
        pack: &PackageRecord,
        esm: &EsmIndex,
    ) -> Option<ResolvedPackDestination> {
        if let Some(loc) = pack.location {
            match loc.loc_type {
                0 if loc.loc_id != 0 => {
                    if let Some(&owner) = esm.door_owners.get(&loc.loc_id) {
                        let node = PortalNode::from_owner(esm, owner)?;
                        let pos = esm.persistent_positions.get(&loc.loc_id).copied();
                        let ref_pos = pos.unwrap_or([0.0; 3]);
                        let (cell_id, cell_name, world_edid) =
                            describe_owner_at_pos(esm, owner, ref_pos);
                        return Some(ResolvedPackDestination {
                            node,
                            cell_id,
                            cell_name,
                            world_edid,
                            pos: pos.map(Vec3::from_array),
                        });
                    }
                }
                1 if loc.loc_id != 0 => {
                    if let Some(node) = PortalNode::from_cell_id(esm, loc.loc_id) {
                        let (cell_id, cell_name, world_edid) =
                            describe_cell_id(esm, loc.loc_id);
                        return Some(ResolvedPackDestination {
                            node,
                            cell_id,
                            cell_name,
                            world_edid,
                            pos: None,
                        });
                    }
                }
                _ => {}
            }
        }
        if let Some(tgt) = pack.target {
            if tgt.target_type == 0 && tgt.target_id != 0 && tgt.target_id != PLAYER_REF_ID {
                if let Some(&owner) = esm.door_owners.get(&tgt.target_id) {
                    let node = PortalNode::from_owner(esm, owner)?;
                    let pos = esm.persistent_positions.get(&tgt.target_id).copied();
                    let ref_pos = pos.unwrap_or([0.0; 3]);
                    let (cell_id, cell_name, world_edid) =
                        describe_owner_at_pos(esm, owner, ref_pos);
                    return Some(ResolvedPackDestination {
                        node,
                        cell_id,
                        cell_name,
                        world_edid,
                        pos: pos.map(Vec3::from_array),
                    });
                }
            }
        }
        None
    }
}

fn hop_spatial_cost(hop: &PortalHop, from_pos: Option<Vec3>, to_pos: Option<Vec3>) -> f32 {
    let mut cost = 0.0f32;
    if let Some(fp) = from_pos {
        cost += horiz_dist(fp, hop.door_pos);
    }
    if let Some(tp) = to_pos {
        cost += horiz_dist(hop.dest_pos, tp);
    }
    cost
}

#[inline]
fn horiz_dist(a: Vec3, b: Vec3) -> f32 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    (dx * dx + dy * dy).sqrt()
}

/// Resolve human-readable `(cell_form_id, cell_edid, world_edid)` for a `DoorOwner` + position.
pub fn describe_owner_at_pos(
    esm: &EsmIndex,
    owner: DoorOwner,
    pos: [f32; 3],
) -> (u32, String, String) {
    match owner {
        DoorOwner::Interior { cell_idx } => {
            if let Some(cm) = esm.interior_cells.get(cell_idx) {
                (cm.form_id, cm.edid.clone(), String::new())
            } else {
                (0, String::new(), String::new())
            }
        }
        DoorOwner::World { world_idx } => {
            if let Some(wm) = esm.worlds.get(world_idx) {
                let gx = (pos[0] / 4096.0).floor() as i32;
                let gy = (pos[1] / 4096.0).floor() as i32;
                if let Some(&ci) = wm.grid_index.get(&(gx, gy)) {
                    let cm = &wm.cells[ci];
                    let cname = if !cm.edid.is_empty() {
                        cm.edid.clone()
                    } else {
                        format!("{gx},{gy}")
                    };
                    return (cm.form_id, cname, wm.edid.clone());
                }
                (wm.form_id, format!("{gx},{gy}"), wm.edid.clone())
            } else if let Some(def) = esm.default_world() {
                (def.form_id, def.edid.clone(), def.edid.clone())
            } else {
                (0, String::new(), String::new())
            }
        }
    }
}

/// Resolve `(cell_form_id, cell_edid, world_edid)` for any interior/exterior `CELL` or `WRLD` FormID.
pub fn describe_cell_id(esm: &EsmIndex, cell_id: u32) -> (u32, String, String) {
    if let Some(cm) = esm.interior_cells.iter().find(|c| c.form_id == cell_id) {
        return (cm.form_id, cm.edid.clone(), String::new());
    }
    for wm in &esm.worlds {
        if wm.form_id == cell_id {
            return (wm.form_id, wm.edid.clone(), wm.edid.clone());
        }
        if let Some(cm) = wm.cells.iter().find(|c| c.form_id == cell_id) {
            let cname = if !cm.edid.is_empty() {
                cm.edid.clone()
            } else if let Some((gx, gy)) = cm.grid {
                format!("{gx},{gy}")
            } else {
                wm.edid.clone()
            };
            return (cm.form_id, cname, wm.edid.clone());
        }
    }
    (cell_id, format!("Cell_{cell_id:08x}"), String::new())
}

/// Dynamic cross-cell runtime placement of one moved/transitioned actor, persisted in `SaveData`.
#[derive(Clone, Debug, PartialEq)]
pub struct ActorWorldPlacement {
    pub actor_ref_id: u32,
    pub base_id: u32,
    pub is_creature: bool,
    pub edid: String,
    pub cell_id: u32,
    pub cell_name: String,
    pub world_edid: String,
    pub pos: [f32; 3],
    pub yaw_rad: f32,
    pub active_pack_id: Option<u32>,
    pub is_following_player: bool,
    pub is_dead: bool,
    pub hp: f32,
}

/// Persistent cross-cell registry of moved/transitioned actors so NPCs never duplicate across
/// cells, survive cell transitions & saves, and appear dynamically when entering their destination.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldActorRegistry {
    pub placements: HashMap<u32, ActorWorldPlacement>,
}

impl WorldActorRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, placement: ActorWorldPlacement) {
        self.placements.insert(placement.actor_ref_id, placement);
    }

    pub fn get(&self, actor_ref_id: u32) -> Option<&ActorWorldPlacement> {
        self.placements.get(&actor_ref_id)
    }

    pub fn remove(&mut self, actor_ref_id: u32) -> Option<ActorWorldPlacement> {
        self.placements.remove(&actor_ref_id)
    }

    pub fn is_empty(&self) -> bool {
        self.placements.is_empty()
    }

    pub fn len(&self) -> usize {
        self.placements.len()
    }

    /// Snapshot walkers before replacing exterior tiles. A tile shift has no door landing.
    /// Keep explicit transfers into other worlds and interiors authoritative, even if
    /// the departing scene still contains a copy of the reference for this frame.
    pub fn capture_exterior_walkers(&mut self, scene: &Scene, runtimes: &[ActorRuntime], esm: &EsmIndex) {
        use crate::streaming::world_pos_to_grid;
        if scene.is_interior {
            return;
        }
        let Some(world) = scene.cell_form_id.and_then(|id| esm.world_for_cell_id(id)) else {
            return;
        };
        let Some(world_idx) = esm.worlds.iter().position(|w| w.form_id == world.form_id) else {
            return;
        };
        let owner = DoorOwner::World { world_idx };
        let node = Some(PortalNode::Worldspace(world.form_id));
        for (a, rt) in scene.actors.iter().zip(runtimes) {
            let pos = rt.pos.to_array();
            if a.form_id == 0 || rt.form_id != a.form_id || !rt.is_alive_active()
                || !rt.hp.is_finite() || !rt.yaw_rad.is_finite() || !pos.iter().all(|x| x.is_finite())
            {
                continue;
            }
            let active_pack_id = if let Some(old) = self.get(a.form_id) {
                if old.is_dead || old.base_id != a.base_id
                    || PortalNode::from_cell_id(esm, old.cell_id) != node
                {
                    continue;
                }
                old.active_pack_id
            } else {
                // Add native persistent actors only once they leave their original tile.
                // Untracked followers may also have a non-persistent home reference.
                if !rt.following_player {
                    let Some(meta) = esm.persistent_actors.get(&a.form_id) else { continue };
                    if meta.base_id != a.base_id || PortalNode::from_owner(esm, meta.home_owner) != node
                        || world_pos_to_grid(meta.home_pos[0], meta.home_pos[1]) == world_pos_to_grid(pos[0], pos[1])
                    {
                        continue;
                    }
                }
                None
            };
            let (cell_id, cell_name, world_edid) = describe_owner_at_pos(esm, owner, pos);
            self.record(ActorWorldPlacement {
                actor_ref_id: a.form_id, base_id: a.base_id, is_creature: a.is_creature,
                edid: a.edid.clone(), cell_id, cell_name, world_edid, pos,
                yaw_rad: rt.yaw_rad, active_pack_id, is_following_player: rt.following_player,
                is_dead: false, hp: rt.hp,
            });
        }
    }

    /// Determine whether a tracked placement belongs inside `scene`:
    /// - Interior: exact `cell_id` (or case-insensitive `cell_name`) match.
    /// - Exterior: same world and loaded terrain tile. Use spawn distance only on maps without LAND.
    pub fn placement_matches_scene(
        placement: &ActorWorldPlacement,
        scene: &Scene,
        esm: &EsmIndex,
    ) -> bool {
        let Some(scene_node) = PortalNode::from_scene(scene, esm) else {
            return false;
        };
        let placement_node = PortalNode::from_cell_id(esm, placement.cell_id).or_else(|| {
            if let Some(c) = esm.find_interior_cell(&placement.cell_name) {
                Some(PortalNode::InteriorCell(c.form_id))
            } else if !placement.world_edid.is_empty() {
                esm.find_world(&placement.world_edid)
                    .map(|w| PortalNode::Worldspace(w.form_id))
            } else {
                None
            }
        });
        let Some(pnode) = placement_node else {
            // Fallback for synthetic test scenes without full ESM tables
            if scene.is_interior {
                return scene.cell_form_id == Some(placement.cell_id)
                    || (!placement.cell_name.is_empty()
                        && scene.name.eq_ignore_ascii_case(&placement.cell_name));
            } else {
                return true;
            }
        };
        if pnode != scene_node {
            return false;
        }
        if scene.is_interior {
            true
        } else {
            let p = Vec3::from_array(placement.pos);
            if !placement.pos.iter().all(|v| v.is_finite()) {
                return false;
            }
            // The chosen camera may be a door on the opposite side of the grid.
            let tiles = scene.collider.terrain().cells();
            if tiles.is_empty() {
                horiz_dist(scene.default_camera.pos, p) <= 9800.0
            } else {
                tiles.contains_key(&crate::streaming::world_pos_to_grid(p.x, p.y))
            }
        }
    }

    /// Returns `Some(true)` if `actor_ref_id` has a dynamic placement in `scene`,
    /// `Some(false)` if it has moved to a DIFFERENT cell, or `None` if untracked (default home cell).
    pub fn actor_presence_in_scene(
        &self,
        actor_ref_id: u32,
        scene: &Scene,
        esm: &EsmIndex,
    ) -> Option<bool> {
        let p = self.placements.get(&actor_ref_id)?;
        Some(Self::placement_matches_scene(p, scene, esm))
    }

    /// Collect all dynamically placed actors whose current placement belongs in `scene`.
    pub fn placements_for_scene(&self, scene: &Scene, esm: &EsmIndex) -> Vec<ActorWorldPlacement> {
        let mut out: Vec<ActorWorldPlacement> = self
            .placements
            .values()
            .filter(|p| Self::placement_matches_scene(p, scene, esm))
            .cloned()
            .collect();
        out.sort_unstable_by_key(|p| p.actor_ref_id);
        out
    }
}

/// Session-scoped reusable cache of built `ActorInstance` meshes + `ActorSkinRig`s so actors who
/// walk through doors or follow the player transfer cleanly in both Raw BSA AND Standalone Packed mode!
#[derive(Clone, Debug, Default)]
pub struct ActorTemplateCache {
    by_ref: HashMap<u32, ActorInstance>,
    by_base: HashMap<u32, ActorInstance>,
}

impl ActorTemplateCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Absorb all actors currently present in `scene` so they remain spawnable in any other cell.
    pub fn absorb_scene(&mut self, scene: &Scene) {
        for a in &scene.actors {
            self.by_ref.entry(a.form_id).or_insert_with(|| a.clone());
            self.by_base.entry(a.base_id).or_insert_with(|| a.clone());
        }
    }

    pub fn insert(&mut self, actor: ActorInstance) {
        self.by_base
            .entry(actor.base_id)
            .or_insert_with(|| actor.clone());
        self.by_ref.insert(actor.form_id, actor);
    }

    pub fn get_for_placement(&self, placement: &ActorWorldPlacement) -> Option<ActorInstance> {
        if let Some(mut inst) = self.by_ref.get(&placement.actor_ref_id).cloned() {
            reposition_actor_instance(&mut inst, Vec3::from_array(placement.pos), placement.yaw_rad);
            return Some(inst);
        }
        if let Some(mut inst) = self.by_base.get(&placement.base_id).cloned() {
            inst.form_id = placement.actor_ref_id;
            reposition_actor_instance(&mut inst, Vec3::from_array(placement.pos), placement.yaw_rad);
            return Some(inst);
        }
        None
    }
}

/// Reposition an `ActorInstance`'s transform & world AABB cleanly to `(pos, yaw_rad)`.
pub fn reposition_actor_instance(inst: &mut ActorInstance, pos: Vec3, yaw_rad: f32) {
    inst.transform.translation = pos;
    inst.transform.rotation = Mat3::from_refr_euler(0.0, 0.0, yaw_rad);
    let mut aabb = Aabb::EMPTY;
    let lo = inst.local_aabb.min;
    let hi = inst.local_aabb.max;
    for &x in &[lo.x, hi.x] {
        for &y in &[lo.y, hi.y] {
            for &z in &[lo.z, hi.z] {
                aabb.expand(inst.transform.transform_point(Vec3::new(x, y, z)));
            }
        }
    }
    if aabb.is_valid() {
        inst.aabb = aabb;
    }
}

/// Reconcile a newly loaded `Scene` against `rpg.world_actors`:
/// 1. Caches all native scene actors into `templates`;
/// 2. Suppresses/removes actors who have walked into another cell (zero duplication!);
/// 3. Repositions native actors whose dynamic placement is in this cell;
/// 4. Dynamically spawns actors who walked *into* this cell from another cell via
///    `templates` -> `vfs` (`build_actor_instances`) -> `packed_fallback`.
#[allow(clippy::too_many_arguments)]
pub fn reconcile_scene_actors<F>(
    scene: &mut Scene,
    esm: &EsmIndex,
    rpg: &RpgState,
    templates: &mut ActorTemplateCache,
    vfs: Option<&Vfs>,
    mut packed_fallback: F,
) -> (usize, usize)
where
    F: FnMut(u32, u32) -> Option<ActorInstance>,
{
    templates.absorb_scene(scene);

    let mut suppressed = 0usize;
    let mut spawned = 0usize;

    // 1. Remove actors that moved into a DIFFERENT cell; reposition any staying in this cell.
    let mut kept = Vec::with_capacity(scene.actors.len());
    for mut actor in std::mem::take(&mut scene.actors) {
        match rpg.world_actors.actor_presence_in_scene(actor.form_id, scene, esm) {
            Some(false) => {
                suppressed += 1;
            }
            Some(true) => {
                if let Some(pl) = rpg.world_actors.get(actor.form_id) {
                    let pos = snap_to_scene_ground(scene, Vec3::from_array(pl.pos));
                    reposition_actor_instance(&mut actor, pos, pl.yaw_rad);
                }
                kept.push(actor);
            }
            None => {
                kept.push(actor);
            }
        }
    }
    scene.actors = kept;

    // 2. Inject actors who walked INTO this cell from another cell.
    let mut arrivals = rpg.world_actors.placements_for_scene(scene, esm);
    // Raw persistent groups and legacy offline cells may omit initially
    // disabled ACHR/ACREs. A script can enable one before its tile loads.
    // Use the original placement and ordinary actor builder in that case.
    // An explicit dynamic placement (even in another cell) takes precedence.
    // A disabled actor controlled by an XESP parent never appears in
    // `enabled_refs` itself. Resolve the complete chain, including inversion.
    let children = esm.enable_parents.keys().filter(|id| {
        esm.persistent_actors.contains_key(id) && esm.initially_disabled_refs.contains(id)
            && !rpg.enabled_refs.contains(id) && rpg.is_ref_enabled(esm, **id)
    });
    for &id in rpg.enabled_refs.iter().chain(children) {
        if rpg.world_actors.get(id).is_some() || rpg.dead_actors.contains(&id)
            || scene.actors.iter().any(|a| a.form_id == id)
        {
            continue;
        }
        let Some(meta) = esm.persistent_actors.get(&id) else { continue };
        let (cell_id, cell_name, world_edid) = describe_owner_at_pos(esm, meta.home_owner, meta.home_pos);
        let home = ActorWorldPlacement {
            actor_ref_id: id,
            base_id: meta.base_id,
            is_creature: meta.is_creature,
            edid: meta.edid.clone(),
            cell_id,
            cell_name,
            world_edid,
            pos: meta.home_pos,
            yaw_rad: meta.home_rot_z,
            active_pack_id: None,
            is_following_player: false,
            is_dead: false,
            hp: 0.0, // use the actor base stats
        };
        if WorldActorRegistry::placement_matches_scene(&home, scene, esm) {
            arrivals.push(home);
        }
    }
    arrivals.sort_unstable_by_key(|p| p.actor_ref_id);
    let empty_terrain = TerrainHeightMap::default();
    for pl in arrivals {
        if scene.actors.iter().any(|a| a.form_id == pl.actor_ref_id) {
            continue;
        }
        if !rpg.is_ref_enabled(esm, pl.actor_ref_id) {
            continue;
        }
        let landed_pos = snap_to_scene_ground(scene, Vec3::from_array(pl.pos));
        let built = templates
            .get_for_placement(&pl)
            .or_else(|| {
                let v = vfs?;
                let placed = PlacedActor {
                    form_id: pl.actor_ref_id,
                    is_creature: pl.is_creature,
                    edid: pl.edid.clone(),
                    base_id: pl.base_id,
                    pos: landed_pos.to_array(),
                    rot: [0.0, 0.0, pl.yaw_rad],
                    scale: 1.0,
                    linked_ref_id: None,
                    patrol_idle_secs: None,
                    enable_parent_id: None,
                    enable_parent_flags: 0,
                    initially_disabled: false,
                    starts_dead: false,
                };
                build_actor_instances(v, esm, &[placed], &empty_terrain)
                    .into_iter()
                    .next()
            })
            .or_else(|| packed_fallback(pl.actor_ref_id, pl.base_id));

        if let Some(mut inst) = built {
            inst.form_id = pl.actor_ref_id;
            reposition_actor_instance(&mut inst, landed_pos, pl.yaw_rad);
            templates.insert(inst.clone());
            scene.actors.push(inst);
            spawned += 1;
        }
    }

    scene.stats.actors_loaded = scene.actors.len();
    (suppressed, spawned)
}

/// Milestone M12: outcome of instantiating one `PlaceAtMe`-family [`crate::script::SpawnRequest`].
#[derive(Clone, Debug, PartialEq)]
pub enum SpawnOutcome {
    /// Actor appended to `scene.actors` (index) with a matching runtime and Radiant AI slot.
    Actor(usize),
    /// `EXPL` base: detonate at the position (caller applies damage/effects).
    Explosion { expl_id: u32, pos: Vec3 },
    /// Base type not instantiable in the scene yet (logged by the caller).
    Unsupported,
    /// Actor base whose geometry could not be built (missing assets / pack entry).
    BuildFailed,
}

/// World position for a `PlaceAtMe` request: `distance` along `direction`
/// (`0 = front, 1 = back, 2 = left, 3 = right`) of the anchor's heading.
pub fn spawn_position(anchor: Vec3, anchor_yaw_rad: f32, distance: f32, direction: i32) -> Vec3 {
    if distance.abs() < 1e-3 {
        return anchor;
    }
    let (fx, fy) = (anchor_yaw_rad.sin(), anchor_yaw_rad.cos());
    let (dx, dy) = match direction {
        1 => (-fx, -fy),
        2 => (-fy, fx),
        3 => (fy, -fx),
        _ => (fx, fy),
    };
    Vec3::new(anchor.x + dx * distance, anchor.y + dy * distance, anchor.z)
}

/// Instantiate a `PlaceAtMe` / `PlaceLeveledActorAtMe` created reference in the live scene:
/// actors get a real `ActorInstance` (templates -> `vfs` build -> packed fallback), an
/// `ActorRuntime`, a Radiant AI slot, and a `WorldActorRegistry` placement so they persist.
#[allow(clippy::too_many_arguments)]
pub fn instantiate_spawn_request<F>(
    req: &crate::script::SpawnRequest,
    scene: &mut Scene,
    runtimes: &mut Vec<ActorRuntime>,
    radiant: &mut crate::radiant::RadiantAiState,
    esm: &EsmIndex,
    rpg: &mut RpgState,
    templates: &mut ActorTemplateCache,
    vfs: Option<&Vfs>,
    player_pos: Vec3,
    mut packed_fallback: F,
) -> SpawnOutcome
where
    F: FnMut(u32, u32) -> Option<ActorInstance>,
{
    let (anchor, anchor_yaw) = if req.anchor_ref_id == PLAYER_REF_ID {
        (player_pos, 0.0)
    } else if let Some(i) = scene.actors.iter().position(|a| a.form_id == req.anchor_ref_id) {
        (runtimes.get(i).map(|r| r.pos).unwrap_or(scene.actors[i].transform.translation), runtimes.get(i).map(|r| r.yaw_rad).unwrap_or(0.0))
    } else {
        (req.anchor_pos.map(Vec3::from_array).unwrap_or(player_pos), 0.0)
    };
    let pos = snap_to_scene_ground(scene, spawn_position(anchor, anchor_yaw, req.distance, req.direction));
    if esm.explosions.contains_key(&req.base_id) {
        rpg.spawned_refs.remove(&req.new_ref_id);
        return SpawnOutcome::Explosion { expl_id: req.base_id, pos };
    }
    let is_creature = esm.creatures.contains_key(&req.base_id);
    if !is_creature && !esm.npcs.contains_key(&req.base_id) {
        return SpawnOutcome::Unsupported;
    }
    let edid = esm
        .npcs
        .get(&req.base_id)
        .map(|n| n.edid.clone())
        .or_else(|| esm.creatures.get(&req.base_id).map(|c| c.edid.clone()))
        .unwrap_or_default();
    let (cell_id, cell_name, world_edid) = scene_cell_identity(scene, esm);
    let placement = ActorWorldPlacement {
        actor_ref_id: req.new_ref_id,
        base_id: req.base_id,
        is_creature,
        edid: edid.clone(),
        cell_id,
        cell_name,
        world_edid,
        pos: pos.to_array(),
        yaw_rad: anchor_yaw,
        active_pack_id: None,
        is_following_player: false,
        is_dead: false,
        hp: 0.0,
    };
    let built = templates
        .get_for_placement(&placement)
        .or_else(|| {
            let v = vfs?;
            let placed = PlacedActor {
                form_id: req.new_ref_id,
                is_creature,
                edid: edid.clone(),
                base_id: req.base_id,
                pos: pos.to_array(),
                rot: [0.0, 0.0, anchor_yaw],
                scale: 1.0,
                linked_ref_id: None,
                patrol_idle_secs: None,
                enable_parent_id: None,
                enable_parent_flags: 0,
                initially_disabled: false,
                starts_dead: false,
            };
            build_actor_instances_for_level(v, esm, &[placed], &TerrainHeightMap::default(), rpg.level.max(1))
                .into_iter()
                .next()
        })
        .or_else(|| packed_fallback(req.new_ref_id, req.base_id));
    let Some(mut inst) = built else {
        return SpawnOutcome::BuildFailed;
    };
    inst.form_id = req.new_ref_id;
    reposition_actor_instance(&mut inst, pos, anchor_yaw);
    templates.insert(inst.clone());
    let mut rts = ActorRuntime::from_scene_actors(std::slice::from_ref(&inst), rpg);
    let idx = scene.actors.len();
    scene.actors.push(inst);
    runtimes.push(rts.remove(0));
    radiant.push_actor(idx, req.new_ref_id, pos);
    rpg.world_actors.record(placement);
    scene.stats.actors_loaded = scene.actors.len();
    SpawnOutcome::Actor(idx)
}

/// Apply persisted `WorldActorRegistry` runtime state (`hp`, `following_player`, `is_dead`,
/// `override_pack_id`) to `runtimes` & `radiant` right after `ActorRuntime::from_scene_actors`.
pub fn sync_reconciled_runtimes(
    scene: &Scene,
    rpg: &RpgState,
    runtimes: &mut [ActorRuntime],
    radiant: &mut crate::radiant::RadiantAiState,
) {
    for (i, (a, rt)) in scene.actors.iter().zip(runtimes.iter_mut()).enumerate() {
        if let Some(pl) = rpg.world_actors.get(a.form_id) {
            rt.pos = a.transform.translation;
            rt.yaw_rad = pl.yaw_rad;
            rt.following_player = pl.is_following_player || rpg.player_teammates.contains(&a.form_id);
            if pl.is_dead || rpg.dead_actors.contains(&a.form_id) {
                rt.state = ActorAiState::Dead;
                rt.hp = 0.0;
            } else {
                if rt.following_player && rt.state == ActorAiState::Inactive {
                    rt.state = ActorAiState::Follow;
                }
                if pl.hp > 0.0 {
                    rt.hp = pl.hp.min(rt.max_hp);
                }
            }
            rt.update_aabb_public(a);
            if let Some(pid) = pl.active_pack_id {
                radiant.set_override_package(i, Some(pid));
            }
        } else if rpg.player_teammates.contains(&a.form_id) {
            rt.following_player = true;
        }
    }
}

/// Transfer all active followers/teammates (e.g. Sunny Smiles + Cheyenne, or any future companion)
/// seamlessly through an `XTEL` door into `dest_scene`, landing them on valid `NAVM` right behind
/// the player! Returns the list of transferred actor FormIDs.
#[allow(clippy::too_many_arguments)]
pub fn transfer_followers_through_portal(
    from_scene: &Scene,
    from_runtimes: &[ActorRuntime],
    from_radiant: &crate::radiant::RadiantAiState,
    dest_scene: &Scene,
    dest_player_pos: Vec3,
    dest_player_yaw_rad: f32,
    esm: &EsmIndex,
    rpg: &mut RpgState,
    templates: &mut ActorTemplateCache,
) -> Vec<u32> {
    templates.absorb_scene(from_scene);

    // 1. Identify direct player followers / teammates in `from_scene`.
    let mut departing_indices: Vec<usize> = Vec::new();
    let mut departing_ids: HashSet<u32> = HashSet::new();
    for (i, (a, rt)) in from_scene.actors.iter().zip(from_runtimes.iter()).enumerate() {
        if !rt.is_alive_active() {
            continue;
        }
        let active_follow_pack = from_radiant
            .actor_snapshot(i)
            .map(|s| {
                matches!(s.active_pack_type, PACK_TYPE_FOLLOW | PACK_TYPE_ACCOMPANY)
                    && s.active_pack_id
                        .and_then(|pid| esm.packages.get(&pid))
                        .and_then(|p| p.target)
                        .map(|t| t.target_id == PLAYER_REF_ID || t.target_id == 0)
                        .unwrap_or(true)
            })
            .unwrap_or(false);
        let is_waiting_companion = rpg
            .companions
            .get(a.form_id)
            .map(|c| c.stance_wait)
            .unwrap_or(false);
        let is_follower = !is_waiting_companion
            && (rt.following_player
                || rpg.companions.is_companion(a.form_id)
                || rpg.player_teammates.contains(&a.form_id)
                || active_follow_pack);
        if is_follower {
            departing_indices.push(i);
            departing_ids.insert(a.form_id);
            departing_ids.insert(a.base_id);
        }
    }

    // 2. Also include any creature/NPC actively accompanying a departing companion (e.g. Cheyenne -> Sunny!).
    for (i, rt) in from_runtimes.iter().enumerate().take(from_scene.actors.len()) {
        if !rt.is_alive_active() || departing_indices.contains(&i) {
            continue;
        }
        let accompanies_departing = from_radiant
            .actor_snapshot(i)
            .and_then(|s| s.active_pack_id)
            .and_then(|pid| esm.packages.get(&pid))
            .map(|p| {
                matches!(p.package_type, PACK_TYPE_FOLLOW | PACK_TYPE_ACCOMPANY)
                    && p.target
                        .map(|t| departing_ids.contains(&t.target_id))
                        .unwrap_or(false)
            })
            .unwrap_or(false);
        if accompanies_departing {
            departing_indices.push(i);
        }
    }

    let dest_nav = NavMeshGraph::from_records(&dest_scene.navmeshes);
    let (dest_cell_id, dest_cell_name, dest_world_edid) =
        scene_cell_identity(dest_scene, esm);

    // Also include any active non-waiting companions tracked in `rpg.companions` even if they
    // lagged behind in another cell/tile before Fast Travel or door entry!
    let mut staged_ids: HashSet<u32> = HashSet::new();
    for &idx in &departing_indices {
        staged_ids.insert(from_scene.actors[idx].form_id);
    }
    let extra_companions: Vec<u32> = rpg
        .companions
        .active
        .iter()
        .filter(|c| !c.stance_wait && !staged_ids.contains(&c.ref_id))
        .map(|c| c.ref_id)
        .collect();
    if departing_indices.is_empty() && extra_companions.is_empty() {
        return Vec::new();
    }

    // Facing direction of the door landing (`forward = (sin(yaw), cos(yaw))`).
    // Inside interiors, `dest_player_pos` sits right in front of the closed entry door facing INWARD,
    // so followers step slightly INWARD & beside the Courier onto open interior `NAVM` rather than
    // clipping behind the closed door leaf!
    let mut fwd_x = dest_player_yaw_rad.sin();
    let mut fwd_y = dest_player_yaw_rad.cos();
    if dest_scene.is_interior {
        let to_center = dest_scene.default_camera.pos.sub(dest_player_pos);
        let hlen = to_center.x.hypot(to_center.y);
        if hlen > 24.0 {
            fwd_x = to_center.x / hlen;
            fwd_y = to_center.y / hlen;
        }
    }
    let right_x = fwd_y;
    let right_y = -fwd_x;

    let mut transferred = Vec::with_capacity(departing_indices.len());
    for (slot, &idx) in departing_indices.iter().enumerate() {
        let a = &from_scene.actors[idx];
        let rt = &from_runtimes[idx];
        let side = if slot % 2 == 0 { 1.0f32 } else { -1.0f32 };
        let desired = if dest_scene.is_interior {
            let inward_dist = 64.0 + (slot as f32) * 18.0;
            let side_dist = side * (42.0 + ((slot / 2) as f32) * 28.0);
            Vec3::new(
                dest_player_pos.x + fwd_x * inward_dist + right_x * side_dist,
                dest_player_pos.y + fwd_y * inward_dist + right_y * side_dist,
                dest_player_pos.z,
            )
        } else {
            let back_dist = 72.0 + (slot as f32) * 32.0;
            let side_dist = side * (38.0 + ((slot / 2) as f32) * 28.0);
            Vec3::new(
                dest_player_pos.x - fwd_x * back_dist + right_x * side_dist,
                dest_player_pos.y - fwd_y * back_dist + right_y * side_dist,
                dest_player_pos.z,
            )
        };
        let landed = if !dest_nav.is_empty() {
            dest_nav
                .find_nearest_triangle(desired)
                .map(|(_, p)| p)
                .or_else(|| dest_nav.find_nearest_triangle(dest_player_pos).map(|(_, p)| p))
                .unwrap_or(desired)
        } else {
            snap_to_scene_ground(dest_scene, desired)
        };
        rpg.world_actors.record(ActorWorldPlacement {
            actor_ref_id: a.form_id,
            base_id: a.base_id,
            is_creature: a.is_creature,
            edid: a.edid.clone(),
            cell_id: dest_cell_id,
            cell_name: dest_cell_name.clone(),
            world_edid: dest_world_edid.clone(),
            pos: landed.to_array(),
            yaw_rad: dest_player_yaw_rad,
            active_pack_id: None,
            is_following_player: true,
            is_dead: false,
            hp: rt.hp.max(1.0),
        });
        transferred.push(a.form_id);
    }

    // Also place any active non-waiting companions tracked in `rpg.companions` that weren't in `from_scene`
    let base_slot = departing_indices.len();
    for (extra_i, comp_id) in extra_companions.into_iter().enumerate() {
        let Some(c) = rpg.companions.get(comp_id).cloned() else {
            continue;
        };
        let slot = base_slot + extra_i;
        let side = if slot % 2 == 0 { 1.0f32 } else { -1.0f32 };
        let desired = if dest_scene.is_interior {
            let inward_dist = 64.0 + (slot as f32) * 18.0;
            let side_dist = side * (42.0 + ((slot / 2) as f32) * 28.0);
            Vec3::new(
                dest_player_pos.x + fwd_x * inward_dist + right_x * side_dist,
                dest_player_pos.y + fwd_y * inward_dist + right_y * side_dist,
                dest_player_pos.z,
            )
        } else {
            let back_dist = 72.0 + (slot as f32) * 32.0;
            let side_dist = side * (38.0 + ((slot / 2) as f32) * 28.0);
            Vec3::new(
                dest_player_pos.x - fwd_x * back_dist + right_x * side_dist,
                dest_player_pos.y - fwd_y * back_dist + right_y * side_dist,
                dest_player_pos.z,
            )
        };
        let landed = if !dest_nav.is_empty() {
            dest_nav
                .find_nearest_triangle(desired)
                .map(|(_, p)| p)
                .or_else(|| dest_nav.find_nearest_triangle(dest_player_pos).map(|(_, p)| p))
                .unwrap_or(desired)
        } else {
            snap_to_scene_ground(dest_scene, desired)
        };
        rpg.world_actors.record(ActorWorldPlacement {
            actor_ref_id: c.ref_id,
            base_id: c.base_id,
            is_creature: c.is_non_humanoid,
            edid: c.edid.clone(),
            cell_id: dest_cell_id,
            cell_name: dest_cell_name.clone(),
            world_edid: dest_world_edid.clone(),
            pos: landed.to_array(),
            yaw_rad: dest_player_yaw_rad,
            active_pack_id: None,
            is_following_player: true,
            is_dead: false,
            hp: c.hp.max(1.0),
        });
        transferred.push(c.ref_id);
    }

    transferred
}

/// Off-screen background Radiant AI schedule simulator: evaluates scheduled `PACK`s at `game_hour`
/// for all local/connected persistent NPCs (within 1 portal hop of `anchor_scene`) and transitions
/// them cleanly through `CellPortalGraph` into their scheduled cell in `rpg.world_actors`!
///
/// Called on Sleep/Wait (`refresh_after_time_skip`) and cell entry so e.g. at `12:00` Easy Pete is
/// inside Prospector Saloon (`EasyPeteEat12x2`), at `15:00` he's on the Saloon porch chair
/// (`EasyPeteChairPackage14x4`), and at `23:00` townsfolk are inside their homes sleeping!
pub fn simulate_scheduled_portal_transitions(
    game_hour: f32,
    anchor_scene: &Scene,
    portal_graph: &CellPortalGraph,
    esm: &EsmIndex,
    rpg: &mut RpgState,
) -> usize {
    let Some(anchor_node) = PortalNode::from_scene(anchor_scene, esm) else {
        return 0;
    };
    let anchor_pos = anchor_scene.default_camera.pos;

    // Collect neighborhood nodes within 1 hop of `anchor_scene` (so Goodsprings + all its interiors
    // simulate cleanly in < 1 ms without touching distant Mojave regions!).
    let mut local_nodes: HashSet<PortalNode> = HashSet::new();
    local_nodes.insert(anchor_node);
    for hop in portal_graph.outgoing(anchor_node) {
        if anchor_scene.is_interior || horiz_dist(anchor_pos, hop.door_pos) <= 8500.0 {
            local_nodes.insert(hop.to_node);
        }
    }
    // If anchor is an interior, also include interiors adjacent to its exterior hub within 5000u!
    if anchor_scene.is_interior {
        let hubs: Vec<(PortalNode, Vec3)> = portal_graph
            .outgoing(anchor_node)
            .iter()
            .map(|h| (h.to_node, h.dest_pos))
            .collect();
        for (hub, hub_pos) in hubs {
            for hop in portal_graph.outgoing(hub) {
                if horiz_dist(hub_pos, hop.door_pos) <= 5500.0 {
                    local_nodes.insert(hop.to_node);
                }
            }
        }
    }

    // Gather candidate persistent actors in this local neighborhood + any already in `world_actors`.
    let mut candidates: Vec<u32> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    for (&aid, meta) in &esm.persistent_actors {
        if rpg.dead_actors.contains(&aid) || !rpg.is_ref_enabled(esm, aid) {
            continue;
        }
        let Some(home_node) = PortalNode::from_owner(esm, meta.home_owner) else {
            continue;
        };
        let in_neighborhood = if local_nodes.contains(&home_node) {
            match home_node {
                PortalNode::InteriorCell(_) => true,
                PortalNode::Worldspace(_) => {
                    let ref_pt = if anchor_scene.is_interior {
                        portal_graph
                            .outgoing(anchor_node)
                            .first()
                            .map(|h| h.dest_pos)
                            .unwrap_or(anchor_pos)
                    } else {
                        anchor_pos
                    };
                    horiz_dist(ref_pt, Vec3::from_array(meta.home_pos)) <= 6500.0
                }
            }
        } else {
            false
        };
        if in_neighborhood && seen.insert(aid) {
            candidates.push(aid);
        }
    }
    for &aid in rpg.world_actors.placements.keys() {
        if !rpg.dead_actors.contains(&aid)
            && rpg.is_ref_enabled(esm, aid)
            && seen.insert(aid)
        {
            candidates.push(aid);
        }
    }

    let mut moved = 0usize;
    for aid in candidates {
        // Don't pull active player followers/teammates away from the Courier!
        if rpg.player_teammates.contains(&aid) {
            continue;
        }
        if rpg
            .world_actors
            .get(aid)
            .map(|p| p.is_following_player || p.is_dead)
            .unwrap_or(false)
        {
            continue;
        }
        let Some(meta) = esm.persistent_actors.get(&aid) else {
            continue;
        };
        let pkg_ids = esm.resolve_actor_packages(meta.base_id, meta.is_creature);
        if pkg_ids.is_empty() {
            continue;
        }

        // Determine actor's current node & cell
        let (cur_node, cur_cell_id, cur_pos) = if let Some(pl) = rpg.world_actors.get(aid) {
            let n = PortalNode::from_cell_id(esm, pl.cell_id)
                .or_else(|| PortalNode::from_owner(esm, meta.home_owner));
            let Some(n) = n else { continue };
            (n, pl.cell_id, Vec3::from_array(pl.pos))
        } else {
            let Some(n) = PortalNode::from_owner(esm, meta.home_owner) else {
                continue;
            };
            let (cid, _, _) = describe_owner_at_pos(esm, meta.home_owner, meta.home_pos);
            (n, cid, Vec3::from_array(meta.home_pos))
        };

        let race_id = esm.npcs.get(&meta.base_id).and_then(|n| n.race_id);
        let mut cond_ctx = rpg.build_condition_context_for_actor(
            esm,
            meta.base_id,
            race_id,
            meta.is_creature,
            Some(cur_cell_id),
        );
        cond_ctx.speaker_ref_id = aid;

        // Check override package (script slot 0xFF10) first, then ordered `PKID` schedule.
        let override_pid = rpg
            .script_locals
            .get(&(aid, 0xFF10))
            .map(|&v| v as u32)
            .filter(|&id| id != 0);

        let chosen_pack = override_pid
            .and_then(|pid| esm.packages.get(&pid))
            .or_else(|| {
                pkg_ids.iter().find_map(|&pid| {
                    let pack = esm.packages.get(&pid)?;
                    if !pack.schedule.is_active_at_hour(game_hour) {
                        return None;
                    }
                    if !eval_conditions_with_esm(&pack.conditions, &cond_ctx, esm) {
                        return None;
                    }
                    Some(pack)
                })
            });

        let Some(pack) = chosen_pack else {
            continue;
        };
        if !matches!(
            pack.package_type,
            PACK_TYPE_TRAVEL
                | PACK_TYPE_EAT
                | PACK_TYPE_SLEEP
                | PACK_TYPE_SANDBOX
                | PACK_TYPE_FLEE_NOT_COMBAT
                | PACK_TYPE_DIALOGUE
        ) {
            continue;
        }
        let Some(dest) = portal_graph.resolve_package_destination(pack, esm) else {
            continue;
        };
        if dest.node == cur_node {
            continue;
        }
        // Only transition if a real `XTEL` portal path exists in `CellPortalGraph`!
        let Some(path) = portal_graph.find_portal_path_nodes(cur_node, dest.node, Some(cur_pos), dest.pos)
        else {
            continue;
        };
        let Some(last_hop) = path.last() else {
            continue;
        };
        let target_pos = dest.pos.unwrap_or(last_hop.dest_pos);
        let hp = rpg
            .world_actors
            .get(aid)
            .map(|p| p.hp)
            .unwrap_or_else(|| {
                esm.npcs
                    .get(&meta.base_id)
                    .map(|n| (n.base_health as f32).clamp(25.0, 500.0))
                    .unwrap_or(80.0)
            });
        rpg.world_actors.record(ActorWorldPlacement {
            actor_ref_id: aid,
            base_id: meta.base_id,
            is_creature: meta.is_creature,
            edid: meta.edid.clone(),
            cell_id: if dest.cell_id != 0 {
                dest.cell_id
            } else {
                last_hop.dest_cell_id
            },
            cell_name: if !dest.cell_name.is_empty() {
                dest.cell_name
            } else {
                last_hop.dest_cell_name.clone()
            },
            world_edid: if !dest.world_edid.is_empty() {
                dest.world_edid
            } else {
                last_hop.dest_world_edid.clone()
            },
            pos: target_pos.to_array(),
            yaw_rad: last_hop.dest_yaw_rad,
            active_pack_id: override_pid,
            is_following_player: false,
            is_dead: false,
            hp,
        });
        moved += 1;
    }

    moved
}

/// Extract `(cell_form_id, cell_name, world_edid)` from a loaded `Scene`.
pub fn scene_cell_identity(scene: &Scene, esm: &EsmIndex) -> (u32, String, String) {
    let cid = scene
        .cell_form_id
        .or_else(|| {
            if scene.is_interior {
                esm.find_interior_cell(&scene.name).map(|c| c.form_id)
            } else {
                esm.default_world().map(|w| w.form_id)
            }
        })
        .unwrap_or(0);
    let world_edid = if scene.is_interior {
        String::new()
    } else {
        scene
            .cell_form_id
            .and_then(|id| esm.world_for_cell_id(id))
            .or_else(|| esm.default_world())
            .map(|w| w.edid.clone())
            .unwrap_or_default()
    };
    (cid, scene.name.clone(), world_edid)
}

fn snap_to_scene_ground(scene: &Scene, p: Vec3) -> Vec3 {
    if let Some((gz, _)) = scene
        .collider
        .ground_height_below(p.x, p.y, p.z + 96.0, 260.0)
    {
        return Vec3::new(p.x, p.y, gz);
    }
    if let Some(tz) = scene.collider.terrain().sample(p.x, p.y) {
        if (tz - p.z).abs() < 320.0 {
            return Vec3::new(p.x, p.y, tz);
        }
    }
    p
}

#[cfg(test)]
pub(crate) use tests::make_two_interior_esm;

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::{CellMeta, DoorPortalRecord, WorldMeta};

    const WASTELAND_NV_WORLD_ID: u32 = 0x000D_A726;
    use std::path::PathBuf;

    pub(crate) fn make_two_interior_esm() -> EsmIndex {
        let doc_cell = CellMeta {
            form_id: 0x0010_4C18,
            edid: "GSDocMitchellHouse".into(),
            full_name: "Doc Mitchell's House".into(),
            is_interior: true,
            flags: 1,
            water_height: None,
            grid: None,
            lighting: None,
            world_form_id: None,
            child_grup: None,
            overlay_child_grups: Vec::new(),
            owner_id: None,
            owner_rank: None,
            music_type_id: None,
            lighting_template_id: None,
            inherit_flags: 0,
            water_id: None,
            region_ids: Vec::new(),
            image_space_id: None,
            encounter_zone_id: None,
            acoustic_space_id: None,
            ref_count: 0,
        };
        let saloon_cell = CellMeta {
            form_id: 0x0010_6185,
            edid: "GSProspectorSaloonInterior".into(),
            full_name: "Prospector Saloon".into(),
            is_interior: true,
            flags: 1,
            water_height: None,
            grid: None,
            lighting: None,
            world_form_id: None,
            child_grup: None,
            overlay_child_grups: Vec::new(),
            owner_id: None,
            owner_rank: None,
            music_type_id: None,
            lighting_template_id: None,
            inherit_flags: 0,
            water_id: None,
            region_ids: Vec::new(),
            image_space_id: None,
            encounter_zone_id: None,
            acoustic_space_id: None,
            ref_count: 0,
        };
        let gs_ext = CellMeta {
            form_id: 0x000D_A7E7,
            edid: "Goodsprings".into(),
            full_name: "Goodsprings".into(),
            is_interior: false,
            flags: 0,
            water_height: None,
            grid: Some((-18, 0)),
            lighting: None,
            world_form_id: Some(WASTELAND_NV_WORLD_ID),
            child_grup: None,
            overlay_child_grups: Vec::new(),
            owner_id: None,
            owner_rank: None,
            music_type_id: None,
            lighting_template_id: None,
            inherit_flags: 0,
            water_id: None,
            region_ids: Vec::new(),
            image_space_id: None,
            encounter_zone_id: None,
            acoustic_space_id: None,
            ref_count: 0,
        };
        let mut grid_index = HashMap::new();
        grid_index.insert((-18, 0), 0);
        let wasteland = WorldMeta {
            form_id: WASTELAND_NV_WORLD_ID,
            edid: "WastelandNV".into(),
            full_name: "Mojave Wasteland".into(),
            music_type_id: None,
            persistent_grup: None,
            cells: vec![gs_ext],
            grid_index,
            ..WorldMeta::default()
        };

        let mut door_owners = HashMap::new();
        // Doc interior door (0xD001) <-> Doc exterior door (0xD002)
        door_owners.insert(0xD001, DoorOwner::Interior { cell_idx: 0 });
        door_owners.insert(0xD002, DoorOwner::World { world_idx: 0 });
        // Saloon exterior door (0xD003) <-> Saloon interior door (0xD004)
        door_owners.insert(0xD003, DoorOwner::World { world_idx: 0 });
        door_owners.insert(0xD004, DoorOwner::Interior { cell_idx: 1 });

        let door_portals = vec![
            DoorPortalRecord {
                door_ref_id: 0xD001,
                source_owner: DoorOwner::Interior { cell_idx: 0 },
                source_pos: [100.0, 200.0, 0.0],
                dest_door_ref_id: 0xD002,
                dest_pos: [-72500.0, 1200.0, 8800.0],
                dest_rot: [0.0, 0.0, 0.5],
                flags: 0,
            },
            DoorPortalRecord {
                door_ref_id: 0xD002,
                source_owner: DoorOwner::World { world_idx: 0 },
                source_pos: [-72500.0, 1200.0, 8800.0],
                dest_door_ref_id: 0xD001,
                dest_pos: [100.0, 200.0, 0.0],
                dest_rot: [0.0, 0.0, 0.0],
                flags: 0,
            },
            DoorPortalRecord {
                door_ref_id: 0xD003,
                source_owner: DoorOwner::World { world_idx: 0 },
                source_pos: [-73200.0, 1800.0, 8750.0],
                dest_door_ref_id: 0xD004,
                dest_pos: [-200.0, -250.0, 3456.0],
                dest_rot: [0.0, 0.0, 1.2],
                flags: 0,
            },
            DoorPortalRecord {
                door_ref_id: 0xD004,
                source_owner: DoorOwner::Interior { cell_idx: 1 },
                source_pos: [-200.0, -250.0, 3456.0],
                dest_door_ref_id: 0xD003,
                dest_pos: [-73200.0, 1800.0, 8750.0],
                dest_rot: [0.0, 0.0, 2.0],
                flags: 0,
            },
        ];

        EsmIndex::from_parts(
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
            vec![doc_cell, saloon_cell],
            vec![wasteland],
            door_owners,
            None,
            None,
        )
        .with_door_portals(door_portals)
    }

    #[test]
    fn cell_portal_graph_finds_two_hop_interior_to_interior_route_via_exterior() {
        let esm = make_two_interior_esm();
        let graph = CellPortalGraph::from_esm(&esm);
        assert_eq!(graph.edge_count(), 4);

        let path = graph
            .find_portal_path(0x0010_4C18, 0x0010_6185, &esm)
            .expect("Doc's House -> Saloon must resolve in 2 hops via WastelandNV");
        assert_eq!(path.len(), 2);
        assert_eq!(path[0].door_ref_id, 0xD001);
        assert_eq!(path[0].to_node, PortalNode::Worldspace(WASTELAND_NV_WORLD_ID));
        assert_eq!(path[0].dest_cell_name, "Goodsprings");
        assert_eq!(path[1].door_ref_id, 0xD003);
        assert_eq!(path[1].to_node, PortalNode::InteriorCell(0x0010_6185));
        assert_eq!(path[1].dest_cell_name, "GSProspectorSaloonInterior");
    }

    #[test]
    fn world_actor_registry_tracks_and_filters_actor_placements() {
        let mut reg = WorldActorRegistry::new();
        reg.record(ActorWorldPlacement {
            actor_ref_id: 0x0010_4C68,
            base_id: 0x0010_4C67,
            is_creature: false,
            edid: "GSJoeCobbREF".into(),
            cell_id: 0x000D_A7E7,
            cell_name: "Goodsprings".into(),
            world_edid: "WastelandNV".into(),
            pos: [-73200.0, 1800.0, 8750.0],
            yaw_rad: 1.5,
            active_pack_id: Some(0x0010_663E),
            is_following_player: false,
            is_dead: false,
            hp: 95.0,
        });
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.get(0x0010_4C68).unwrap().cell_name, "Goodsprings");
    }

    #[test]
    fn cell_portal_graph_multi_world_bfs() {
        let mut graph = CellPortalGraph::new();
        let w_main = PortalNode::Worldspace(0x0001_0000);
        let w_fs_n = PortalNode::Worldspace(0x0002_0000);
        let w_fs_s = PortalNode::Worldspace(0x0003_0000);
        let w_strip = PortalNode::Worldspace(0x0004_0000);
        let i_l38 = PortalNode::InteriorCell(0x0005_0000);
        let w_l38 = PortalNode::Worldspace(0x0006_0000);
        let link = |g: &mut CellPortalGraph, id: u32, a: PortalNode, b: PortalNode, wname: &str| {
            g.add_edge(PortalHop {
                door_ref_id: id,
                door_pos: Vec3::ZERO,
                from_node: a,
                to_node: b,
                dest_door_ref_id: id + 1,
                dest_cell_id: id + 2,
                dest_cell_name: wname.into(),
                dest_world_edid: wname.into(),
                dest_pos: Vec3::ZERO,
                dest_yaw_rad: 0.0,
            });
            g.add_edge(PortalHop {
                door_ref_id: id + 1,
                door_pos: Vec3::ZERO,
                from_node: b,
                to_node: a,
                dest_door_ref_id: id,
                dest_cell_id: id + 3,
                dest_cell_name: "Back".into(),
                dest_world_edid: "Back".into(),
                dest_pos: Vec3::ZERO,
                dest_yaw_rad: 0.0,
            });
        };
        link(&mut graph, 0x100, w_main, w_fs_n, "FreesideNorthWorld");
        link(&mut graph, 0x200, w_fs_n, w_fs_s, "FreesideWorld");
        link(&mut graph, 0x300, w_fs_s, w_strip, "TheStripWorldNew");
        link(&mut graph, 0x400, w_strip, i_l38, "");
        link(&mut graph, 0x500, i_l38, w_l38, "Lucky38World");

        assert_eq!(graph.worldspace_nodes().len(), 5);
        let path = graph
            .find_portal_path_nodes(w_main, w_l38, None, None)
            .expect("multi-world path must resolve in 5 hops");
        assert_eq!(path.len(), 5);
        assert_eq!(path.last().unwrap().to_node, w_l38);
    }
}
