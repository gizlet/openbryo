//! Isolated source and standalone load checks. An elevated CELL water value
//! shouldn't put the visitor underwater in a dry office, even in older bakes.
use openbryo_formats::{bsa::Vfs, esm::EsmIndex};
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::scene::{load_scene, CellTarget};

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
