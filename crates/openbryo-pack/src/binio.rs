//! Little-endian binary reader/writer adapter over [`game_kit_pack::binio`] adding
//! `openbryo_formats` math helpers (`Vec3`, `Aabb`, `Transform`) and `FormatError` mapping.

use std::ops::{Deref, DerefMut};

use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};
use openbryo_formats::Result;

#[derive(Default)]
pub struct BinWriter(game_kit_pack::binio::BinWriter);

impl BinWriter {
    pub fn new() -> Self {
        Self(game_kit_pack::binio::BinWriter::new())
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self(game_kit_pack::binio::BinWriter::with_capacity(cap))
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0.into_bytes()
    }

    #[inline]
    pub fn write_vec3(&mut self, v: Vec3) {
        self.0.write_f32x3([v.x, v.y, v.z]);
    }

    #[inline]
    pub fn write_aabb(&mut self, a: &Aabb) {
        self.write_vec3(a.min);
        self.write_vec3(a.max);
    }

    #[inline]
    pub fn write_transform(&mut self, t: &Transform) {
        self.write_vec3(t.translation);
        for &m in &t.rotation.m {
            self.0.write_f32(m);
        }
        self.0.write_f32(t.scale);
    }
}

impl Deref for BinWriter {
    type Target = game_kit_pack::binio::BinWriter;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for BinWriter {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

pub struct BinReader<'a>(game_kit_pack::binio::BinReader<'a>);

impl<'a> BinReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self(game_kit_pack::binio::BinReader::new(data))
    }

    pub fn pos(&self) -> usize {
        self.0.pos()
    }

    pub fn remaining(&self) -> usize {
        self.0.remaining()
    }

    #[inline]
    pub fn read_slice(&mut self, len: usize) -> Result<&'a [u8]> {
        Ok(self.0.read_slice(len)?)
    }

    #[inline]
    pub fn read_array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.0.read_array::<N>()?)
    }

    #[inline]
    pub fn read_u8(&mut self) -> Result<u8> {
        Ok(self.0.read_u8()?)
    }

    #[inline]
    pub fn read_i8(&mut self) -> Result<i8> {
        Ok(self.0.read_i8()?)
    }

    #[inline]
    pub fn read_bool(&mut self) -> Result<bool> {
        Ok(self.0.read_bool()?)
    }

    #[inline]
    pub fn read_u16(&mut self) -> Result<u16> {
        Ok(self.0.read_u16()?)
    }

    #[inline]
    pub fn read_i16(&mut self) -> Result<i16> {
        Ok(self.0.read_i16()?)
    }

    #[inline]
    pub fn read_u32(&mut self) -> Result<u32> {
        Ok(self.0.read_u32()?)
    }

    #[inline]
    pub fn read_i32(&mut self) -> Result<i32> {
        Ok(self.0.read_i32()?)
    }

    #[inline]
    pub fn read_u64(&mut self) -> Result<u64> {
        Ok(self.0.read_u64()?)
    }

    #[inline]
    pub fn read_f32(&mut self) -> Result<f32> {
        Ok(self.0.read_f32()?)
    }

    #[inline]
    pub fn read_str(&mut self) -> Result<String> {
        Ok(self.0.read_str()?)
    }

    #[inline]
    pub fn read_opt_str(&mut self) -> Result<Option<String>> {
        Ok(self.0.read_opt_str()?)
    }

    #[inline]
    pub fn read_opt_u32(&mut self) -> Result<Option<u32>> {
        Ok(self.0.read_opt_u32()?)
    }

    #[inline]
    pub fn read_opt_f32(&mut self) -> Result<Option<f32>> {
        Ok(self.0.read_opt_f32()?)
    }

    #[inline]
    pub fn read_vec3(&mut self) -> Result<Vec3> {
        let [x, y, z] = self.0.read_f32x3()?;
        Ok(Vec3::new(x, y, z))
    }

    #[inline]
    pub fn read_f32x3(&mut self) -> Result<[f32; 3]> {
        Ok(self.0.read_f32x3()?)
    }

    #[inline]
    pub fn read_aabb(&mut self) -> Result<Aabb> {
        Ok(Aabb {
            min: self.read_vec3()?,
            max: self.read_vec3()?,
        })
    }

    #[inline]
    pub fn read_transform(&mut self) -> Result<Transform> {
        let translation = self.read_vec3()?;
        let m = self.0.read_f32_array::<9>()?;
        let scale = self.0.read_f32()?;
        Ok(Transform {
            translation,
            rotation: Mat3::from_rows(m),
            scale,
        })
    }
}
