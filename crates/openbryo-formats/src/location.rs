//! Spatial queries for placed references. Two interiors have unrelated local coordinates.
use crate::esm::{DoorOwner, EsmIndex};
use std::collections::HashMap;

/// Most exterior cells are unnamed. Keep just their sorted IDs to distinguish
/// a known unnamed CELL from an unresolved form without a full scan per query.
pub(crate) struct CellEdids {
    named: HashMap<u32, Box<str>>,
    unnamed: Vec<u32>,
}

impl EsmIndex {
    fn cell_edid(&self, id: u32) -> Option<&str> {
        let index = self.cell_edids.get_or_init(|| {
            let mut named = HashMap::new();
            let mut unnamed = Vec::new();
            let exterior = self.worlds.iter().flat_map(|w| &w.cells);
            for cell in self.interior_cells.iter().chain(exterior) {
                if cell.edid.is_empty() {
                    unnamed.push(cell.form_id);
                } else {
                    named.insert(cell.form_id, Box::from(cell.edid.as_str()));
                }
            }
            unnamed.sort_unstable();
            CellEdids { named, unnamed }
        });
        index.named.get(&id).map(Box::as_ref)
            .or_else(|| index.unnamed.binary_search(&id).is_ok().then_some(""))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReferenceLocation {
    pub cell: Option<u32>,
    pub world: Option<u32>,
    pub position: Option<[f32; 3]>,
}

impl ReferenceLocation {
    pub fn at(
        esm: Option<&EsmIndex>,
        cell: Option<u32>,
        world: Option<u32>,
        position: Option<[f32; 3]>,
    ) -> Self {
        let position = position.filter(|p| p.iter().all(|v| v.is_finite()));
        let world = world.filter(|&id| id != 0);
        let mut cell = cell.filter(|&id| id != 0 && Some(id) != world);
        if let (Some(esm), Some(world), Some([x, y, _])) = (esm, world, position) {
            // A loaded exterior can span more than the player's central tile.
            if let Some(w) = esm.find_world_by_id(world) {
                let grid = ((x / 4096.0).floor() as i32, (y / 4096.0).floor() as i32);
                cell = w
                    .grid_index
                    .get(&grid)
                    .and_then(|&idx| w.cells.get(idx))
                    .map(|c| c.form_id);
            }
        }
        Self {
            cell,
            world,
            position,
        }
    }

    /// Position from a persistent actor or a named REFR, including activators and markers.
    pub fn authored(esm: &EsmIndex, id: u32) -> Option<Self> {
        let actor = esm.persistent_actors.get(&id);
        let owner = actor
            .map(|a| a.home_owner)
            .or_else(|| esm.door_owners.get(&id).copied())?;
        let pos = actor
            .map(|a| a.home_pos)
            .or_else(|| esm.persistent_positions.get(&id).copied());
        let (cell, world) = match owner {
            DoorOwner::Interior { cell_idx } => {
                (Some(esm.interior_cells.get(cell_idx)?.form_id), None)
            }
            DoorOwner::World { world_idx } => (None, Some(esm.worlds.get(world_idx)?.form_id)),
        };
        Some(Self::at(Some(esm), cell, world, pos))
    }

    pub fn recorded(esm: &EsmIndex, id: u32, world_edid: &str, pos: [f32; 3]) -> Self {
        let world = if world_edid.is_empty() {
            None
        } else {
            esm.find_world(world_edid).map(|w| w.form_id)
        };
        Self::at(Some(esm), Some(id), world, Some(pos))
    }

    pub fn is_interior(self) -> Option<bool> {
        (self.cell.is_some() || self.world.is_some()).then_some(self.world.is_none())
    }

    /// GetInCell takes a CELL whose EDID is a case-insensitive prefix of
    /// the actual cell's EDID. This includes named exterior grid tiles. An
    /// empty EDID can match its own FormID only, never a whole worldspace.
    pub fn in_cell(self, esm: Option<&EsmIndex>, requested: u32) -> Option<bool> {
        let current = self.cell.filter(|&id| id != 0)?;
        if requested == 0 { return None; }
        if current == requested { return Some(true); }
        let index = esm?;
        let prefix = index.cell_edid(requested)?;
        let actual = index.cell_edid(current)?;
        Some(!prefix.is_empty() && actual.as_bytes().get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix.as_bytes())))
    }

    /// GetInCellParam compares the selected reference's exact cell. Preserve
    /// unknown results for missing cells so `== 0` cannot pass accidentally.
    pub fn in_cell_param(self, esm: Option<&EsmIndex>, requested: u32) -> Option<bool> {
        let current = self.cell.filter(|&id| id != 0)?;
        if requested == 0 { return None; }
        if current == requested { return Some(true); }
        if let Some(index) = esm {
            index.cell_edid(requested)?;
            index.cell_edid(current)?;
        }
        Some(false)
    }

    pub fn in_world(self, world: u32) -> Option<bool> {
        if world == 0 || (self.world.is_none() && self.cell.is_none()) {
            return None;
        }
        Some(self.world == Some(world))
    }

    pub fn distance(self, other: Self) -> Option<f32> {
        // Keep the engine's distant result for known disjoint spaces. A missing
        // reference or a missing coordinate within the same space is unavailable.
        let disjoint = match (self.world, other.world) {
            (Some(a), Some(b)) => a != b,
            (None, None) => matches!((self.cell, other.cell), (Some(a), Some(b)) if a != b),
            (Some(_), None) => other.cell.is_some(),
            (None, Some(_)) => self.cell.is_some(),
        };
        if disjoint {
            return Some(1_000_000.0);
        }
        let (a, b) = (self.position?, other.position?);
        let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        let distance = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        distance.is_finite().then_some(distance)
    }
}
