//! The guard checks weapons at the entrance. Both hotel doors return the
//! contents of this locker. The office meeting uses a separate source.
use super::View;
use openbryo_world::{rpg::InventoryItem, script::get_quest_var};
use std::collections::BTreeMap;

const CHECKROOM: u32 = 0x12795c;
const CASINO: u32 = 0x10c721;

#[derive(Default)]
pub(super) struct Checkroom {
    // Form ID → (deposited quantity, player quantity immediately before release).
    held: BTreeMap<u32, (u32, u32)>,
}

impl Checkroom {
    pub(super) fn observe(&mut self, v: &View<'_>, frame: u64) -> Result<usize, String> {
        let rows = v.rpg.container_contents.get(&CHECKROOM);
        let count = rows.map_or(0, Vec::len);
        if self.held.is_empty() && rows.is_none_or(|items| items.iter().all(|it| it.count == 0)) {
            return Ok(count);
        }
        let admitted = get_quest_var(v.esm, v.rpg, CASINO, "iInGomorrah")
            .ok_or("Missing Gomorrah entrance state")?;
        let outside = v.world.is_some_and(|w| !w.scene.is_interior);
        self.sample(frame, admitted, outside, rows.map(Vec::as_slice), |id| {
            v.rpg.item_count(id)
        })?;
        Ok(count)
    }

    fn sample(
        &mut self,
        frame: u64,
        admitted: f32,
        outside: bool,
        rows: Option<&[InventoryItem]>,
        carried: impl Fn(u32) -> u32,
    ) -> Result<(), String> {
        let items = rows.ok_or("Missing Gomorrah checkroom during custody")?;
        if admitted == 0. {
            if items.iter().any(|it| it.count != 0) {
                return Err("Gomorrah released the player with checked weapons still held".into());
            }
            for (&id, &(qty, before)) in &self.held {
                if before.checked_add(qty) != Some(carried(id)) {
                    return Err(format!("Gomorrah did not return {id:08X} × {qty} on exit"));
                }
            }
            println!(
                "[omertas] f={frame} locker={CHECKROOM:08X} returned={:X?}",
                self.held
            );
            self.held.clear();
            return Ok(());
        }
        if outside || !matches!(admitted, 1. | 2.) {
            return Err(format!(
                "Unresolved Gomorrah checkroom on departure, admission={admitted}"
            ));
        }
        if self.held.is_empty() {
            for it in items.iter().filter(|it| it.count > 0) {
                let entry = self.held.entry(it.form_id).or_default();
                entry.0 = entry
                    .0
                    .checked_add(it.count)
                    .ok_or("Invalid checkroom count")?;
                entry.1 = carried(it.form_id);
            }
            println!(
                "[omertas] f={frame} locker={CHECKROOM:08X} held={:X?}",
                self.held
            );
            return Ok(());
        }
        if items
            .iter()
            .any(|it| it.count > 0 && !self.held.contains_key(&it.form_id))
        {
            return Err("Gomorrah checkroom acquired an unexpected weapon".into());
        }
        // Account for duplicate stacks and any legitimate new copies picked
        // up inside. A pre-existing copy cannot substitute for a returned one.
        for (&id, (qty, before)) in &mut self.held {
            let still_held: u64 = items
                .iter()
                .filter(|it| it.form_id == id)
                .map(|it| u64::from(it.count))
                .sum();
            if still_held != u64::from(*qty) {
                return Err(format!("Gomorrah locker changed {id:08X} before release"));
            }
            *before = carried(id);
        }
        Ok(())
    }
}

#[test]
fn the_hotel_exit_must_return_every_checked_copy_once() {
    let items = [
        InventoryItem::new(11, 1),
        InventoryItem::new(11, 2),
        InventoryItem::new(12, 1),
    ];
    let mut locker = Checkroom::default();
    locker.sample(1, 2., false, Some(&items), |_| 0).unwrap();
    assert_eq!(locker.held.len(), 2);
    // Another copy is acquired in the office.
    locker
        .sample(2, 2., false, Some(&items), |id| u32::from(id == 11))
        .unwrap();
    let restored = |id| if id == 11 { 4 } else { 1 };
    let extra = [
        InventoryItem::new(11, 3),
        InventoryItem::new(12, 1),
        InventoryItem::new(13, 1),
    ];
    assert!(locker.sample(3, 2., false, Some(&extra), restored).is_err());
    assert!(locker.sample(3, 1., true, Some(&items), restored).is_err());
    assert!(locker
        .sample(3, 2., false, Some(&items[..1]), restored)
        .is_err());
    assert!(locker.sample(3, 0., true, Some(&items), restored).is_err());
    assert!(locker.sample(3, 0., true, None, restored).is_err());
    assert!(locker.sample(3, 0., true, Some(&[]), |_| 3).is_err());
    assert!(locker.sample(3, 0., true, Some(&[]), |_| 4).is_err());
    locker.sample(3, 0., true, Some(&[]), restored).unwrap();
    assert!(locker.held.is_empty());
}
