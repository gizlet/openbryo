//! A DIAL can reference another topic's INFO under QSTI with INFC and an
//! optional signed INFX. Keep the original INFO and speaker index unique.
use super::{
    reorder_topic_infos_by_pnam, DialogueDatabase, EsmIndex, FormIdRemapper, SubrecordIter,
};
use crate::{FormatError, Result};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedInfo {
    /// DIAL's QSTI selects the list in which INFX is interpreted. The INFO
    /// keeps its own quest, CTDAs, flags, voice identity and result scripts.
    pub quest_id: u32,
    pub info_id: u32,
    /// Zero-based position. Absent or negative positions append in source order.
    pub index: i32,
}

#[derive(Clone, Debug, Default)]
pub struct SharedInfos {
    links: BTreeMap<u32, Vec<SharedInfo>>,
    topics_by_info: HashMap<usize, Vec<u32>>,
}

impl DialogueDatabase {
    pub fn shared_infos(&self) -> &BTreeMap<u32, Vec<SharedInfo>> {
        &self.shared.links
    }

    /// Includes the canonical topic once, followed by any additional topics.
    pub fn topics_for_info(&self, idx: usize) -> impl Iterator<Item = u32> + '_ {
        self.infos.get(idx).map(|i| i.dial_id).into_iter().chain(
            self.shared
                .topics_by_info
                .get(&idx)
                .into_iter()
                .flatten()
                .copied(),
        )
    }

    pub(super) fn read_shared_infos(
        &mut self,
        topic: u32,
        body: &[u8],
        ids: Option<&FormIdRemapper>,
    ) {
        let mut quest = 0;
        let mut links = Vec::new();
        let mut pending = None;
        for (sig, data) in SubrecordIter::new(body) {
            let previous = pending.take();
            let Ok(bytes) = <[u8; 4]>::try_from(data) else {
                quest = 0;
                continue;
            };
            let raw = u32::from_le_bytes(bytes);
            let form = || ids.map_or(raw, |map| map.remap(raw));
            match &sig {
                b"QSTI" | b"QSTR" => {
                    let id = form();
                    // A patch can change just one quest's memberships or only
                    // update the prompt without changing any memberships.
                    if let Some(old) = self.shared.links.get_mut(&topic) {
                        old.retain(|link| link.quest_id != id);
                    }
                    quest = if &sig == b"QSTI" { id } else { 0 };
                }
                b"INFC" if quest != 0 && raw != 0 => {
                    pending = Some(links.len());
                    links.push(SharedInfo {
                        quest_id: quest,
                        info_id: form(),
                        index: -1,
                    });
                }
                b"INFX" => {
                    if let Some(i) = previous {
                        links[i].index = i32::from_le_bytes(bytes);
                    }
                }
                _ => quest = 0,
            }
        }
        if !links.is_empty() {
            self.shared.links.entry(topic).or_default().extend(links);
        }
    }

    /// A deleted or overridden alias must never erase another topic's INFO.
    /// Strip derived memberships before modifying the native lists in a plugin.
    pub(super) fn detach_shared_infos(&mut self) {
        for topic in self.shared.links.keys() {
            if let Some(list) = self.topic_infos.get_mut(topic) {
                list.retain(|&i| self.infos[i].dial_id == *topic);
            }
        }
        self.shared.topics_by_info.clear();
    }

    pub(super) fn remove_shared_topic(&mut self, topic: u32) {
        self.shared.links.remove(&topic);
    }

    /// Resolve after all child groups are loaded, including forward references.
    /// Index only live native members, since deleted INFO slots remain allocated.
    pub(super) fn attach_shared_infos(&mut self) {
        if self.shared.links.is_empty() {
            return;
        }
        let by_id: HashMap<_, _> = self
            .topic_infos
            .values()
            .flatten()
            .map(|&i| (self.infos[i].form_id, i))
            .collect();
        let mut links = std::mem::take(&mut self.shared.links);
        links.retain(|&topic, entries| {
            if !self.topics.contains_key(&topic) {
                return false;
            }
            let mut seen = HashSet::new();
            entries.retain(|link| {
                by_id
                    .get(&link.info_id)
                    .is_some_and(|&idx| self.infos[idx].dial_id != topic && seen.insert(idx))
            });
            if entries.is_empty() {
                return false;
            }
            reorder_topic_infos_by_pnam(topic, self);
            let list = self.topic_infos.entry(topic).or_default();
            for group in entries.chunk_by(|a, b| a.quest_id == b.quest_id) {
                let mut ordered = group.to_vec();
                ordered.sort_by_key(|link| usize::try_from(link.index).unwrap_or(usize::MAX));
                let mut after = 0;
                for link in ordered {
                    let idx = by_id[&link.info_id];
                    let mut position = list.len();
                    let mut rank = 0;
                    for (at, &other) in list.iter().enumerate() {
                        if self.infos[other].quest_id != link.quest_id {
                            continue;
                        }
                        if rank == link.index {
                            position = at;
                            break;
                        }
                        position = at + 1;
                        rank += 1;
                    }
                    // Tied indices keep the order of INFC records in the DIAL.
                    position = position.max(after);
                    list.insert(position, idx);
                    after = position + 1;
                    self.shared
                        .topics_by_info
                        .entry(idx)
                        .or_default()
                        .push(topic);
                }
            }
            true
        });
        self.shared.links = links;
    }
}

impl EsmIndex {
    /// Install a complete, checked set of shared memberships for a legacy
    /// packed index. Validate all links before touching the current database.
    pub fn install_shared_infos(&mut self, links: BTreeMap<u32, Vec<SharedInfo>>) -> Result<()> {
        let db = self.dialogue();
        let parents: HashMap<_, _> = db
            .topic_infos
            .values()
            .flatten()
            .map(|&i| (db.infos[i].form_id, db.infos[i].dial_id))
            .collect();
        for (&topic, entries) in &links {
            let mut seen = HashSet::new();
            if !db.topics.contains_key(&topic)
                || entries.is_empty()
                || entries.iter().any(|e| {
                    e.quest_id == 0
                        || !seen.insert(e.info_id)
                        || parents.get(&e.info_id).is_none_or(|&id| id == topic)
                })
            {
                return Err(FormatError::InvalidData(
                    "invalid shared INFO membership".into(),
                ));
            }
        }
        let db = self.dialogue_cache.get_mut().expect("initialized dialogue");
        db.detach_shared_infos();
        db.shared.links = links;
        db.attach_shared_infos();
        Ok(())
    }
}
