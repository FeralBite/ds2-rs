//! Clean-room parser for NaturalMotion Morpheme binary bundle (`.nmb`) headers.

use serde::{Deserialize, Serialize};

use crate::{BinaryCursor, FormatError};

/// Classification of a Morpheme binary bundle chunk used by Dark Souls II animation assets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MorphemeAssetKind {
    NetworkDef,
    AnimationSource,
    Rig,
    Markup,
    Unknown(u32),
}

impl From<u32> for MorphemeAssetKind {
    fn from(raw: u32) -> Self {
        match raw {
            0x01 => Self::NetworkDef,
            0x02 => Self::AnimationSource,
            0x03 => Self::Rig,
            0x04 => Self::Markup,
            other => Self::Unknown(other),
        }
    }
}

/// Clean-room header descriptor for Morpheme `.nmb` runtime animation bundles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MorphemeBundleHeader {
    pub platform_tag: u32,
    pub asset_kind: MorphemeAssetKind,
    pub runtime_version: u32,
    pub alignment: u32,
    pub payload_size: u64,
}

impl MorphemeBundleHeader {
    /// Parses a clean-room `NMB1` Morpheme bundle header.
    pub fn parse(data: &[u8]) -> Result<Self, FormatError> {
        let mut cursor = BinaryCursor::new(data);
        cursor.expect_magic("Morpheme", *b"NMB1")?;
        let platform_tag = cursor.read_u32_le("Morpheme platform_tag")?;
        let raw_kind = cursor.read_u32_le("Morpheme asset_kind")?;
        let runtime_version = cursor.read_u32_le("Morpheme runtime_version")?;
        let alignment = cursor.read_u32_le("Morpheme alignment")?;
        if alignment == 0 || !alignment.is_power_of_two() {
            return Err(FormatError::MalformedRecord {
                format: "Morpheme",
                detail: format!("invalid non-power-of-two alignment: {alignment}"),
            });
        }
        let payload_size = cursor.read_u64_le("Morpheme payload_size")?;

        Ok(Self {
            platform_tag,
            asset_kind: MorphemeAssetKind::from(raw_kind),
            runtime_version,
            alignment,
            payload_size,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_morpheme_bundle_header() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"NMB1");
        buf.extend_from_slice(&0x5043_3634u32.to_le_bytes()); // "PC64" tag
        buf.extend_from_slice(&1u32.to_le_bytes()); // NetworkDef
        buf.extend_from_slice(&400u32.to_le_bytes());
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&2048u64.to_le_bytes());

        let hdr = MorphemeBundleHeader::parse(&buf).unwrap();
        assert_eq!(hdr.asset_kind, MorphemeAssetKind::NetworkDef);
        assert_eq!(hdr.alignment, 16);
        assert_eq!(hdr.payload_size, 2048);

        assert!(matches!(
            MorphemeBundleHeader::parse(b"XXXX123456789012345678901234"),
            Err(FormatError::InvalidMagic {
                format: "Morpheme",
                ..
            })
        ));
    }
}
