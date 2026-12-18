//! DDS parser adapter backed by [`game_kit_pack::dds`].

pub use game_kit_pack::dds::{DdsPixelKind, DecodedTexture};

use crate::Result;

/// Decode a DDS file, skipping top mip levels until `max(width, height) <= max_dim`.
#[inline]
pub fn decode_dds(data: &[u8], max_dim: u32) -> Result<DecodedTexture> {
    game_kit_pack::dds::decode_dds(data, max_dim).map_err(Into::into)
}
