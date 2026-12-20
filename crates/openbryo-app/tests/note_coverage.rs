//! Full-world note coverage. Discover the source placements independently of
//! the packer and only decode the installed cells that should contain paper.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::scene::CellTarget;
use std::{collections::BTreeSet, env};

#[test]
#[ignore = "requires OPENBRYO_SOURCE_DATA and a fresh full standalone OPENBRYO_DATA"]
fn all_modeled_notes_survive_full_world_packing() {
    let raw = Vfs::open(env::var_os("OPENBRYO_SOURCE_DATA").unwrap()).unwrap();
    let source = EsmIndex::open(raw.find_plugin("FalloutNV.esm").unwrap()).unwrap();
    let pack = PackedDataset::try_open(env::var_os("OPENBRYO_DATA").unwrap())
        .unwrap()
        .unwrap();
    let installed = pack.load_esm_index().unwrap();
    let mut ids = BTreeSet::new();
    let mut bases = BTreeSet::new();
    let mut interiors = 0;
    let mut exterior_tiles = 0;
    let mut hidden = 0;
    let interiors_src = source.interior_cells.iter().map(|c| ("", c));
    let tiles = source.worlds.iter().flat_map(|w| {
        w.cells
            .iter()
            .filter(|c| c.grid.is_some())
            .map(move |c| (w.edid.as_str(), c))
    });
    for (world, cell) in interiors_src.chain(tiles) {
        // The source index counts REFR headers, including disabled placements.
        // A terrain-only cell cannot own a note. Unknown counts still need a scan.
        if !cell.is_populated_or_unknown() {
            continue;
        }
        let refs: Vec<_> = source
            .load_cell_meta_contents(cell)
            .unwrap_or_else(|e| panic!("source {world} CELL {:08X}: {e}", cell.form_id))
            .refrs
            .into_iter()
            .filter(|r| {
                source.is_note(r.base_id)
                    && source
                        .base_objects
                        .get(&r.base_id)
                        .is_some_and(|b| b.model.is_some())
            })
            .collect();
        if refs.is_empty() {
            continue;
        }
        let target = if let Some((x, y)) = cell.grid {
            exterior_tiles += 1;
            CellTarget::Grid(x, y)
        } else {
            interiors += 1;
            CellTarget::Name(cell.edid.clone())
        };
        let entry = pack
            .find_cell_for_target(world, &target)
            .expect("missing cell with note");
        let scene = pack.load_scene_entry(entry).unwrap();
        assert_eq!(scene.cell_form_id, Some(cell.form_id), "{}", entry.key);
        for placement in refs {
            let id = placement.form_id;
            assert!(ids.insert(id), "duplicate source reference {id:08X}");
            bases.insert(placement.base_id);
            let mut matches = scene.world_items.iter().filter(|it| it.form_id == id);
            let item = matches
                .next()
                .unwrap_or_else(|| panic!("{} lacks {id:08X}", entry.key));
            assert!(matches.next().is_none(), "duplicate pickup {id:08X}");
            assert_eq!(item.base_id, placement.base_id, "{id:08X}");
            assert_eq!(
                item.owner_id,
                placement.owner_id.or(cell.owner_id),
                "{id:08X}"
            );
            assert_eq!(item.pos.to_array(), placement.pos, "{id:08X}");
            assert!(installed.is_note(item.base_id));
            assert!(
                item.aabb.is_valid() && item.batches.iter().any(|b| !b.indices.is_empty()),
                "{id:08X}"
            );
            let disabled = source.initially_disabled_refs.contains(&id);
            assert_eq!(
                installed.initially_disabled_refs.contains(&id),
                disabled,
                "{id:08X}"
            );
            hidden += usize::from(disabled);
        }
    }
    println!(
        "{} notes, {} bases, {interiors} interiors, {exterior_tiles} tiles, {hidden} hidden",
        ids.len(),
        bases.len()
    );
    assert_eq!(
        (ids.len(), bases.len(), interiors, exterior_tiles),
        (52, 50, 29, 5)
    );
    for id in [0x142dce, 0xf95c7] {
        assert!(ids.contains(&id) && installed.initially_disabled_refs.contains(&id));
    }
}
