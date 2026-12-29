//! Clean-room binary format parsers for Dark Souls II: Scholar of the First Sin.
//!
//! Supported format families:
//! - [`bhd_bdt`]: `BHD5` archive index headers and `BDF4` (`BDT`) data containers
//! - [`bnd4`]: `BND4` binder containers
//! - [`dcx`]: `DCX` (`DFLT`/zlib and `ZSTD`) compression containers
//! - [`regulation`]: `enc_regulation.bnd.dcx` AES-128-CTR and AES-CBC wrappers
//! - [`paramdef`]: `PARAMDEF` typed schema definitions and bitfield readers
//! - [`param`]: `PARAM` gameplay parameter tables and row decoding
//! - [`fmg`]: `FMG` localized UTF-16LE string tables
//! - [`tpf`]: `TPF` texture package headers
//! - [`flver`]: `FLVER` 3D model headers
//! - [`morpheme`]: NaturalMotion Morpheme binary bundle (`.nmb`) headers

pub mod bhd_bdt;
pub mod bnd4;
pub mod dcx;
pub mod dds;
pub mod esd;
pub mod flver;
pub mod fmg;
pub mod hkx;
pub mod morpheme;
pub mod morpheme_network;
pub mod msb;
pub mod ngp;
pub mod param;
pub mod paramdef;
pub mod regulation;
pub mod ring_effect;
pub mod sp_effect;
pub mod timeact;
pub mod tpf;

pub use bnd4::{Bnd4Archive, Bxf4Archive};
pub use dcx::{DcxCompression, DcxHeader, decompress_dcx, decompress_if_dcx, is_dcx};
pub use dds::{DdsImage, DdsMipLevel, DdsPixelFormat};
pub use flver::{
    DUMMY_LEFT_HAND_WEAPON, DUMMY_RIGHT_HAND_WEAPON, Flver2, FlverBone, FlverDummy, FlverFaceSet,
    FlverHeader, FlverLayoutMember, FlverLayoutSemantic, FlverLayoutType, FlverMaterial, FlverMesh,
    FlverTextureSlot, FlverVertex,
};
pub use fmg::{FmgCatalog, FmgTable, LocalizedItemText};
pub use hkx::{HkxCollisionMesh, HkxConvexHull, HkxTriMesh, map_collision_archive_stem};
pub use morpheme::{
    MorphemeAssetKind, MorphemeBundle, MorphemeBundleChunk, MorphemeBundleHeader, MorphemeRig,
    NsaAnimationClip, NsaBoneTrack, evaluate_morpheme_clip_on_flver, morpheme_to_flver_quat,
    morpheme_to_flver_translation,
};
pub use msb::{
    MsbCollisionPart, MsbFile, MsbMapPiecePart, MsbModelEntry, MsbModelType, MsbObjectPart,
};
pub use param::{ParamFile, ParamRowDescriptor, ParamTable};
pub use paramdef::{
    DecodedParamField, DecodedParamRow, ParamDef, ParamFieldDef, ParamFieldType, ParamValue,
};
pub use regulation::{
    DS2_REGULATION_AES_IV_ENV, DS2_REGULATION_AES_KEY_ENV, RegulationAesKey, RegulationKeyConfig,
    decrypt_regulation_bytes, encrypt_regulation_cbc, encrypt_regulation_ctr,
    unwrap_regulation_archive, unwrap_regulation_ctr,
};
pub use tpf::{TpfHeader, TpfPackage, TpfTextureEntry};

use thiserror::Error;

/// Errors emitted while parsing FromSoftware or Morpheme binary containers.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum FormatError {
    #[error(
        "unexpected end of buffer while reading {context} (offset {offset}, need {needed} bytes)"
    )]
    UnexpectedEof {
        context: &'static str,
        offset: usize,
        needed: usize,
    },

    #[error("invalid magic bytes for {format}: expected {expected:?}, found {found:?}")]
    InvalidMagic {
        format: &'static str,
        expected: [u8; 4],
        found: [u8; 4],
    },

    #[error("unsupported {format} version: {version}")]
    UnsupportedVersion {
        format: &'static str,
        version: String,
    },

    #[error("invalid string encoding in {format}")]
    InvalidEncoding { format: &'static str },

    #[error("malformed record in {format}: {detail}")]
    MalformedRecord {
        format: &'static str,
        detail: String,
    },

    #[error(
        "encrypted retail payload detected in {format}; supply decrypted header or key provider"
    )]
    EncryptedPayload { format: &'static str },

    #[error("decompression failed in {format}: {detail}")]
    DecompressionFailed {
        format: &'static str,
        detail: String,
    },

    #[error("entry '{entry}' not found in {format}")]
    EntryNotFound { format: &'static str, entry: String },

    #[error("invalid decryption key for {format}: {detail}")]
    InvalidKey {
        format: &'static str,
        detail: String,
    },

    #[error("PARAM schema mismatch: expected '{expected}', found '{found}'")]
    SchemaMismatch { expected: String, found: String },
}

/// Bounds-checked cursor for reading little-endian and big-endian binary structures.
#[derive(Debug, Clone)]
pub struct BinaryCursor<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> BinaryCursor<'a> {
    /// Creates a new cursor at offset `0`.
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    /// Returns the current byte offset.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// Returns the remaining unread bytes.
    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.offset)
    }

    /// Seeks to an absolute byte offset, returning [`FormatError::UnexpectedEof`] if out of bounds.
    pub fn seek(&mut self, offset: usize, context: &'static str) -> Result<(), FormatError> {
        if offset > self.data.len() {
            return Err(FormatError::UnexpectedEof {
                context,
                offset: self.data.len(),
                needed: offset - self.data.len(),
            });
        }
        self.offset = offset;
        Ok(())
    }

    /// Reads an exact slice of `len` bytes.
    pub fn read_bytes(
        &mut self,
        len: usize,
        context: &'static str,
    ) -> Result<&'a [u8], FormatError> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or(FormatError::UnexpectedEof {
                context,
                offset: self.offset,
                needed: len,
            })?;
        if end > self.data.len() {
            return Err(FormatError::UnexpectedEof {
                context,
                offset: self.offset,
                needed: len,
            });
        }
        let slice = &self.data[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    /// Reads a fixed-size byte array.
    pub fn read_array<const N: usize>(
        &mut self,
        context: &'static str,
    ) -> Result<[u8; N], FormatError> {
        let bytes = self.read_bytes(N, context)?;
        let mut out = [0u8; N];
        out.copy_from_slice(bytes);
        Ok(out)
    }

    /// Reads and validates a 4-byte magic prefix.
    pub fn expect_magic(
        &mut self,
        format: &'static str,
        expected: [u8; 4],
    ) -> Result<(), FormatError> {
        let found = self.read_array::<4>(format)?;
        if found != expected {
            return Err(FormatError::InvalidMagic {
                format,
                expected,
                found,
            });
        }
        Ok(())
    }

    pub fn read_u8(&mut self, context: &'static str) -> Result<u8, FormatError> {
        Ok(self.read_array::<1>(context)?[0])
    }

    pub fn read_i8(&mut self, context: &'static str) -> Result<i8, FormatError> {
        Ok(i8::from_le_bytes(self.read_array::<1>(context)?))
    }

    pub fn read_u16_le(&mut self, context: &'static str) -> Result<u16, FormatError> {
        Ok(u16::from_le_bytes(self.read_array::<2>(context)?))
    }

    pub fn read_i16_le(&mut self, context: &'static str) -> Result<i16, FormatError> {
        Ok(i16::from_le_bytes(self.read_array::<2>(context)?))
    }

    pub fn read_u32_le(&mut self, context: &'static str) -> Result<u32, FormatError> {
        Ok(u32::from_le_bytes(self.read_array::<4>(context)?))
    }

    pub fn read_i32_le(&mut self, context: &'static str) -> Result<i32, FormatError> {
        Ok(i32::from_le_bytes(self.read_array::<4>(context)?))
    }

    pub fn read_u64_le(&mut self, context: &'static str) -> Result<u64, FormatError> {
        Ok(u64::from_le_bytes(self.read_array::<8>(context)?))
    }

    pub fn read_f32_le(&mut self, context: &'static str) -> Result<f32, FormatError> {
        Ok(f32::from_le_bytes(self.read_array::<4>(context)?))
    }

    pub fn read_f64_le(&mut self, context: &'static str) -> Result<f64, FormatError> {
        Ok(f64::from_le_bytes(self.read_array::<8>(context)?))
    }

    pub fn read_u16_be(&mut self, context: &'static str) -> Result<u16, FormatError> {
        Ok(u16::from_be_bytes(self.read_array::<2>(context)?))
    }

    pub fn read_i16_be(&mut self, context: &'static str) -> Result<i16, FormatError> {
        Ok(i16::from_be_bytes(self.read_array::<2>(context)?))
    }

    pub fn read_u32_be(&mut self, context: &'static str) -> Result<u32, FormatError> {
        Ok(u32::from_be_bytes(self.read_array::<4>(context)?))
    }

    pub fn read_i32_be(&mut self, context: &'static str) -> Result<i32, FormatError> {
        Ok(i32::from_be_bytes(self.read_array::<4>(context)?))
    }

    pub fn read_u64_be(&mut self, context: &'static str) -> Result<u64, FormatError> {
        Ok(u64::from_be_bytes(self.read_array::<8>(context)?))
    }

    pub fn read_f32_be(&mut self, context: &'static str) -> Result<f32, FormatError> {
        Ok(f32::from_be_bytes(self.read_array::<4>(context)?))
    }

    pub fn read_f64_be(&mut self, context: &'static str) -> Result<f64, FormatError> {
        Ok(f64::from_be_bytes(self.read_array::<8>(context)?))
    }

    /// Reads a UTF-16LE null-terminated string starting at an absolute `offset`.
    pub fn read_utf16le_at(
        &self,
        offset: usize,
        format: &'static str,
    ) -> Result<String, FormatError> {
        self.read_utf16_at(offset, format, false)
    }

    /// Reads a UTF-16BE null-terminated string starting at an absolute `offset`.
    pub fn read_utf16be_at(
        &self,
        offset: usize,
        format: &'static str,
    ) -> Result<String, FormatError> {
        self.read_utf16_at(offset, format, true)
    }

    fn read_utf16_at(
        &self,
        offset: usize,
        format: &'static str,
        big_endian: bool,
    ) -> Result<String, FormatError> {
        if offset >= self.data.len() {
            return Err(FormatError::UnexpectedEof {
                context: format,
                offset,
                needed: 2,
            });
        }
        let mut units = Vec::new();
        let mut pos = offset;
        while pos + 1 < self.data.len() {
            let pair = [self.data[pos], self.data[pos + 1]];
            let unit = if big_endian {
                u16::from_be_bytes(pair)
            } else {
                u16::from_le_bytes(pair)
            };
            if unit == 0 {
                return String::from_utf16(&units)
                    .map_err(|_| FormatError::InvalidEncoding { format });
            }
            units.push(unit);
            pos += 2;
        }
        Err(FormatError::UnexpectedEof {
            context: format,
            offset: pos,
            needed: 2,
        })
    }

    /// Reads a null-terminated single-byte string starting at an absolute `offset`.
    ///
    /// Uses UTF-8 when valid, falling back to lossless Latin-1 byte-to-char mapping for
    /// legacy single-byte/Shift-JIS binder path strings.
    pub fn read_cstring_at(
        &self,
        offset: usize,
        format: &'static str,
    ) -> Result<String, FormatError> {
        if offset >= self.data.len() {
            return Err(FormatError::UnexpectedEof {
                context: format,
                offset,
                needed: 1,
            });
        }
        let tail = &self.data[offset..];
        let end = tail
            .iter()
            .position(|&b| b == 0)
            .ok_or(FormatError::UnexpectedEof {
                context: format,
                offset: self.data.len(),
                needed: 1,
            })?;
        let slice = &tail[..end];
        match std::str::from_utf8(slice) {
            Ok(s) => Ok(s.to_owned()),
            Err(_) => Ok(slice.iter().map(|&b| char::from(b)).collect()),
        }
    }
}
