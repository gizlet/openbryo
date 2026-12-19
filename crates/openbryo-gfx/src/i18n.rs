//! Bilingual Simplified Chinese (`zh-CN`) and English (`en`) UI string table.
//! Auto-detects `zh` from `GIZLET_LANG` / `LC_ALL` / `LANG`, or explicit `--lang zh|en|auto`.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UiLang {
    #[default]
    En,
    Zh,
}

impl UiLang {
    pub fn parse(spec: &str) -> Self {
        let low = spec.trim().to_ascii_lowercase();
        if low.starts_with("zh") || low == "cn" || low == "chinese" {
            Self::Zh
        } else if low.starts_with("en") || low == "english" {
            Self::En
        } else {
            Self::detect_auto()
        }
    }

    pub fn detect_auto() -> Self {
        for var in ["GIZLET_LANG", "LC_ALL", "LANG"] {
            if let Ok(val) = std::env::var(var) {
                let low = val.trim().to_ascii_lowercase();
                if low.starts_with("zh") {
                    return Self::Zh;
                }
                if !low.is_empty() && var == "GIZLET_LANG" {
                    return Self::En;
                }
            }
        }
        Self::En
    }

    pub fn is_zh(self) -> bool {
        self == Self::Zh
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Zh => "zh",
        }
    }

    pub fn pick(self, en: &'static str, zh: &'static str) -> &'static str {
        match self {
            Self::En => en,
            Self::Zh => zh,
        }
    }

    pub fn special_short(self, idx: usize) -> &'static str {
        match (self, idx) {
            (Self::En, 0) => "STR",
            (Self::En, 1) => "PER",
            (Self::En, 2) => "END",
            (Self::En, 3) => "CHA",
            (Self::En, 4) => "INT",
            (Self::En, 5) => "AGI",
            (Self::En, 6) => "LCK",
            (Self::Zh, 0) => "力量",
            (Self::Zh, 1) => "感知",
            (Self::Zh, 2) => "耐力",
            (Self::Zh, 3) => "魅力",
            (Self::Zh, 4) => "智力",
            (Self::Zh, 5) => "敏捷",
            (Self::Zh, 6) => "幸运",
            _ => "?",
        }
    }

    pub fn special_full(self, idx: usize) -> &'static str {
        match (self, idx) {
            (Self::En, 0) => "Strength",
            (Self::En, 1) => "Perception",
            (Self::En, 2) => "Endurance",
            (Self::En, 3) => "Charisma",
            (Self::En, 4) => "Intelligence",
            (Self::En, 5) => "Agility",
            (Self::En, 6) => "Luck",
            (Self::Zh, 0) => "力量 (STR)",
            (Self::Zh, 1) => "感知 (PER)",
            (Self::Zh, 2) => "耐力 (END)",
            (Self::Zh, 3) => "魅力 (CHA)",
            (Self::Zh, 4) => "智力 (INT)",
            (Self::Zh, 5) => "敏捷 (AGI)",
            (Self::Zh, 6) => "幸运 (LCK)",
            _ => "?",
        }
    }

    pub fn special_desc(self, idx: usize) -> &'static str {
        match (self, idx) {
            (Self::En, 0) => "Carry weight (+10/pt) & Melee Weapons.",
            (Self::En, 1) => "V.A.T.S. accuracy, Lockpick, Explosives, Energy.",
            (Self::En, 2) => "Max HP (+5/pt), Survival & Unarmed.",
            (Self::En, 3) => "Speech, Barter & Mojave diplomacy.",
            (Self::En, 4) => "Skill pts/level, Medicine, Science & Repair.",
            (Self::En, 5) => "Max AP (+4/pt), Guns & Sneak.",
            (Self::En, 6) => "Crit chance (+1%/pt) & +1/2 to all 13 skills.",
            (Self::Zh, 0) => "负重上限 (+10/点) 与近战武器伤害。",
            (Self::Zh, 1) => "V.A.T.S. 命中率、开锁、爆破与能量武器。",
            (Self::Zh, 2) => "最大生命 (+5/点)、生存与徒手格斗。",
            (Self::Zh, 3) => "口才、交易与废土人际交涉。",
            (Self::Zh, 4) => "每级技能点、医疗、科学与修理。",
            (Self::Zh, 5) => "最大行动点 (+4/点)、枪械与潜行。",
            (Self::Zh, 6) => "暴击率 (+1%/点) 并提升全部 13 项技能。",
            _ => "",
        }
    }

    pub fn skill_name(self, idx: usize) -> &'static str {
        match (self, idx) {
            (Self::En, 0) => "Barter",
            (Self::En, 1) => "Energy Weapons",
            (Self::En, 2) => "Explosives",
            (Self::En, 3) => "Guns",
            (Self::En, 4) => "Lockpick",
            (Self::En, 5) => "Medicine",
            (Self::En, 6) => "Melee Weapons",
            (Self::En, 7) => "Repair",
            (Self::En, 8) => "Science",
            (Self::En, 9) => "Sneak",
            (Self::En, 10) => "Speech",
            (Self::En, 11) => "Survival",
            (Self::En, 12) => "Unarmed",
            (Self::Zh, 0) => "交易",
            (Self::Zh, 1) => "能量武器",
            (Self::Zh, 2) => "爆破",
            (Self::Zh, 3) => "枪械",
            (Self::Zh, 4) => "开锁",
            (Self::Zh, 5) => "医疗",
            (Self::Zh, 6) => "近战武器",
            (Self::Zh, 7) => "修理",
            (Self::Zh, 8) => "科学",
            (Self::Zh, 9) => "潜行",
            (Self::Zh, 10) => "口才",
            (Self::Zh, 11) => "生存",
            (Self::Zh, 12) => "徒手",
            _ => "?",
        }
    }

    pub fn actor_value_label(self, av_index: u32) -> &'static str {
        match av_index {
            5..=11 => self.special_short((av_index - 5) as usize),
            32 => self.skill_name(0),
            34 => self.skill_name(1),
            35 => self.skill_name(2),
            36 => self.skill_name(4),
            37 => self.skill_name(5),
            38 => self.skill_name(6),
            39 => self.skill_name(7),
            40 => self.skill_name(8),
            41 => self.skill_name(3),
            42 => self.skill_name(9),
            43 => self.skill_name(10),
            44 => self.skill_name(11),
            45 => self.skill_name(12),
            _ => self.pick("Skill", "技能"),
        }
    }

    pub fn perk_name(self, id: u8) -> &'static str {
        match (self, id) {
            (Self::En, 0) => "Toughness",
            (Self::En, 1) => "Intense Training",
            (Self::En, 2) => "Swift Learner",
            (Self::En, 3) => "Gunslinger",
            (Self::En, 4) => "Educated",
            (Self::En, 5) => "Life Giver",
            (Self::En, 6) => "Strong Back",
            (Self::Zh, 0) => "钢筋铁骨",
            (Self::Zh, 1) => "刻苦训练",
            (Self::Zh, 2) => "敏而好学",
            (Self::Zh, 3) => "神枪手",
            (Self::Zh, 4) => "博学多识",
            (Self::Zh, 5) => "生机勃勃",
            (Self::Zh, 6) => "大力神背",
            _ => "?",
        }
    }

    pub fn perk_desc(self, id: u8) -> &'static str {
        match (self, id) {
            (Self::En, 0) => "+3 Damage Threshold (DT) permanently.",
            (Self::En, 1) => "+1 permanent point to lowest S.P.E.C.I.A.L.",
            (Self::En, 2) => "+15% XP from quests, combat & skill checks.",
            (Self::En, 3) => "+15% V.A.T.S. hit chance with firearms.",
            (Self::En, 4) => "+2 extra Skill Points on every future level-up.",
            (Self::En, 5) => "+30 Max HP permanently.",
            (Self::En, 6) => "+50 Carry Weight limit permanently.",
            (Self::Zh, 0) => "永久获得 +3 伤害阈值 (DT)。",
            (Self::Zh, 1) => "最低的一项基础属性永久 +1。",
            (Self::Zh, 2) => "战斗、任务与技能检定经验 +15%。",
            (Self::Zh, 3) => "V.A.T.S. 枪械命中率永久 +15%。",
            (Self::Zh, 4) => "此后每次升级额外获得 +2 技能点。",
            (Self::Zh, 5) => "最大生命值永久 +30。",
            (Self::Zh, 6) => "负重上限永久 +50。",
            _ => "",
        }
    }

    pub fn trait_name(self, id: u8) -> &'static str {
        match (self, id) {
            (Self::En, 0) => "Wild Wasteland",
            (Self::En, 1) => "Trigger Discipline",
            (Self::En, 2) => "Four Eyes",
            (Self::En, 3) => "Good Natured",
            (Self::En, 4) => "Heavy Handed",
            (Self::En, 5) => "Small Frame",
            (Self::En, 6) => "Fast Shot",
            (Self::En, 7) => "Built to Destroy",
            (Self::En, 8) => "Kamikaze",
            (Self::En, 9) => "Loose Cannon",
            (Self::Zh, 0) => "狂野废土",
            (Self::Zh, 1) => "严控扳机",
            (Self::Zh, 2) => "四眼",
            (Self::Zh, 3) => "天性善良",
            (Self::Zh, 4) => "重手",
            (Self::Zh, 5) => "娇小体型",
            (Self::Zh, 6) => "快枪手",
            (Self::Zh, 7) => "为毁而生",
            (Self::Zh, 8) => "神风特攻",
            (Self::Zh, 9) => "火药桶",
            _ => "?",
        }
    }

    pub fn trait_short_effect(self, id: u8) -> &'static str {
        match (self, id) {
            (Self::En, 0) => "Mojave easter eggs & flavor",
            (Self::En, 1) => "+20% Acc / -15% Fire Rate",
            (Self::En, 2) => "+1 PER worn / -1 base PER",
            (Self::En, 3) => "+5 Civic / -5 Combat",
            (Self::En, 4) => "+20% Melee/Expl / -20% Crit",
            (Self::En, 5) => "+1 AGI / -15 Carry Wt",
            (Self::En, 6) => "+20% Fire Rate / -20% Acc",
            (Self::En, 7) => "+3% Crit / +15% Wear",
            (Self::En, 8) => "+10 Max AP / -2 DT",
            (Self::En, 9) => "+30% Throw Spd / -25% Range",
            (Self::Zh, 0) => "解锁莫哈韦彩蛋与彩蛋台词",
            (Self::Zh, 1) => "+20% 枪械命中 / -20% 射速",
            (Self::Zh, 2) => "穿戴护具 +1 感知 / 基础 -1 感知",
            (Self::Zh, 3) => "+5 辅助技能 / -5 战斗技能",
            (Self::Zh, 4) => "+20% 近战爆炸 / -20% 暴击加成",
            (Self::Zh, 5) => "+1 敏捷 / -15 最大负重",
            (Self::Zh, 6) => "+20% 射速 / -20% 命中",
            (Self::Zh, 7) => "+3% 暴击率 / +15% 损耗",
            (Self::Zh, 8) => "+10 最大 AP / -2 护甲 (DT)",
            (Self::Zh, 9) => "+30% 投掷速度 / -25% 射程",
            _ => "",
        }
    }

    pub fn trait_desc(self, id: u8) -> &'static str {
        match (self, id) {
            (Self::En, 0) => "Unlocks bizarre Mojave easter-egg encounters, toasts, and wasteland flavor lines across Chapter 1.",
            (Self::En, 1) => "Careful aim grants +20% V.A.T.S. & firearm accuracy, at the cost of -15% firearm fire rate.",
            (Self::En, 2) => "Gains +1 Perception while wearing eyewear or armor, but suffers -1 base Perception without gear.",
            (Self::En, 3) => "+5 to Speech, Medicine, Repair, Science & Barter; -5 to Guns, Explosives, Melee, Unarmed & Energy.",
            (Self::En, 4) => "+20% melee and explosive damage, but critical & headshot bonus multipliers are reduced by 20%.",
            (Self::En, 5) => "Nimble frame grants +1 Agility (+Max AP & Guns/Sneak), but reduces max carry weight by 15 lbs.",
            (Self::En, 6) => "Firearms and energy weapons fire 20% faster, but are 20% less accurate.",
            (Self::En, 7) => "All weapons gain +3% critical hit chance, but degrade 15% faster.",
            (Self::En, 8) => "+10 Action Points in V.A.T.S., but your reckless nature lowers Damage Threshold (DT) by 2.",
            (Self::En, 9) => "Thrown weapons are launched 30% faster, at the cost of 25% less range.",
            (Self::Zh, 0) => "解锁莫哈韦荒原的奇特彩蛋事件、隐藏提示与经典荒诞风味台词。",
            (Self::Zh, 1) => "稳健控枪：V.A.T.S. 与枪械命中率 +20%，但枪械射速降低 20%。",
            (Self::Zh, 2) => "佩戴眼镜或护甲时感知 +1，但未穿戴护具时基础感知 -1。",
            (Self::Zh, 3) => "口才/医疗/修理/科学/交易各 +5，但枪械/爆炸/近战/徒手/能量各 -5。",
            (Self::Zh, 4) => "近战与爆炸伤害 +20%，但暴击与爆头额外伤害倍率降低 20%。",
            (Self::Zh, 5) => "身手敏捷：敏捷 +1（提升最大 AP 与枪械/潜行），但最大负重上限 -15。",
            (Self::Zh, 6) => "使用枪械与能量武器时射速提高 20%，但精准度降低 20%。",
            (Self::Zh, 7) => "所有武器暴击率 +3%，但装备耐久损耗加快 15%。",
            (Self::Zh, 8) => "最大行动点 (AP) +10，但鲁莽的风格使伤害阈值 (DT) -2。",
            (Self::Zh, 9) => "投掷武器速度提高 30%，但投掷射程缩短 25%。",
            _ => "",
        }
    }

    pub fn radio_station_name(self, idx: u8) -> &'static str {
        match (self, idx) {
            (Self::En, 0) => "OFF",
            (Self::En, 1) => "Ambient Explore",
            (Self::En, 2) => "Mojave Music Radio",
            (Self::Zh, 0) => "关闭",
            (Self::Zh, 1) => "废土环境音",
            (Self::Zh, 2) => "莫哈韦音乐电台",
            _ => "OFF",
        }
    }

    pub fn body_part_name(self, idx: usize) -> &'static str {
        match (self, idx) {
            (Self::En, 0) => "HEAD",
            (Self::En, 1) => "TORSO",
            (Self::En, 2) => "LEFT ARM",
            (Self::En, 3) => "RIGHT ARM",
            (Self::En, 4) => "LEGS",
            (Self::Zh, 0) => "头部",
            (Self::Zh, 1) => "躯干",
            (Self::Zh, 2) => "左臂",
            (Self::Zh, 3) => "右臂",
            (Self::Zh, 4) => "双腿",
            _ => "?",
        }
    }

    pub fn compass_cardinals(self) -> [(f32, &'static str, bool); 8] {
        match self {
            Self::En => [
                (0.0, "N", true),
                (45.0, "NE", false),
                (90.0, "E", true),
                (135.0, "SE", false),
                (180.0, "S", true),
                (225.0, "SW", false),
                (270.0, "W", true),
                (315.0, "NW", false),
            ],
            Self::Zh => [
                (0.0, "北", true),
                (45.0, "东北", false),
                (90.0, "东", true),
                (135.0, "东南", false),
                (180.0, "南", true),
                (225.0, "西南", false),
                (270.0, "西", true),
                (315.0, "西北", false),
            ],
        }
    }
}

/// Localized FNV lock difficulty label for `XLOC.level` (`0..=255`).
pub fn lock_difficulty_label_localized(level: u8, lang: UiLang) -> &'static str {
    match level {
        0 => lang.pick("Unlocked", "已解锁"),
        1..=25 => lang.pick("Very Easy", "非常简单"),
        26..=50 => lang.pick("Easy", "简单"),
        51..=75 => lang.pick("Average", "中等"),
        76..=99 => lang.pick("Hard", "困难"),
        100..=249 => lang.pick("Very Hard", "非常困难"),
        _ => lang.pick("Requires Key", "需要钥匙"),
    }
}
