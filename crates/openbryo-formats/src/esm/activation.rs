//! FNV ACTI water links and authored activation IDLE conditions. The reference
//! comes from the live use event. WNAM always belongs to that reference's base.
use super::*;
use crate::factions::ItemUse;

#[derive(Default)]
pub struct ActivationData {
    /// A present ACTI without WNAM is a known dry object. No entry is unknown.
    pub activators: HashMap<u32, Option<u32>>,
    /// An empty list is unconditional. A missing list cannot select an IDLE.
    pub idle_conditions: HashMap<u32, Vec<Condition>>,
    branch: OnceLock<Option<WaterBranch>>,
}

impl ActivationData {
    /// The optional pack companion needs only the authored activation group.
    /// Omitted guards cannot be mistaken for unconditional fallback leaves.
    pub fn water_idle_ids(&self, idles: &HashMap<u32, IdleRecord>) -> Vec<u32> {
        let mut ids = Vec::new();
        if let Some(branch) = self
            .branch
            .get_or_init(|| WaterBranch::find(idles, &self.idle_conditions))
        {
            ids.push(branch.root);
            ids.extend_from_slice(&branch.actions);
            ids.extend_from_slice(&branch.leaves);
            ids.sort_unstable();
        }
        ids
    }

    pub(super) fn invalidate_branch(&mut self) {
        self.branch.take();
    }

    pub(super) fn read_activator(&mut self, id: u32, body: &[u8], remap: Option<&FormIdRemapper>) {
        let mut water = None;
        let mut replace = remap.is_none();
        let mut subs = SubrecordIter::new(body);
        let mut end = 0;
        while let Some((sig, data)) = subs.next() {
            end = subs.pos;
            match &sig {
                // Text-only overlays leave the existing association alone.
                b"OBND" | b"MODL" => replace = true,
                b"WNAM" if data.len() == 4 && water.is_none() => {
                    let raw = u32_le(data);
                    water = Some(remap.map_or(raw, |rm| rm.remap(raw)));
                }
                b"WNAM" => {
                    self.activators.remove(&id);
                    return;
                }
                _ => {}
            }
        }
        if end != body.len() || body.is_empty() {
            self.activators.remove(&id);
        } else if replace || water.is_some() {
            self.activators.insert(id, water.filter(|&w| w != 0));
        }
    }
}

impl EsmIndex {
    pub fn is_water_object(
        &self,
        event: &ItemUse,
        enabled: &HashSet<u32>,
        disabled: &HashSet<u32>,
        destroyed: &HashSet<u32>,
    ) -> Option<bool> {
        let reference = event.activation_ref?;
        if !event.activated
            || reference == 0
            || self.base_objects.contains_key(&reference)
            || destroyed.contains(&reference)
            || !self.is_ref_enabled_with_overrides(reference, enabled, disabled)
            || self.base_objects.get(&event.base)?.sig != *b"ACTI"
        {
            return None;
        }
        match self.activation.activators.get(&event.base)? {
            Some(id) => self
                .waters
                .get(id)
                .filter(|record| *id != 0 && record.form_id == *id)
                .map(|_| true),
            None => Some(false),
        }
    }

    /// The authored activation family has an activation root, ordered action
    /// branches, then camera-specific leaves. Do not run unrelated idle trees.
    pub fn water_activation_idle(&self, ctx: &ConditionContext) -> Option<&IdleRecord> {
        let branch = self
            .activation
            .branch
            .get_or_init(|| WaterBranch::find(&self.idles, &self.activation.idle_conditions))
            .as_ref()?;
        let matches = |id| {
            let rows = self.activation.idle_conditions.get(&id)?;
            // Distinguish a failed guard from an unavailable one. In particular
            // an unknown camera must never select the unconditional sibling.
            let mut group = Some(false);
            for c in rows {
                if group != Some(true) {
                    group = match eval_condition_with_esm(c, ctx, self) {
                        Some(false) => group,
                        result => result,
                    };
                }
                if !c.is_or() {
                    if group != Some(true) {
                        return group;
                    }
                    group = Some(false);
                }
            }
            (!rows.last().is_some_and(Condition::is_or)).then_some(true)
        };
        if !matches(branch.root)? {
            return None;
        }
        for &id in &branch.actions {
            if matches(id)? {
                if id != branch.water {
                    return None;
                }
                for &leaf in &branch.leaves {
                    if matches(leaf)? {
                        let idle = self.idles.get(&leaf)?;
                        let path = idle.kf_path.as_deref()?;
                        return (!idle.edid.is_empty()
                            && path.to_ascii_lowercase().ends_with(".kf"))
                        .then_some(idle);
                    }
                }
                break;
            }
        }
        None
    }
}

struct WaterBranch {
    root: u32,
    water: u32,
    actions: Vec<u32>,
    leaves: Vec<u32>,
}

impl WaterBranch {
    fn find(idles: &HashMap<u32, IdleRecord>, rows: &HashMap<u32, Vec<Condition>>) -> Option<Self> {
        let guarded = |id, func| {
            rows.get(&id)
                .is_some_and(|cs| cs.iter().any(|c| c.func_id == func))
        };
        let mut candidates = idles.values().filter_map(|idle| {
            let parent = idle.parent_id?;
            (guarded(idle.form_id, CTDA_IS_WATER_OBJECT)
                && guarded(parent, CTDA_GET_USED_ITEM_ACTIVATE)
                && idles.get(&parent)?.parent_id.is_none())
            .then_some((parent, idle.form_id))
        });
        let (root, water) = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        // Consume every sibling exactly once. Forks, cycles and missing links
        // must not reorder the fallback by HashMap iteration order.
        let children = |parent| {
            let mut next = HashMap::new();
            for idle in idles.values().filter(|r| r.parent_id == Some(parent)) {
                if !rows.contains_key(&idle.form_id)
                    || next.insert(idle.prev_sibling_id, idle.form_id).is_some()
                {
                    return None;
                }
            }
            let mut ids = Vec::new();
            while !next.is_empty() {
                ids.push(next.remove(&ids.last().copied())?);
            }
            Some(ids)
        };
        Some(Self {
            root,
            water,
            actions: children(root)?,
            leaves: children(water)?,
        })
    }
}
