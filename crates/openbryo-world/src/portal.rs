//! Generic Cross-Cell NPC Portal Navigation (`CellPortalGraph`) & Persistent
//! `WorldActorRegistry` for zero-glue interior ↔ exterior door transitions,
//! time-skip Radiant AI scheduling, and seamless companion portal following.

use std::collections::{HashMap, HashSet, VecDeque};

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    DoorOwner, EsmIndex, PackageRecord, PlacedActor, PACK_TYPE_ACCOMPANY,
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

impl PortalHop {
    /// Authored XLOC is available for loaded doors. Script locks and disabled
    /// links also apply to unloaded hops in the offscreen simulation.
    pub(crate) fn available(&self, scene: &Scene, esm: &EsmIndex, rpg: &RpgState) -> bool {
        self.available_for_actor(0, 0, scene, esm, rpg)
    }

    /// Same as `available`, but allows an NPC carrying a door's authored `XLOC` key
    /// (such as Colonel Moore after `VHDColonelMooreREF.additem VHDKimballVisitKey 1`)
    /// to pass through that keyed door.
    pub(crate) fn available_for_actor(
        &self,
        actor_ref_id: u32,
        actor_base_id: u32,
        scene: &Scene,
        esm: &EsmIndex,
        rpg: &RpgState,
    ) -> bool {
        let id = self.door_ref_id;
        let lock = scene.doors.iter().find(|d| d.form_id == id).and_then(|d| d.lock);
        let passable_lock = match rpg.effective_lock(id, lock) {
            None => true,
            Some(l) if actor_ref_id != 0 => l
                .key_form_id
                .is_some_and(|k| rpg.actor_has_item(esm, actor_ref_id, actor_base_id, k)),
            Some(_) => false,
        };
        !rpg.disabled_path_links.contains(&id)
            && !rpg.destroyed_refs.contains(&id)
            && rpg.is_ref_enabled(esm, id)
            && rpg.is_ref_enabled(esm, self.dest_door_ref_id)
            && passable_lock
    }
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
        if !scene.is_interior {
            self.capture_actor_positions(scene, runtimes, esm, false);
        }
    }

    /// Saving also captures actors still walking inside their home cells and
    /// tracked interior actors between door transitions. Work on the save copy.
    pub(crate) fn capture_actor_positions(
        &mut self, scene: &Scene, runtimes: &[ActorRuntime], esm: &EsmIndex, saving: bool,
    ) {
        use crate::streaming::world_pos_to_grid;
        let Some(node) = scene.cell_form_id.and_then(|id| PortalNode::from_cell_id(esm, id)) else { return };
        let owner = match node {
            PortalNode::Worldspace(id) if !scene.is_interior => {
                let Some(world_idx) = esm.worlds.iter().position(|w| w.form_id == id) else { return };
                DoorOwner::World { world_idx }
            }
            PortalNode::InteriorCell(id) if scene.is_interior && saving => {
                let Some(cell_idx) = esm.interior_cells.iter().position(|c| c.form_id == id) else { return };
                DoorOwner::Interior { cell_idx }
            }
            _ => return,
        };
        for (a, rt) in scene.actors.iter().zip(runtimes) {
            let pos = rt.pos.to_array();
            if a.form_id == 0 || rt.form_id != a.form_id || !rt.is_alive_active()
                || !rt.hp.is_finite() || !rt.yaw_rad.is_finite() || !pos.iter().all(|x| x.is_finite())
            {
                continue;
            }
            let active_pack_id = if let Some(old) = self.get(a.form_id) {
                if old.is_dead || old.base_id != a.base_id
                    || PortalNode::from_cell_id(esm, old.cell_id) != Some(node)
                {
                    continue;
                }
                old.active_pack_id
            } else {
                // During streaming keep native actors only after crossing a tile boundary.
                // Untracked followers may also have a non-persistent home reference.
                if !rt.following_player {
                    let Some(meta) = esm.persistent_actors.get(&a.form_id) else { continue };
                    if meta.base_id != a.base_id || PortalNode::from_owner(esm, meta.home_owner) != Some(node)
                        || (!saving && world_pos_to_grid(meta.home_pos[0], meta.home_pos[1]) == world_pos_to_grid(pos[0], pos[1]))
                        || (saving && rt.hp == rt.max_hp && rt.pos == a.transform.translation)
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
    recent: VecDeque<u32>,
    geometry_bytes: usize,
}

impl ActorTemplateCache {
    pub fn new() -> Self {
        Self::default()
    }

    // Keep one geometry copy per reference. The active scene and authoritative
    // placements are independent of this optional cache, so a miss can reload
    // from the raw or packed source. Bound both the payload and entry overhead.
    const MAX_GEOMETRY: usize = crate::streaming::MAX_NIF_CACHE_BYTES;
    const MAX_ENTRIES: usize = 128;

    fn geometry_size(a: &ActorInstance) -> usize {
        use std::mem::size_of_val;
        let mut bytes = size_of_val(a);
        for b in &a.batches {
            bytes += size_of_val(b) + size_of_val(&b.vertices[..]) + size_of_val(&b.indices[..]);
        }
        if let Some(rig) = &a.skin_rig {
            bytes += size_of_val(&rig.skeleton.nodes[..]);
            for b in &rig.batch_rigs {
                bytes += size_of_val(b) + size_of_val(&b.bones[..]) + size_of_val(&b.bone_node_indices[..])
                    + size_of_val(&b.src_positions[..]) + size_of_val(&b.src_normals[..])
                    + size_of_val(&b.bone_indices[..]) + size_of_val(&b.bone_weights[..])
                    + size_of_val(&b.body_part_mask[..]);
            }
        }
        bytes
    }

    pub fn geometry_bytes(&self) -> usize {
        self.geometry_bytes
    }

    pub fn absorb_scene(&mut self, scene: &Scene) {
        for a in &scene.actors {
            if self.by_ref.get(&a.form_id).is_some_and(|prev| prev.base_id == a.base_id) {
                self.recent.retain(|&id| id != a.form_id);
                self.recent.push_back(a.form_id);
            } else {
                self.insert(a.clone());
            }
        }
    }

    pub fn insert(&mut self, actor: ActorInstance) {
        let id = actor.form_id;
        if let Some(old) = self.by_ref.remove(&id) {
            self.geometry_bytes -= Self::geometry_size(&old);
            self.recent.retain(|&old_id| old_id != id);
        }
        let cost = Self::geometry_size(&actor);
        if cost > Self::MAX_GEOMETRY {
            return;
        }
        while self.geometry_bytes + cost > Self::MAX_GEOMETRY || self.recent.len() >= Self::MAX_ENTRIES {
            let Some(old_id) = self.recent.pop_front() else { break };
            if let Some(old) = self.by_ref.remove(&old_id) {
                self.geometry_bytes -= Self::geometry_size(&old);
            }
        }
        self.geometry_bytes += cost;
        self.recent.push_back(id);
        self.by_ref.insert(id, actor);
    }

    pub fn get_for_placement(&self, placement: &ActorWorldPlacement) -> Option<ActorInstance> {
        if let Some(mut inst) = self.by_ref.get(&placement.actor_ref_id).cloned() {
            reposition_actor_instance(&mut inst, Vec3::from_array(placement.pos), placement.yaw_rad);
            return Some(inst);
        }
        if let Some(mut inst) = self.recent.iter().rev().filter_map(|id| self.by_ref.get(id))
            .find(|a| a.base_id == placement.base_id && a.is_creature == placement.is_creature).cloned()
        {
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

/// A patrol's first PLDT marker can be inside the loaded tiles while its
/// persistent ACHR/ACRE belongs to an adjacent tile. Match the raw scene
/// loader without reading a whole extra ring of baked cells. Only resolve
/// meshes after checking world, reference, schedule and waypoint.
pub fn include_streamed_patrols(
    scene: &mut Scene,
    streamer: &crate::streaming::WorldStreamer,
    esm: &EsmIndex,
    state: Option<&RpgState>,
    vfs: Option<&Vfs>,
    mut packed_actor: impl FnMut(u32, u32) -> Option<ActorInstance>,
) {
    use crate::streaming::world_pos_to_grid;
    use openbryo_formats::esm::PACK_TYPE_PATROL;
    let Some(world) = esm.find_world(&streamer.world_edid) else { return };
    let (cx, cy) = streamer.center_grid;
    let mut pending = Vec::new();
    for (&id, meta) in &esm.persistent_actors {
        let DoorOwner::World { world_idx } = meta.home_owner else { continue };
        let [x, y, _] = meta.home_pos;
        let (gx, gy) = world_pos_to_grid(x, y);
        if gx.abs_diff(cx).max(gy.abs_diff(cy)) != streamer.radius.max(0) as u32 + 1
            || esm.worlds.get(world_idx).map(|w| w.form_id) != Some(world.form_id)
            || scene.actors.iter().any(|a| a.form_id == id)
        {
            continue;
        }
        let pack = if let Some(rpg) = state {
            if !rpg.is_ref_enabled(esm, id)
                || rpg.dead_actors.contains(&id)
                || rpg.world_actors.get(id).is_some()
                || rpg.companions.is_companion(id)
            {
                continue;
            }
            let race = esm.npcs.get(&meta.base_id).and_then(|n| n.race_id);
            let home_cell = world.grid_index.get(&(gx, gy)).map(|&i| world.cells[i].form_id);
            crate::radiant::scheduled_package(
                esm,
                rpg,
                rpg.game_hour,
                id,
                meta.base_id,
                race,
                meta.is_creature,
                home_cell,
                None,
            )
        } else {
            // Unbound scenes supply actor templates. PKID conditions are evaluated
            // when the scene is bound to the live state, just as for native actors.
            if !esm.is_ref_initially_enabled(id) {
                continue;
            }
            esm.resolve_actor_packages(meta.base_id, meta.is_creature)
                .into_iter()
                .filter_map(|pid| esm.packages.get(&pid))
                .find(|p| p.package_type == PACK_TYPE_PATROL)
        };
        let Some(loc) = pack
            .filter(|p| p.package_type == PACK_TYPE_PATROL)
            .and_then(|p| p.location)
            .filter(|l| l.loc_type == 0)
        else {
            continue;
        };
        let Some(marker) = scene.markers.iter().find(|m| m.form_id == loc.loc_id) else { continue };
        if state.is_some_and(|rpg| !rpg.is_ref_enabled(esm, loc.loc_id)) {
            continue;
        }
        pending.push((id, meta, marker.pos));
    }
    pending.sort_unstable_by_key(|p| p.0);
    for (id, meta, pos) in pending {
        let actor = if let Some(vfs) = vfs {
            let [x, y, _] = meta.home_pos;
            let Some(mut placed) = esm
                .load_persistent_in_bounds(world, x - 1.0, x + 1.0, y - 1.0, y + 1.0)
                .ok()
                .and_then(|c| c.actors.into_iter().find(|a| a.form_id == id))
            else {
                continue;
            };
            placed.pos = pos.to_array();
            build_actor_instances_for_level(
                vfs,
                esm,
                &[placed],
                scene.collider.terrain(),
                state.map_or(1, |rpg| rpg.level),
            )
            .into_iter()
            .next()
        } else {
            packed_actor(id, meta.base_id)
        };
        if let Some(mut a) = actor.filter(|a| a.form_id == id && !a.initially_dead) {
            reposition_actor_instance(&mut a, snap_to_scene_ground(scene, pos), meta.home_rot_z);
            scene.actors.push(a);
        }
    }
    scene.stats.actors_loaded = scene.actors.len();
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
    packed_fallback: F,
) -> (usize, usize)
where
    F: FnMut(u32, u32) -> Option<ActorInstance>,
{
    templates.absorb_scene(scene);

    let mut suppressed = 0usize;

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

    let spawned = append_arrivals(scene, esm, rpg, templates, vfs, packed_fallback);
    (suppressed, spawned)
}

/// Materialize missing placements only. Existing runtime, dialogue, and combat
/// indices must stay valid when a script moves an off-screen actor into this cell.
fn append_arrivals(
    scene: &mut Scene, esm: &EsmIndex, rpg: &RpgState, templates: &mut ActorTemplateCache,
    vfs: Option<&Vfs>, mut packed_fallback: impl FnMut(u32, u32) -> Option<ActorInstance>,
) -> usize {
    let mut spawned = 0usize;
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
    spawned
}

/// Append arrivals without reinitializing the other actors in a live scene.
#[allow(clippy::too_many_arguments)]
pub fn materialize_script_arrivals(
    scene: &mut Scene, esm: &EsmIndex, rpg: &RpgState, templates: &mut ActorTemplateCache,
    vfs: Option<&Vfs>, packed_fallback: impl FnMut(u32, u32) -> Option<ActorInstance>,
    runtimes: &mut Vec<ActorRuntime>, radiant: &mut crate::radiant::RadiantAiState,
) -> usize {
    let first = scene.actors.len();
    debug_assert_eq!(first, runtimes.len());
    let count = append_arrivals(scene, esm, rpg, templates, vfs, packed_fallback);
    if count != 0 {
        runtimes.extend(ActorRuntime::from_scene_actors(&scene.actors[first..], rpg));
        for (idx, a) in scene.actors.iter().enumerate().skip(first) {
            radiant.push_actor(idx, a.form_id, a.transform.translation);
        }
        restore_arrivals(scene, rpg, runtimes, radiant, first);
    }
    count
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
    restore_arrivals(scene, rpg, runtimes, radiant, 0);
}

fn restore_arrivals(
    scene: &Scene, rpg: &RpgState, runtimes: &mut [ActorRuntime],
    radiant: &mut crate::radiant::RadiantAiState, first: usize,
) {
    for (i, (a, rt)) in scene.actors.iter().zip(runtimes.iter_mut()).enumerate().skip(first) {
        let placement = rpg.world_actors.get(a.form_id);
        if let Some(pl) = placement {
            rt.pos = a.transform.translation;
            rt.yaw_rad = pl.yaw_rad;
            if pl.is_dead || rpg.dead_actors.contains(&a.form_id) {
                rt.state = ActorAiState::Dead;
                rt.hp = 0.0;
            } else if pl.hp > 0.0 && rt.state != ActorAiState::Dead {
                rt.hp = pl.hp.min(rt.max_hp);
            }
            rt.update_aabb_public(a);
        }
        rt.following_player = rt.is_alive_active() && rt.unconscious_timer <= 0.0
            && rpg.follows_player(a.form_id);
        if !rt.following_player && rt.state == ActorAiState::Follow {
            rt.state = ActorAiState::Idle;
        }
        let package = crate::radiant::script_package(rpg, a.form_id)
            .or_else(|| placement.and_then(|p| p.active_pack_id));
        radiant.set_override_package(i, package);
    }
}

/// Cache the actual waiting point, including health and yaw. The most recent
/// door landing may be several cells away by the time the order is given.
pub fn record_companion_position(
    scene: &Scene,
    esm: &EsmIndex,
    rpg: &mut RpgState,
    idx: usize,
    rt: &ActorRuntime,
) {
    let Some(a) = scene.actors.get(idx) else { return };
    if !rt.is_alive_active() || !rpg.companions.is_companion(a.form_id) {
        return;
    }
    let (cell_id, cell_name, world_edid) = scene_cell_identity(scene, esm);
    rpg.world_actors.record(ActorWorldPlacement {
        actor_ref_id: a.form_id,
        base_id: a.base_id,
        is_creature: a.is_creature,
        edid: a.edid.clone(),
        cell_id,
        cell_name,
        world_edid,
        pos: rt.pos.to_array(),
        yaw_rad: rt.yaw_rad,
        active_pack_id: crate::radiant::script_package(rpg, a.form_id),
        is_following_player: rt.following_player,
        is_dead: false,
        hp: rt.hp,
    });
}

/// Transfer active teammates and their follow chains through a door or between worldspaces.
/// Returns the references moved into the destination scene.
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
    // Door travel, fast travel and cross-space teleports have already loaded
    // the destination. Even the first follower's PACK must observe the transfer.
    rpg.begin_player_space_entry();
    templates.absorb_scene(from_scene);

    // Resolve the active package even before the first AI tick after a load.
    // Keep reference targets separate from ObjectID (base form) targets.
    let mut refs = HashSet::from([PLAYER_REF_ID]);
    let mut bases = HashSet::from([crate::polish::PLAYER_BASE_ID]);
    let mut departing = Vec::new();
    let mut dependents = Vec::new();
    for (i, (a, rt)) in from_scene.actors.iter().zip(from_runtimes).enumerate() {
        let id = a.form_id;
        let companion = rpg.companions.get(id);
        if !rt.is_alive_active()
            || rt.unconscious_timer > 0.0
            || rt.hostile
            || rpg.dead_actors.contains(&id)
            || !rpg.is_ref_enabled(esm, id)
            || companion.is_some_and(|c| c.stance_wait || c.is_unconscious() || c.hp <= 0.0)
        {
            continue;
        }
        if rpg.follows_player(id)
            || (rt.following_player && !rpg.script_locals.contains_key(&(id, 0xFF17)))
        {
            departing.push((i, true));
            refs.insert(id);
            bases.insert(a.base_id);
        } else if let Some(target) = from_radiant
            .select_active_package(i, rpg.game_hour, a, from_scene, esm, rpg)
            .filter(|p| matches!(p.package_type, PACK_TYPE_FOLLOW | PACK_TYPE_ACCOMPANY))
            .and_then(|p| p.target)
        {
            dependents.push((i, target));
        }
    }
    // A companion outside the streamed grid can catch up, but never revive
    // a dead or inactive actor that was explicitly skipped above.
    let mut extra = Vec::new();
    for c in &rpg.companions.active {
        if c.stance_wait
            || c.is_unconscious()
            || c.hp <= 0.0
            || from_scene.actors.iter().any(|a| a.form_id == c.ref_id)
            || !rpg.is_ref_enabled(esm, c.ref_id)
            || rpg.dead_actors.contains(&c.ref_id)
            || rpg.world_actors.get(c.ref_id).is_some_and(|p| p.is_dead)
        {
            continue;
        }
        extra.push(c);
        refs.insert(c.ref_id);
        bases.insert(c.base_id);
    }
    // Fixed point handles chains in either actor order. Unconnected cycles stay put.
    loop {
        let before = departing.len();
        dependents.retain(|&(i, target)| {
            let follows = match target.target_type {
                0 => refs.contains(&target.target_id),
                1 => bases.contains(&target.target_id),
                _ => false,
            };
            if follows && target.target_id != 0 {
                let a = &from_scene.actors[i];
                refs.insert(a.form_id);
                bases.insert(a.base_id);
                // Package followers must resume their own package, not a permanent Follow override.
                departing.push((i, false));
            }
            !follows
        });
        if departing.len() == before {
            break;
        }
    }
    if departing.is_empty() && extra.is_empty() {
        return Vec::new();
    }
    let mut nav = NavMeshGraph::from_records(&dest_scene.navmeshes);
    nav.disabled_navmeshes.clone_from(&rpg.disabled_navmeshes);
    nav.disabled_path_links.clone_from(&rpg.disabled_path_links);
    let (cell_id, cell_name, world_edid) = scene_cell_identity(dest_scene, esm);
    let mut transferred = Vec::new();
    let mut occupied = vec![dest_player_pos];
    let loaded = departing.into_iter().map(|(idx, direct)| {
        let a = &from_scene.actors[idx];
        (
            a.form_id,
            a.base_id,
            a.is_creature,
            &a.edid,
            from_runtimes[idx].hp,
            direct,
            from_radiant.override_package(idx),
        )
    });
    let unloaded =
        extra.into_iter().map(|c| (c.ref_id, c.base_id, c.is_non_humanoid, &c.edid, c.hp, true, None));
    for (id, base_id, is_creature, edid, hp, direct, package) in loaded.chain(unloaded) {
        let landed = follower_landing(dest_scene, &nav, dest_player_pos, dest_player_yaw_rad, &occupied);
        occupied.push(landed);
        rpg.world_actors.record(ActorWorldPlacement {
            actor_ref_id: id,
            base_id,
            is_creature,
            edid: edid.clone(),
            cell_id,
            cell_name: cell_name.clone(),
            world_edid: world_edid.clone(),
            pos: landed.to_array(),
            yaw_rad: dest_player_yaw_rad,
            active_pack_id: package.or_else(|| crate::radiant::script_package(rpg, id)),
            is_following_player: direct,
            is_dead: false,
            hp,
        });
        transferred.push(id);
    }
    transferred
}

/// Prefer nearby connected floor on the player's side of the doorway. Never
/// project a follower onto a remote island, another storey, or through a wall.
fn follower_landing(scene: &Scene, nav: &NavMeshGraph, player: Vec3, yaw: f32, occupied: &[Vec3]) -> Vec3 {
    use crate::physics::{PLAYER_RADIUS, PLAYER_STAND_HEIGHT, PLAYER_STEP_HEIGHT};
    let heading = if scene.is_interior { yaw } else { yaw + std::f32::consts::PI };
    let start = nav.find_nearest_triangle(player).map(|(_, p)| p);
    for radius in [76.0, 124.0, 180.0] {
        for turn in [0.6, -0.6, 1.4, -1.4, 0.0, 2.2, -2.2, std::f32::consts::PI] {
            let (dx, dy) = (heading + turn).sin_cos();
            let desired = player.add(Vec3::new(dx * radius, dy * radius, 0.0));
            let p = if let Some(anchor) = start {
                let Some((_, p)) = nav.find_nearest_triangle(desired) else { continue };
                if horiz_dist(p, desired) > 44.0
                    || (p.z - player.z).abs() > 48.0
                    || !nav.find_path(anchor, p).last().is_some_and(|q| q.sub(p).length() < 8.0)
                {
                    continue;
                }
                p
            } else if let Some((z, _)) = scene.collider.ground_height_below(
                desired.x,
                desired.y,
                player.z + PLAYER_STEP_HEIGHT,
                72.0,
            ) {
                Vec3::new(desired.x, desired.y, z)
            } else {
                continue;
            };
            if occupied.iter().any(|&other| horiz_dist(other, p) < PLAYER_RADIUS * 2.0)
                || scene
                    .collider
                    .ceiling_height_above_capsule(
                        p.x,
                        p.y,
                        PLAYER_RADIUS,
                        p.z + 4.0,
                        PLAYER_STAND_HEIGHT - 4.0,
                    )
                    .is_some()
                || horiz_dist(
                    p,
                    scene.collider.resolve_capsule_horizontal(
                        p,
                        PLAYER_RADIUS,
                        PLAYER_STAND_HEIGHT,
                        PLAYER_STEP_HEIGHT,
                    ),
                ) > 1.0
            {
                continue;
            }
            let delta = p.sub(player);
            if scene
                .collider
                .raycast_distance(
                    player.add(Vec3::new(0.0, 0.0, 64.0)),
                    delta.normalize_or_z(),
                    delta.length(),
                )
                .is_none()
            {
                return p;
            }
        }
    }
    // No supported slot: use the actual landing and let actor separation run.
    player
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

    let anchor_tiles = if !anchor_scene.is_interior {
        Some(anchor_scene.collider.terrain().cells())
    } else {
        None
    };

    // Gather candidate persistent actors in this local neighborhood + any already in `world_actors`
    // + off-screen travelers in the same worldspace whose `PACK_TYPE_TRAVEL` marker falls inside
    // the loaded exterior tiles of `anchor_scene`.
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
        let travelling_into_anchor = !in_neighborhood
            && home_node == anchor_node
            && anchor_tiles.is_some_and(|tiles| {
                !tiles.is_empty()
                    && esm
                        .resolve_actor_packages(meta.base_id, meta.is_creature)
                        .into_iter()
                        .chain(crate::radiant::script_package(rpg, aid))
                        .any(|pid| {
                            esm.packages.get(&pid).is_some_and(|p| {
                                p.package_type == PACK_TYPE_TRAVEL
                                    && p.location.is_some_and(|l| {
                                        l.loc_type == 0
                                            && esm.persistent_positions.get(&l.loc_id).is_some_and(
                                                |pos| {
                                                    let g = crate::streaming::world_pos_to_grid(
                                                        pos[0], pos[1],
                                                    );
                                                    tiles.contains_key(&g)
                                                },
                                            )
                                    })
                            })
                        })
            });
        if (in_neighborhood || travelling_into_anchor) && seen.insert(aid) {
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
        if rpg.player_teammates.contains(&aid) || rpg.companions.is_companion(aid) {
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
        let override_pid = crate::radiant::script_package(rpg, aid);
        let chosen_pack = crate::radiant::scheduled_package(esm, rpg, game_hour, aid,
            meta.base_id, race_id, meta.is_creature, Some(cur_cell_id), override_pid);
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
            // Same-worldspace off-screen `PACK_TYPE_TRAVEL`: when an actor is off-screen
            // outside the newly loaded exterior tiles and their active travel destination
            // sits inside those loaded tiles (>1 cell away), advance them cleanly into the
            // destination tile so `reconcile_scene_actors` spawns them and Radiant AI runs
            // the package's `OnEnd` script (e.g. Cato arriving in the Hoover Dam crowd).
            if pack.package_type != PACK_TYPE_TRAVEL || cur_node != anchor_node {
                continue;
            }
            let Some(tiles) = anchor_tiles.filter(|t| !t.is_empty()) else {
                continue;
            };
            let Some(target_pos) = dest.pos else {
                continue;
            };
            let cur_grid = crate::streaming::world_pos_to_grid(cur_pos.x, cur_pos.y);
            let dest_grid = crate::streaming::world_pos_to_grid(target_pos.x, target_pos.y);
            if tiles.contains_key(&cur_grid)
                || !tiles.contains_key(&dest_grid)
                || horiz_dist(cur_pos, target_pos) <= 4096.0
            {
                continue;
            }
            let world_idx = match cur_node {
                PortalNode::Worldspace(wid) => esm.worlds.iter().position(|w| w.form_id == wid),
                _ => None,
            };
            let Some(world_idx) = world_idx else { continue };
            let (cell_id, cell_name, world_edid) =
                describe_owner_at_pos(esm, DoorOwner::World { world_idx }, target_pos.to_array());
            let hp = rpg
                .world_actors
                .get(aid)
                .map(|p| p.hp)
                .unwrap_or_else(|| {
                    esm.actor_base_profile(meta.base_id)
                        .map(|p| crate::combat::actor_max_health(Some(esm), &p, rpg.level))
                        .unwrap_or(0.0)
                });
            rpg.world_actors.record(ActorWorldPlacement {
                actor_ref_id: aid,
                base_id: meta.base_id,
                is_creature: meta.is_creature,
                edid: meta.edid.clone(),
                cell_id,
                cell_name,
                world_edid,
                pos: target_pos.to_array(),
                yaw_rad: 0.0,
                active_pack_id: override_pid,
                is_following_player: false,
                is_dead: false,
                hp,
            });
            moved += 1;
            continue;
        }
        // Only transition if a real `XTEL` portal path exists in `CellPortalGraph`!
        let Some(path) = portal_graph.find_portal_path_nodes(cur_node, dest.node, Some(cur_pos), dest.pos)
        else {
            continue;
        };
        if !path.iter().all(|hop| hop.available(anchor_scene, esm, rpg)) {
            continue;
        }
        let Some(last_hop) = path.last() else {
            continue;
        };
        let target_pos = dest.pos.unwrap_or(last_hop.dest_pos);
        let hp = rpg
            .world_actors
            .get(aid)
            .map(|p| p.hp)
            .unwrap_or_else(|| {
                esm.actor_base_profile(meta.base_id)
                    .map(|p| crate::combat::actor_max_health(Some(esm), &p, rpg.level))
                    .unwrap_or(0.0) // unknown means use the built instance's health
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
        .ground_height_below(p.x, p.y, p.z + crate::physics::PLAYER_STEP_HEIGHT, 96.0)
    {
        return Vec3::new(p.x, p.y, gz);
    }
    if let Some(tz) = scene.collider.terrain().sample(p.x, p.y) {
        if (tz - p.z).abs() < 64.0 {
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

    #[test]
    fn offscreen_same_worldspace_travel_advances_into_loaded_exterior_tiles() {
        use crate::physics::SpatialCollider;
        use crate::scene::{CameraSpawn, SceneStats};
        use crate::terrain::TerrainHeightMap;
        use openbryo_formats::esm::{
            NpcRecord, PackageLocation, PackageRecord, PackageSchedule, PersistentActorMeta,
        };
        let mut esm = make_two_interior_esm();
        let actor_ref = 0x0013_F372;
        let actor_base = 0x0013_F371;
        let pack_id = 0x0013_F376;
        let dest_marker = 0x0013_F379;
        let home_pos = [58_094.0, 7_143.0, 5_071.0]; // tile (14, 1)
        let dest_pos = [67_518.0, 21_661.0, 4_510.0]; // tile (16, 5)
        esm.persistent_positions.insert(dest_marker, dest_pos);
        esm.door_owners
            .insert(dest_marker, DoorOwner::World { world_idx: 0 });
        esm.packages.insert(
            pack_id,
            PackageRecord {
                form_id: pack_id,
                edid: "TestCrowdTravel".into(),
                package_type: PACK_TYPE_TRAVEL,
                flags: 0,
                schedule: PackageSchedule::default(),
                location: Some(PackageLocation {
                    loc_type: 0,
                    loc_id: dest_marker,
                    radius: 0,
                }),
                target: None,
                conditions: Vec::new(),
                on_begin_script: None,
                on_end_script: None,
                on_change_script: None,
            },
        );
        esm.npcs.insert(
            actor_base,
            NpcRecord {
                form_id: actor_base,
                edid: "TestTraveler".into(),
                full_name: "Traveler".into(),
                race_id: None,
                voice_type_id: None,
                template_id: None,
                hair_id: None,
                hair_color: None,
                eyes_id: None,
                head_parts: Vec::new(),
                skeleton_model: None,
                is_female: false,
                acbs_flags: 0,
                services: 0,
                level: 10,
                base_health: 100,
                aggression: 0,
                inventory: Vec::new(),
                item_counts: Vec::new(),
                factions: Vec::new(),
                packages: vec![pack_id],
                script_id: None,
                combat_style_id: None,
                class_id: None,
                starts_dead: false,
                repair_skill: 0,
                fggs: None,
                fgga: None,
                fgts: None,
                stats: Default::default(),
            },
        );
        esm.persistent_actors.insert(
            actor_ref,
            PersistentActorMeta {
                ref_id: actor_ref,
                base_id: actor_base,
                is_creature: false,
                edid: "TestTravelerREF".into(),
                home_owner: DoorOwner::World { world_idx: 0 },
                home_pos,
                home_rot_z: 0.0,
            },
        );

        let graph = CellPortalGraph::from_esm(&esm);
        let mut terrain = TerrainHeightMap::default();
        // Load a 3x3 exterior grid centered on (16, 4) — includes (16, 5), excludes (14, 1).
        for gx in 15..=17 {
            for gy in 3..=5 {
                terrain.insert(gx, gy, vec![4_450.0; 33 * 33]);
            }
        }
        let mut collider = SpatialCollider::default();
        collider.set_terrain(terrain);
        let anchor = Scene {
            name: "HooverDamExt".into(),
            display_name: "HooverDamExt".into(),
            cell_form_id: Some(WASTELAND_NV_WORLD_ID),
            cell_owner_id: None,
            encounter_zone_id: None,
            acoustic_space_id: None,
            is_interior: false,
            sun_dir: Vec3::Z,
            sun_color: [1.0; 3],
            ambient_color: [0.5; 3],
            sky_color: [0.5; 3],
            ground_color: [0.3; 3],
            fog_color: [0.5; 3],
            fog_near: 100.0,
            fog_far: 2000.0,
            batches: Vec::new(),
            point_lights: Vec::new(),
            doors: Vec::new(),
            swing_doors: Vec::new(),
            actors: Vec::new(),
            world_items: Vec::new(),
            containers: Vec::new(),
            activators: Vec::new(),
            terminals: Vec::new(),
            furniture: Vec::new(),
            target_bottles: Vec::new(),
            navmeshes: Vec::new(),
            markers: Vec::new(),
            triggers: Vec::new(),
            sound_emitters: Vec::new(),
            grass_patches: Vec::new(),
            particle_emitters: Vec::new(),
            placed_explosives: Vec::new(),
            building_footprints: Vec::new(),
            water: None,
            extra_water_planes: Vec::new(),
            collider,
            default_camera: CameraSpawn {
                pos: Vec3::new(66_193.0, 20_029.0, 4_465.0),
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };

        let mut rpg = RpgState::new_game(&esm);
        let moved = simulate_scheduled_portal_transitions(12.0, &anchor, &graph, &esm, &mut rpg);
        assert_eq!(moved, 1);
        let pl = rpg
            .world_actors
            .get(actor_ref)
            .expect("offscreen traveler must advance into loaded destination tile");
        assert_eq!(pl.pos, dest_pos);
    }
}
