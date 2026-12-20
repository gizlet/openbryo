//! Isolated source and standalone load checks. An elevated CELL water value
//! shouldn't put the visitor underwater in a dry office, even in older bakes.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::scene::{load_scene, CellTarget, Scene};

// Compare all placements including separate PWAT volumes. A re-bake can drop
// an invalid primary plane before serialization, while an older installation
// has to discard it during load. The two paths should agree either way.
#[test]
#[ignore = "requires the original OPENBRYO_SOURCE_DATA and full standalone OPENBRYO_DATA"]
fn every_interior_water_plane_matches_the_original_scene_after_loading() {
    let raw = Vfs::open(std::env::var_os("OPENBRYO_SOURCE_DATA").unwrap()).unwrap();
    let esm = EsmIndex::open(raw.find_plugin("FalloutNV.esm").unwrap()).unwrap();
    let ds = PackedDataset::try_open(std::env::var_os("OPENBRYO_DATA").unwrap())
        .unwrap()
        .unwrap();
    let placed = |s: &Scene| {
        let mut rows: Vec<_> = s
            .extra_water_planes
            .iter()
            .map(|p| {
                (
                    p.water_id,
                    [p.height, p.min_x, p.min_y, p.max_x, p.max_y].map(f32::to_bits),
                )
            })
            .collect();
        rows.sort_unstable();
        rows
    };
    let mut checked = 0;
    let mut volumes = 0;
    let mut removed = Vec::new();
    for cell in &esm.interior_cells {
        let Some(height) = esm.resolve_cell_water_height(cell, None) else {
            continue;
        };
        let name = &cell.edid;
        let target = CellTarget::Name(name.clone());
        let source = load_scene(&raw, &esm, "WastelandNV", &target, 0).unwrap();
        let packed = ds
            .try_load_scene("WastelandNV", &target)
            .unwrap()
            .unwrap_or_else(|| panic!("missing interior {name}"));
        assert_eq!(packed.cell_form_id, Some(cell.form_id), "{name}");
        assert_eq!(source.cell_form_id, packed.cell_form_id, "{name}");
        let primary = |scene: &Scene| scene.water.map(|p| (p.height, p.water_id));
        assert_eq!(primary(&source), primary(&packed), "{name}");
        assert_eq!(placed(&source), placed(&packed), "{name}");
        if let Some(water) = source.water {
            assert_eq!(water.height, height, "{name}");
        } else {
            removed.push(name.as_str());
        }
        volumes += source.extra_water_planes.len();
        checked += 1;
    }
    removed.sort_unstable();
    println!(
        "Checked {checked} interior elevations and {volumes} placed volumes, removed {removed:?}"
    );
    assert_eq!(checked, 37);
    assert_eq!(
        removed,
        [
            "2ETopsBennysFloor",
            "2ETopsPresidentialSuite",
            "3CBSCave2",
            "3CBSCave3",
            "3CBSRecreationOffice",
            "3CBoatRentals",
            "CampSearchlightHiddenCave",
            "HooverDamIntPowerPlant01",
            "HooverDamIntPowerPlant01b",
        ]
    );
}

#[test]
#[ignore = "requires raw OPENBRYO_SOURCE_DATA and full standalone OPENBRYO_DATA"]
fn reject_overhead_planes_without_drying_the_cisterns_or_sewers() {
    let raw = Vfs::open(std::env::var_os("OPENBRYO_SOURCE_DATA").unwrap()).unwrap();
    let esm = EsmIndex::open(raw.find_plugin("FalloutNV.esm").unwrap()).unwrap();
    let ds = PackedDataset::try_open(std::env::var_os("OPENBRYO_DATA").unwrap())
        .unwrap()
        .unwrap();
    for (name, dry) in [
        ("HooverDamIntPowerPlant01", true),
        ("HooverDamIntPowerPlant01b", true),
        ("2ETopsBennysFloor", true),
        ("2ETopsPresidentialSuite", true),
        ("1ECisternA", false),
        ("1ECisternB", false),
        ("1ECisternC", false),
        ("OVNorthSewers01", false),
        ("JacobstownNightstalkerCave", false),
    ] {
        let cell = esm.find_interior_cell(name).unwrap();
        let height = esm
            .resolve_cell_water_height(cell, None)
            .expect("source CELL water height");
        let target = CellTarget::Name(name.into());
        let original = load_scene(&raw, &esm, "WastelandNV", &target, 0).unwrap();
        let packed = ds.try_load_scene("WastelandNV", &target).unwrap().unwrap();
        for scene in [&original, &packed] {
            assert_eq!(
                scene.water.map(|w| w.height),
                (!dry).then_some(height),
                "{name}"
            );
            if dry {
                for door in &scene.doors {
                    assert!(
                        scene.water_at(door.pos.x, door.pos.y).is_none(),
                        "wet entrance in {name}"
                    );
                }
            } else {
                assert!(
                    !scene.extra_water_planes.is_empty(),
                    "missing placed water in {name}"
                );
                assert_eq!(
                    scene.water.unwrap().water_id,
                    esm.resolve_cell_water_id(cell, None)
                );
            }
        }
        println!(
            "{name} source height={height:.1} dry={dry} explicit planes={}",
            packed.extra_water_planes.len()
        );
    }
}
