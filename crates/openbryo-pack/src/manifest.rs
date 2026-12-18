//! Zero-dependency JSON manifest (`<output>/.openbryo/pack.json`) for packed handheld datasets.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use openbryo_formats::{FormatError, Result};

use crate::is_supported_pack_schema_version;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedCellEntry {
    pub key: String,
    pub edid: String,
    pub display_name: String,
    pub is_interior: bool,
    pub world_edid: String,
    pub grid: Option<(i32, i32)>,
    pub radius: i32,
    pub draw_calls_before: usize,
    pub draw_calls_after: usize,
    pub triangles_before: usize,
    pub triangles_after: usize,
    pub byte_len: u64,
}

#[derive(Clone, Debug)]
pub struct PackManifest {
    pub version: u32,
    pub source_plugin: String,
    pub mode: String,
    pub max_tex: u32,
    pub tex_format: String,
    pub lod_ratio: f32,
    pub radius: i32,
    pub index_bytes: u64,
    pub textures_bytes: u64,
    pub meshes_bytes: u64,
    pub statics_bytes: u64,
    pub anims_bytes: u64,
    pub voices_bytes: u64,
    pub lips_bytes: u64,
    pub lod_bytes: u64,
    pub intro_video_bytes: u64,
    pub texture_count: usize,
    pub mesh_count: usize,
    pub static_mesh_count: usize,
    pub static_instance_count: usize,
    pub anim_count: usize,
    pub voice_count: usize,
    pub lip_count: usize,
    pub lod_tile_count: usize,
    pub radio_count: usize,
    pub loading_screen_count: usize,
    pub frontend_music_count: usize,
    pub music_count: usize,
    pub raw_input_bytes: u64,
    pub packed_output_bytes: u64,
    /// Distinct exterior worldspace EDIDs packed in this dataset (Pack v18+; derived from `cells` on v13–v17).
    pub worlds: Vec<String>,
    pub cells: Vec<PackedCellEntry>,
}

impl PackManifest {
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str("{\n");
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "  \"version\": {},\n  \"source_plugin\": {},\n  \"mode\": {},\n  \"max_tex\": {},\n  \"tex_format\": {},\n  \"lod_ratio\": {:.3},\n  \"radius\": {},\n  \"index_bytes\": {},\n  \"textures_bytes\": {},\n  \"meshes_bytes\": {},\n  \"statics_bytes\": {},\n  \"anims_bytes\": {},\n  \"voices_bytes\": {},\n  \"lips_bytes\": {},\n  \"lod_bytes\": {},\n  \"intro_video_bytes\": {},\n  \"texture_count\": {},\n  \"mesh_count\": {},\n  \"static_mesh_count\": {},\n  \"static_instance_count\": {},\n  \"anim_count\": {},\n  \"voice_count\": {},\n  \"lip_count\": {},\n  \"lod_tile_count\": {},\n  \"radio_count\": {},\n  \"loading_screen_count\": {},\n  \"frontend_music_count\": {},\n  \"music_count\": {},\n  \"raw_input_bytes\": {},\n  \"packed_output_bytes\": {},\n  \"worlds\": [",
                self.version,
                json_str(&self.source_plugin),
                json_str(&self.mode),
                self.max_tex,
                json_str(&self.tex_format),
                self.lod_ratio,
                self.radius,
                self.index_bytes,
                self.textures_bytes,
                self.meshes_bytes,
                self.statics_bytes,
                self.anims_bytes,
                self.voices_bytes,
                self.lips_bytes,
                self.lod_bytes,
                self.intro_video_bytes,
                self.texture_count,
                self.mesh_count,
                self.static_mesh_count,
                self.static_instance_count,
                self.anim_count,
                self.voice_count,
                self.lip_count,
                self.lod_tile_count,
                self.radio_count,
                self.loading_screen_count,
                self.frontend_music_count,
                self.music_count,
                self.raw_input_bytes,
                self.packed_output_bytes,
            ),
        );
        for (i, w) in self.worlds.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&json_str(w));
        }
        out.push_str("],\n  \"cells\": [");
        for (i, c) in self.cells.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let grid_json = match c.grid {
                Some((gx, gy)) => format!("[{gx}, {gy}]"),
                None => "null".to_string(),
            };
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!(
                    "\n    {{\"key\": {}, \"edid\": {}, \"display_name\": {}, \"is_interior\": {}, \"world_edid\": {}, \"grid\": {}, \"radius\": {}, \"draw_calls_before\": {}, \"draw_calls_after\": {}, \"triangles_before\": {}, \"triangles_after\": {}, \"byte_len\": {}}}",
                    json_str(&c.key),
                    json_str(&c.edid),
                    json_str(&c.display_name),
                    c.is_interior,
                    json_str(&c.world_edid),
                    grid_json,
                    c.radius,
                    c.draw_calls_before,
                    c.draw_calls_after,
                    c.triangles_before,
                    c.triangles_after,
                    c.byte_len,
                ),
            );
        }
        if !self.cells.is_empty() {
            out.push_str("\n  ");
        }
        out.push_str("]\n}\n");
        out
    }

    pub fn from_json(text: &str) -> Result<Self> {
        let mut p = JsonParser::new(text);
        let root = p
            .parse_value()
            .map_err(|e| FormatError::InvalidData(format!("pack.json parse error: {e}")))?;
        let JsonVal::Object(map) = root else {
            return Err(FormatError::InvalidData(
                "pack.json root must be an object".into(),
            ));
        };

        let get_str = |k: &str, def: &str| match map.get(k) {
            Some(JsonVal::Str(s)) => s.clone(),
            _ => def.to_string(),
        };
        let get_u64 = |k: &str, def: u64| match map.get(k) {
            Some(JsonVal::Num(n)) if *n >= 0.0 => *n as u64,
            _ => def,
        };
        let get_i32 = |k: &str, def: i32| match map.get(k) {
            Some(JsonVal::Num(n)) => *n as i32,
            _ => def,
        };
        let get_f32 = |k: &str, def: f32| match map.get(k) {
            Some(JsonVal::Num(n)) => *n as f32,
            _ => def,
        };

        let version = get_u64("version", 0) as u32;
        if !is_supported_pack_schema_version(version) {
            return Err(FormatError::Unsupported(format!(
                "unsupported pack.json schema version {version}"
            )));
        }

        let mut cells = Vec::new();
        if let Some(JsonVal::Array(arr)) = map.get("cells") {
            for item in arr {
                if let JsonVal::Object(cm) = item {
                    let c_str = |k: &str| match cm.get(k) {
                        Some(JsonVal::Str(s)) => s.clone(),
                        _ => String::new(),
                    };
                    let c_u64 = |k: &str| match cm.get(k) {
                        Some(JsonVal::Num(n)) if *n >= 0.0 => *n as u64,
                        _ => 0,
                    };
                    let c_i32 = |k: &str, def: i32| match cm.get(k) {
                        Some(JsonVal::Num(n)) => *n as i32,
                        _ => def,
                    };
                    let c_bool = |k: &str| matches!(cm.get(k), Some(JsonVal::Bool(true)));
                    let grid = match cm.get("grid") {
                        Some(JsonVal::Array(g)) if g.len() >= 2 => {
                            if let (Some(gx), Some(gy)) = (g[0].as_f64(), g[1].as_f64()) {
                                Some((gx as i32, gy as i32))
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };
                    cells.push(PackedCellEntry {
                        key: c_str("key"),
                        edid: c_str("edid"),
                        display_name: c_str("display_name"),
                        is_interior: c_bool("is_interior"),
                        world_edid: c_str("world_edid"),
                        grid,
                        radius: c_i32("radius", 1),
                        draw_calls_before: c_u64("draw_calls_before") as usize,
                        draw_calls_after: c_u64("draw_calls_after") as usize,
                        triangles_before: c_u64("triangles_before") as usize,
                        triangles_after: c_u64("triangles_after") as usize,
                        byte_len: c_u64("byte_len"),
                    });
                }
            }
        }

        let mut worlds: Vec<String> = Vec::new();
        if let Some(JsonVal::Array(arr)) = map.get("worlds") {
            for item in arr {
                if let JsonVal::Str(s) = item {
                    let t = s.trim();
                    if !t.is_empty() && !worlds.iter().any(|w| w.eq_ignore_ascii_case(t)) {
                        worlds.push(t.to_string());
                    }
                }
            }
        }
        if worlds.is_empty() {
            for c in &cells {
                let w = c.world_edid.trim();
                if !c.is_interior && !w.is_empty() && !worlds.iter().any(|x| x.eq_ignore_ascii_case(w)) {
                    worlds.push(w.to_string());
                }
            }
            worlds.sort_unstable();
        }

        Ok(Self {
            version,
            source_plugin: get_str("source_plugin", "FalloutNV.esm"),
            mode: get_str("mode", "hybrid"),
            max_tex: get_u64("max_tex", 512) as u32,
            tex_format: get_str("tex_format", "etc2"),
            lod_ratio: get_f32("lod_ratio", 0.65),
            radius: get_i32("radius", 1),
            index_bytes: get_u64("index_bytes", 0),
            textures_bytes: get_u64("textures_bytes", 0),
            meshes_bytes: get_u64("meshes_bytes", 0),
            statics_bytes: get_u64("statics_bytes", 0),
            anims_bytes: get_u64("anims_bytes", 0),
            voices_bytes: get_u64("voices_bytes", 0),
            lips_bytes: get_u64("lips_bytes", 0),
            lod_bytes: get_u64("lod_bytes", 0),
            intro_video_bytes: get_u64("intro_video_bytes", 0),
            texture_count: get_u64("texture_count", 0) as usize,
            mesh_count: get_u64("mesh_count", 0) as usize,
            static_mesh_count: get_u64("static_mesh_count", 0) as usize,
            static_instance_count: get_u64("static_instance_count", 0) as usize,
            anim_count: get_u64("anim_count", 0) as usize,
            voice_count: get_u64("voice_count", 0) as usize,
            lip_count: get_u64("lip_count", 0) as usize,
            lod_tile_count: get_u64("lod_tile_count", 0) as usize,
            radio_count: get_u64("radio_count", 0) as usize,
            loading_screen_count: get_u64("loading_screen_count", 0) as usize,
            frontend_music_count: get_u64("frontend_music_count", 0) as usize,
            music_count: get_u64("music_count", 0) as usize,
            raw_input_bytes: get_u64("raw_input_bytes", 0),
            packed_output_bytes: get_u64("packed_output_bytes", 0),
            worlds,
            cells,
        })
    }

    pub fn write_to_file<P: AsRef<Path>>(&self, path: P) -> Result<()> {
        if let Some(parent) = path.as_ref().parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path.as_ref(), self.to_json())?;
        Ok(())
    }

    pub fn read_from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let text = fs::read_to_string(path.as_ref())?;
        Self::from_json(&text)
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

enum JsonVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Array(Vec<JsonVal>),
    Object(HashMap<String, JsonVal>),
}

impl JsonVal {
    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Num(n) => Some(*n),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> std::result::Result<JsonVal, String> {
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => Ok(JsonVal::Str(self.parse_string()?)),
            Some(b't') => self.expect(b"true").map(|_| JsonVal::Bool(true)),
            Some(b'f') => self.expect(b"false").map(|_| JsonVal::Bool(false)),
            Some(b'n') => self.expect(b"null").map(|_| JsonVal::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            other => Err(format!("unexpected token {:?} at {}", other, self.pos)),
        }
    }

    fn expect(&mut self, lit: &[u8]) -> std::result::Result<(), String> {
        self.skip_ws();
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(format!("expected literal at {}", self.pos))
        }
    }

    fn parse_string(&mut self) -> std::result::Result<String, String> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(format!("expected '\"' at {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err("truncated escape".into());
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' if self.pos + 4 <= self.bytes.len() => {
                            let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                                .unwrap_or("003f");
                            self.pos += 4;
                            if let Ok(code) = u32::from_str_radix(hex, 16) {
                                if let Some(ch) = char::from_u32(code) {
                                    out.push(ch);
                                }
                            }
                        }
                        other => out.push(other as char),
                    }
                }
                _ => {
                    // Scan the entire contiguous unescaped span in O(len) instead of
                    // re-validating `&self.bytes[start..]` on every single byte (O(N^2)).
                    // `"` (0x22) and `\` (0x5c) never appear inside multi-byte UTF-8 sequences.
                    let start = self.pos - 1;
                    while self.pos < self.bytes.len()
                        && self.bytes[self.pos] != b'"'
                        && self.bytes[self.pos] != b'\\'
                    {
                        self.pos += 1;
                    }
                    let s = std::str::from_utf8(&self.bytes[start..self.pos])
                        .map_err(|_| "invalid UTF-8".to_string())?;
                    out.push_str(s);
                }
            }
        }
        Err("unterminated string".into())
    }

    fn parse_number(&mut self) -> std::result::Result<JsonVal, String> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if matches!(b, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                self.pos += 1;
            } else {
                break;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number".to_string())?;
        let n = s.parse::<f64>().map_err(|_| format!("bad number '{s}'"))?;
        Ok(JsonVal::Num(n))
    }

    fn parse_array(&mut self) -> std::result::Result<JsonVal, String> {
        self.skip_ws();
        self.pos += 1;
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Array(items));
                }
                _ => return Err(format!("expected ',' or ']' at {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> std::result::Result<JsonVal, String> {
        self.skip_ws();
        self.pos += 1;
        let mut map = HashMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Object(map));
        }
        loop {
            let key = self.parse_string()?;
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Object(map));
                }
                _ => return Err(format!("expected ',' or '}}' at {}", self.pos)),
            }
        }
    }
}
