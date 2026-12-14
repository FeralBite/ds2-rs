//! Clean-room parser and software `RGBA8` decoder for DDS / DXGI textures.

use serde::{Deserialize, Serialize};

use crate::{BinaryCursor, FormatError};

const DDS_HEADER_SIZE: usize = 124;
const DDS_DXT10_SIZE: usize = 20;
const DDPF_FOURCC: u32 = 0x4;
const DDPF_RGB: u32 = 0x40;

/// Supported DDS / DXGI pixel formats in Dark Souls II: Scholar of the First Sin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DdsPixelFormat {
    Bc1RgbaUnorm {
        srgb: bool,
    },
    Bc2RgbaUnorm {
        srgb: bool,
    },
    Bc3RgbaUnorm {
        srgb: bool,
    },
    Bc5RgUnorm,
    Bc5RgSnorm,
    Bc7RgbaUnorm {
        srgb: bool,
    },
    Rgba8Unorm {
        srgb: bool,
    },
    Bgra8Unorm {
        srgb: bool,
        force_opaque_alpha: bool,
    },
}

impl DdsPixelFormat {
    /// Returns `true` for 4x4 block-compressed formats (`BC1`..`BC7`).
    pub fn is_compressed(self) -> bool {
        matches!(
            self,
            Self::Bc1RgbaUnorm { .. }
                | Self::Bc2RgbaUnorm { .. }
                | Self::Bc3RgbaUnorm { .. }
                | Self::Bc5RgUnorm
                | Self::Bc5RgSnorm
                | Self::Bc7RgbaUnorm { .. }
        )
    }

    /// Returns the number of bytes per 4x4 block (or `0` for uncompressed formats).
    pub fn block_bytes(self) -> usize {
        match self {
            Self::Bc1RgbaUnorm { .. } => 8,
            Self::Bc2RgbaUnorm { .. }
            | Self::Bc3RgbaUnorm { .. }
            | Self::Bc5RgUnorm
            | Self::Bc5RgSnorm
            | Self::Bc7RgbaUnorm { .. } => 16,
            Self::Rgba8Unorm { .. } | Self::Bgra8Unorm { .. } => 0,
        }
    }

    /// Computes the byte length of a single 2D mip level of `(width, height)`.
    pub fn mip_byte_size(self, width: u32, height: u32) -> usize {
        let w = width.max(1) as usize;
        let h = height.max(1) as usize;
        if self.is_compressed() {
            let bx = w.div_ceil(4);
            let by = h.div_ceil(4);
            bx * by * self.block_bytes()
        } else {
            w * h * 4
        }
    }
}

/// Single 2D mip level extracted from a DDS image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DdsMipLevel {
    pub level: u32,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Parsed DDS texture container with mip chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DdsImage {
    pub width: u32,
    pub height: u32,
    pub format: DdsPixelFormat,
    pub array_layers: u32,
    pub mips: Vec<DdsMipLevel>,
}

impl DdsImage {
    /// Parses a DDS file buffer (`"DDS "` + 124-byte header + optional DX10 header + layer 0 mips).
    pub fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut cursor = BinaryCursor::new(bytes);
        cursor.expect_magic("DDS", *b"DDS ")?;

        let header_size = cursor.read_u32_le("DDS dwSize")?;
        if header_size as usize != DDS_HEADER_SIZE {
            return Err(FormatError::MalformedRecord {
                format: "DDS",
                detail: format!("expected 124-byte DDS_HEADER, got {header_size}"),
            });
        }

        let _flags = cursor.read_u32_le("DDS dwFlags")?;
        let height = cursor.read_u32_le("DDS dwHeight")?;
        let width = cursor.read_u32_le("DDS dwWidth")?;
        let _pitch = cursor.read_u32_le("DDS dwPitchOrLinearSize")?;
        let _depth = cursor.read_u32_le("DDS dwDepth")?;
        let mip_count = cursor.read_u32_le("DDS dwMipMapCount")?.max(1);
        let _reserved1 = cursor.read_bytes(44, "DDS dwReserved1")?;

        // DDS_PIXELFORMAT (32 bytes at file offset 0x4C)
        let pf_size = cursor.read_u32_le("DDS ddspf.dwSize")?;
        if pf_size != 32 {
            return Err(FormatError::MalformedRecord {
                format: "DDS",
                detail: format!("unexpected DDS_PIXELFORMAT size {pf_size}"),
            });
        }
        let pf_flags = cursor.read_u32_le("DDS ddspf.dwFlags")?;
        let fourcc = cursor.read_array::<4>("DDS ddspf.dwFourCC")?;
        let rgb_bits = cursor.read_u32_le("DDS ddspf.dwRGBBitCount")?;
        let r_mask = cursor.read_u32_le("DDS ddspf.dwRBitMask")?;
        let g_mask = cursor.read_u32_le("DDS ddspf.dwGBitMask")?;
        let b_mask = cursor.read_u32_le("DDS ddspf.dwBBitMask")?;
        let a_mask = cursor.read_u32_le("DDS ddspf.dwABitMask")?;

        let _caps = cursor.read_u32_le("DDS dwCaps")?;
        let _caps2 = cursor.read_u32_le("DDS dwCaps2")?;
        let _caps3 = cursor.read_u32_le("DDS dwCaps3")?;
        let _caps4 = cursor.read_u32_le("DDS dwCaps4")?;
        let _reserved2 = cursor.read_u32_le("DDS dwReserved2")?;

        if width == 0 || height == 0 {
            return Err(FormatError::MalformedRecord {
                format: "DDS",
                detail: format!("invalid texture dimensions {width}x{height}"),
            });
        }

        let mut array_layers = 1u32;
        let format = if (pf_flags & DDPF_FOURCC) != 0 {
            if &fourcc == b"DX10" {
                if cursor.remaining() < DDS_DXT10_SIZE {
                    return Err(FormatError::UnexpectedEof {
                        context: "DDS DX10 header",
                        offset: cursor.offset(),
                        needed: DDS_DXT10_SIZE,
                    });
                }
                let dxgi_format = cursor.read_u32_le("DDS DX10 dxgiFormat")?;
                let _res_dim = cursor.read_u32_le("DDS DX10 resourceDimension")?;
                let _misc_flag = cursor.read_u32_le("DDS DX10 miscFlag")?;
                array_layers = cursor.read_u32_le("DDS DX10 arraySize")?.max(1);
                let _misc_flags2 = cursor.read_u32_le("DDS DX10 miscFlags2")?;
                map_dxgi_format(dxgi_format)?
            } else {
                map_fourcc(&fourcc)?
            }
        } else if (pf_flags & DDPF_RGB) != 0 && rgb_bits == 32 {
            map_uncompressed_masks(r_mask, g_mask, b_mask, a_mask)?
        } else {
            return Err(FormatError::UnsupportedVersion {
                format: "DDS",
                version: format!(
                    "unsupported pixel format flags=0x{pf_flags:X} fourcc={fourcc:?} bpp={rgb_bits}"
                ),
            });
        };

        let mut mips = Vec::with_capacity(mip_count as usize);
        let mut mw = width;
        let mut mh = height;
        for level in 0..mip_count {
            let need = format.mip_byte_size(mw, mh);
            if cursor.remaining() < need {
                if level == 0 {
                    return Err(FormatError::UnexpectedEof {
                        context: "DDS mip 0",
                        offset: cursor.offset(),
                        needed: need,
                    });
                }
                break;
            }
            let data = cursor.read_bytes(need, "DDS mip payload")?.to_vec();
            mips.push(DdsMipLevel {
                level,
                width: mw,
                height: mh,
                data,
            });
            mw = (mw / 2).max(1);
            mh = (mh / 2).max(1);
        }

        Ok(Self {
            width,
            height,
            format,
            array_layers,
            mips,
        })
    }

    /// Decodes `mip_index` to tightly packed `RGBA8` (`width * height * 4` bytes).
    pub fn decode_mip_to_rgba8(&self, mip_index: usize) -> Result<Vec<u8>, FormatError> {
        let mip = self
            .mips
            .get(mip_index)
            .ok_or_else(|| FormatError::EntryNotFound {
                format: "DDS",
                entry: format!("mip {mip_index}"),
            })?;
        decode_to_rgba8(self.format, mip.width, mip.height, &mip.data)
    }
}

fn map_fourcc(fourcc: &[u8; 4]) -> Result<DdsPixelFormat, FormatError> {
    match fourcc {
        b"DXT1" => Ok(DdsPixelFormat::Bc1RgbaUnorm { srgb: false }),
        b"DXT3" => Ok(DdsPixelFormat::Bc2RgbaUnorm { srgb: false }),
        b"DXT5" => Ok(DdsPixelFormat::Bc3RgbaUnorm { srgb: false }),
        b"ATI2" | b"BC5U" => Ok(DdsPixelFormat::Bc5RgUnorm),
        b"BC5S" => Ok(DdsPixelFormat::Bc5RgSnorm),
        _ => {
            let d3dfmt = u32::from_le_bytes(*fourcc);
            match d3dfmt {
                21 => Ok(DdsPixelFormat::Bgra8Unorm {
                    srgb: false,
                    force_opaque_alpha: false,
                }),
                22 => Ok(DdsPixelFormat::Bgra8Unorm {
                    srgb: false,
                    force_opaque_alpha: true,
                }),
                _ => Err(FormatError::UnsupportedVersion {
                    format: "DDS",
                    version: format!("unsupported FourCC {fourcc:?} (0x{d3dfmt:08X})"),
                }),
            }
        }
    }
}

fn map_dxgi_format(dxgi: u32) -> Result<DdsPixelFormat, FormatError> {
    match dxgi {
        28 => Ok(DdsPixelFormat::Rgba8Unorm { srgb: false }),
        29 => Ok(DdsPixelFormat::Rgba8Unorm { srgb: true }),
        71 => Ok(DdsPixelFormat::Bc1RgbaUnorm { srgb: false }),
        72 => Ok(DdsPixelFormat::Bc1RgbaUnorm { srgb: true }),
        74 => Ok(DdsPixelFormat::Bc2RgbaUnorm { srgb: false }),
        75 => Ok(DdsPixelFormat::Bc2RgbaUnorm { srgb: true }),
        77 => Ok(DdsPixelFormat::Bc3RgbaUnorm { srgb: false }),
        78 => Ok(DdsPixelFormat::Bc3RgbaUnorm { srgb: true }),
        83 => Ok(DdsPixelFormat::Bc5RgUnorm),
        84 => Ok(DdsPixelFormat::Bc5RgSnorm),
        87 => Ok(DdsPixelFormat::Bgra8Unorm {
            srgb: false,
            force_opaque_alpha: false,
        }),
        88 => Ok(DdsPixelFormat::Bgra8Unorm {
            srgb: false,
            force_opaque_alpha: true,
        }),
        91 => Ok(DdsPixelFormat::Bgra8Unorm {
            srgb: true,
            force_opaque_alpha: false,
        }),
        98 => Ok(DdsPixelFormat::Bc7RgbaUnorm { srgb: false }),
        99 => Ok(DdsPixelFormat::Bc7RgbaUnorm { srgb: true }),
        _ => Err(FormatError::UnsupportedVersion {
            format: "DDS",
            version: format!("unsupported DXGI_FORMAT {dxgi}"),
        }),
    }
}

fn map_uncompressed_masks(r: u32, g: u32, b: u32, a: u32) -> Result<DdsPixelFormat, FormatError> {
    if r == 0x0000_00FF && g == 0x0000_FF00 && b == 0x00FF_0000 {
        return Ok(DdsPixelFormat::Rgba8Unorm { srgb: false });
    }
    if r == 0x00FF_0000 && g == 0x0000_FF00 && b == 0x0000_00FF {
        return Ok(DdsPixelFormat::Bgra8Unorm {
            srgb: false,
            force_opaque_alpha: a == 0,
        });
    }
    Err(FormatError::UnsupportedVersion {
        format: "DDS",
        version: format!("unsupported 32-bit RGB masks R=0x{r:08X} G=0x{g:08X} B=0x{b:08X}"),
    })
}

fn decode_to_rgba8(
    format: DdsPixelFormat,
    width: u32,
    height: u32,
    data: &[u8],
) -> Result<Vec<u8>, FormatError> {
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![0u8; w * h * 4];
    match format {
        DdsPixelFormat::Rgba8Unorm { .. } => {
            out.copy_from_slice(&data[..w * h * 4]);
        }
        DdsPixelFormat::Bgra8Unorm {
            force_opaque_alpha, ..
        } => {
            for (dst, src) in out
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(data.as_chunks::<4>().0.iter())
            {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = if force_opaque_alpha { 255 } else { src[3] };
            }
        }
        DdsPixelFormat::Bc1RgbaUnorm { .. } => {
            decode_bc_blocks(w, h, data, 8, decode_bc1_block, &mut out)
        }
        DdsPixelFormat::Bc2RgbaUnorm { .. } => {
            decode_bc_blocks(w, h, data, 16, decode_bc2_block, &mut out)
        }
        DdsPixelFormat::Bc3RgbaUnorm { .. } => {
            decode_bc_blocks(w, h, data, 16, decode_bc3_block, &mut out)
        }
        DdsPixelFormat::Bc5RgUnorm => {
            decode_bc_blocks(w, h, data, 16, decode_bc5_unorm_block, &mut out)
        }
        DdsPixelFormat::Bc5RgSnorm => {
            decode_bc_blocks(w, h, data, 16, decode_bc5_snorm_block, &mut out)
        }
        DdsPixelFormat::Bc7RgbaUnorm { .. } => {
            decode_bc_blocks(w, h, data, 16, decode_bc7_block, &mut out)
        }
    }
    Ok(out)
}

fn decode_bc_blocks(
    width: usize,
    height: usize,
    data: &[u8],
    block_bytes: usize,
    decode_block: fn(&[u8], &mut [[u8; 4]; 16]),
    out: &mut [u8],
) {
    let bx_count = width.div_ceil(4);
    let by_count = height.div_ceil(4);
    let mut block_pixels = [[0u8; 4]; 16];
    for by in 0..by_count {
        for bx in 0..bx_count {
            let block_idx = by * bx_count + bx;
            let src = &data[block_idx * block_bytes..(block_idx + 1) * block_bytes];
            decode_block(src, &mut block_pixels);
            for py in 0..4 {
                let y = by * 4 + py;
                if y >= height {
                    break;
                }
                for px in 0..4 {
                    let x = bx * 4 + px;
                    if x >= width {
                        break;
                    }
                    let dst_off = (y * width + x) * 4;
                    out[dst_off..dst_off + 4].copy_from_slice(&block_pixels[py * 4 + px]);
                }
            }
        }
    }
}

fn unpack_rgb565(raw: u16) -> [u8; 3] {
    let r5 = ((raw >> 11) & 0x1F) as u8;
    let g6 = ((raw >> 5) & 0x3F) as u8;
    let b5 = (raw & 0x1F) as u8;
    [
        (r5 << 3) | (r5 >> 2),
        (g6 << 2) | (g6 >> 4),
        (b5 << 3) | (b5 >> 2),
    ]
}

fn decode_bc1_colors(c0_raw: u16, c1_raw: u16, allow_punchthrough: bool) -> [[u8; 4]; 4] {
    let c0 = unpack_rgb565(c0_raw);
    let c1 = unpack_rgb565(c1_raw);
    let p0 = [c0[0], c0[1], c0[2], 255];
    let p1 = [c1[0], c1[1], c1[2], 255];
    if !allow_punchthrough || c0_raw > c1_raw {
        let p2 = [
            ((2 * u16::from(c0[0]) + u16::from(c1[0])) / 3) as u8,
            ((2 * u16::from(c0[1]) + u16::from(c1[1])) / 3) as u8,
            ((2 * u16::from(c0[2]) + u16::from(c1[2])) / 3) as u8,
            255,
        ];
        let p3 = [
            ((u16::from(c0[0]) + 2 * u16::from(c1[0])) / 3) as u8,
            ((u16::from(c0[1]) + 2 * u16::from(c1[1])) / 3) as u8,
            ((u16::from(c0[2]) + 2 * u16::from(c1[2])) / 3) as u8,
            255,
        ];
        [p0, p1, p2, p3]
    } else {
        let p2 = [
            ((u16::from(c0[0]) + u16::from(c1[0])) / 2) as u8,
            ((u16::from(c0[1]) + u16::from(c1[1])) / 2) as u8,
            ((u16::from(c0[2]) + u16::from(c1[2])) / 2) as u8,
            255,
        ];
        [p0, p1, p2, [0, 0, 0, 0]]
    }
}

fn decode_bc1_block(block: &[u8], out: &mut [[u8; 4]; 16]) {
    let c0 = u16::from_le_bytes([block[0], block[1]]);
    let c1 = u16::from_le_bytes([block[2], block[3]]);
    let indices = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
    let palette = decode_bc1_colors(c0, c1, true);
    for (i, dst) in out.iter_mut().enumerate() {
        let idx = ((indices >> (i * 2)) & 0x3) as usize;
        *dst = palette[idx];
    }
}

fn decode_bc2_block(block: &[u8], out: &mut [[u8; 4]; 16]) {
    let alpha_bits = u64::from_le_bytes(block[0..8].try_into().unwrap());
    let c0 = u16::from_le_bytes([block[8], block[9]]);
    let c1 = u16::from_le_bytes([block[10], block[11]]);
    let indices = u32::from_le_bytes([block[12], block[13], block[14], block[15]]);
    let palette = decode_bc1_colors(c0, c1, false);
    for (i, dst) in out.iter_mut().enumerate() {
        let mut rgba = palette[((indices >> (i * 2)) & 0x3) as usize];
        let a4 = ((alpha_bits >> (i * 4)) & 0xF) as u8;
        rgba[3] = a4 * 17;
        *dst = rgba;
    }
}

fn decode_bc4_unorm_channel(block: &[u8]) -> [u8; 16] {
    let a0 = block[0];
    let a1 = block[1];
    let mut table = [0u8; 8];
    table[0] = a0;
    table[1] = a1;
    if a0 > a1 {
        for i in 1..=6 {
            table[i + 1] = (((7 - i) as u16 * u16::from(a0) + i as u16 * u16::from(a1)) / 7) as u8;
        }
    } else {
        for i in 1..=4 {
            table[i + 1] = (((5 - i) as u16 * u16::from(a0) + i as u16 * u16::from(a1)) / 5) as u8;
        }
        table[6] = 0;
        table[7] = 255;
    }
    let mut bits = 0u64;
    for (i, &b) in block[2..8].iter().enumerate() {
        bits |= u64::from(b) << (i * 8);
    }
    let mut out = [0u8; 16];
    for (i, dst) in out.iter_mut().enumerate() {
        *dst = table[((bits >> (i * 3)) & 0x7) as usize];
    }
    out
}

fn decode_bc4_snorm_channel(block: &[u8]) -> [u8; 16] {
    let a0 = (block[0] as i8).max(-127);
    let a1 = (block[1] as i8).max(-127);
    let mut table = [0i16; 8];
    table[0] = i16::from(a0);
    table[1] = i16::from(a1);
    if a0 > a1 {
        for i in 1..=6 {
            table[i + 1] = ((7 - i as i16) * i16::from(a0) + (i as i16) * i16::from(a1)) / 7;
        }
    } else {
        for i in 1..=4 {
            table[i + 1] = ((5 - i as i16) * i16::from(a0) + (i as i16) * i16::from(a1)) / 5;
        }
        table[6] = -127;
        table[7] = 127;
    }
    let mut bits = 0u64;
    for (i, &b) in block[2..8].iter().enumerate() {
        bits |= u64::from(b) << (i * 8);
    }
    let mut out = [0u8; 16];
    for (i, dst) in out.iter_mut().enumerate() {
        let s = table[((bits >> (i * 3)) & 0x7) as usize];
        *dst = (s + 127).clamp(0, 254) as u8;
    }
    out
}

fn decode_bc3_block(block: &[u8], out: &mut [[u8; 4]; 16]) {
    let alphas = decode_bc4_unorm_channel(&block[0..8]);
    let c0 = u16::from_le_bytes([block[8], block[9]]);
    let c1 = u16::from_le_bytes([block[10], block[11]]);
    let indices = u32::from_le_bytes([block[12], block[13], block[14], block[15]]);
    let palette = decode_bc1_colors(c0, c1, false);
    for (i, dst) in out.iter_mut().enumerate() {
        let mut rgba = palette[((indices >> (i * 2)) & 0x3) as usize];
        rgba[3] = alphas[i];
        *dst = rgba;
    }
}

fn decode_bc5_unorm_block(block: &[u8], out: &mut [[u8; 4]; 16]) {
    let r = decode_bc4_unorm_channel(&block[0..8]);
    let g = decode_bc4_unorm_channel(&block[8..16]);
    for i in 0..16 {
        out[i] = [r[i], g[i], 0, 255];
    }
}

fn decode_bc5_snorm_block(block: &[u8], out: &mut [[u8; 4]; 16]) {
    let r = decode_bc4_snorm_channel(&block[0..8]);
    let g = decode_bc4_snorm_channel(&block[8..16]);
    for i in 0..16 {
        out[i] = [r[i], g[i], 0, 255];
    }
}

// --- BC7 (Modes 0..=7) Clean-Room Decoder ---

struct BitReader<'a> {
    bytes: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, bit_pos: 0 }
    }

    fn read_bits(&mut self, count: usize) -> u32 {
        let mut val = 0u32;
        for i in 0..count {
            let b_idx = self.bit_pos >> 3;
            let bit = (self.bytes[b_idx] >> (self.bit_pos & 7)) & 1;
            val |= u32::from(bit) << i;
            self.bit_pos += 1;
        }
        val
    }
}

#[derive(Clone, Copy)]
struct Bc7ModeInfo {
    subsets: u8,
    partition_bits: u8,
    rotation_bits: u8,
    index_sel_bit: u8,
    color_bits: u8,
    alpha_bits: u8,
    endpoint_pbits: bool,
    shared_pbits: bool,
    index_bits: u8,
    index2_bits: u8,
}

const BC7_MODES: [Bc7ModeInfo; 8] = [
    Bc7ModeInfo {
        subsets: 3,
        partition_bits: 4,
        rotation_bits: 0,
        index_sel_bit: 0,
        color_bits: 4,
        alpha_bits: 0,
        endpoint_pbits: true,
        shared_pbits: false,
        index_bits: 3,
        index2_bits: 0,
    }, // 0
    Bc7ModeInfo {
        subsets: 2,
        partition_bits: 6,
        rotation_bits: 0,
        index_sel_bit: 0,
        color_bits: 6,
        alpha_bits: 0,
        endpoint_pbits: false,
        shared_pbits: true,
        index_bits: 3,
        index2_bits: 0,
    }, // 1
    Bc7ModeInfo {
        subsets: 3,
        partition_bits: 6,
        rotation_bits: 0,
        index_sel_bit: 0,
        color_bits: 5,
        alpha_bits: 0,
        endpoint_pbits: false,
        shared_pbits: false,
        index_bits: 2,
        index2_bits: 0,
    }, // 2
    Bc7ModeInfo {
        subsets: 2,
        partition_bits: 6,
        rotation_bits: 0,
        index_sel_bit: 0,
        color_bits: 7,
        alpha_bits: 0,
        endpoint_pbits: true,
        shared_pbits: false,
        index_bits: 2,
        index2_bits: 0,
    }, // 3
    Bc7ModeInfo {
        subsets: 1,
        partition_bits: 0,
        rotation_bits: 2,
        index_sel_bit: 1,
        color_bits: 5,
        alpha_bits: 6,
        endpoint_pbits: false,
        shared_pbits: false,
        index_bits: 2,
        index2_bits: 3,
    }, // 4
    Bc7ModeInfo {
        subsets: 1,
        partition_bits: 0,
        rotation_bits: 2,
        index_sel_bit: 0,
        color_bits: 7,
        alpha_bits: 8,
        endpoint_pbits: false,
        shared_pbits: false,
        index_bits: 2,
        index2_bits: 2,
    }, // 5
    Bc7ModeInfo {
        subsets: 1,
        partition_bits: 0,
        rotation_bits: 0,
        index_sel_bit: 0,
        color_bits: 7,
        alpha_bits: 7,
        endpoint_pbits: true,
        shared_pbits: false,
        index_bits: 4,
        index2_bits: 0,
    }, // 6
    Bc7ModeInfo {
        subsets: 2,
        partition_bits: 6,
        rotation_bits: 0,
        index_sel_bit: 0,
        color_bits: 5,
        alpha_bits: 5,
        endpoint_pbits: true,
        shared_pbits: false,
        index_bits: 2,
        index2_bits: 0,
    }, // 7
];

const BC7_WEIGHTS_2: [u16; 4] = [0, 21, 43, 64];
const BC7_WEIGHTS_3: [u16; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
const BC7_WEIGHTS_4: [u16; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

#[rustfmt::skip]
const BC7_PARTITION_2: [u32; 64] = [
    0x50505050, 0x40404040, 0x54545454, 0x54505040, 0x50404000, 0x55545450, 0x55545040, 0x54504000,
    0x50400000, 0x55555450, 0x55544000, 0x54400000, 0x55555440, 0x55550000, 0x55555500, 0x55000000,
    0x55150100, 0x00011555, 0x15555555, 0x55555100, 0x00005155, 0x15555551, 0x51150000, 0x01155551,
    0x00011551, 0x51155555, 0x51155115, 0x55511500, 0x00055115, 0x11155555, 0x55111555, 0x51155511,
    0x15555115, 0x05511500, 0x55511550, 0x51155000, 0x55511555, 0x51155550, 0x05511555, 0x11155551,
    0x00511555, 0x00055551, 0x15550000, 0x55551500, 0x15000000, 0x00005515, 0x55555515, 0x15555550,
    0x55111111, 0x11115555, 0x55555011, 0x51100000, 0x55551110, 0x00011155, 0x11155550, 0x00055110,
    0x55511000, 0x00011550, 0x55150000, 0x00055515, 0x55005500, 0x55000055, 0x00555500, 0x50500505,
];

#[rustfmt::skip]
const BC7_PARTITION_3: [u32; 64] = [
    0xAA685050, 0x6A5A5040, 0x5A5A4200, 0x5450A0A8, 0xA5A50000, 0xA0A05050, 0x5555A0A0, 0x5A5A5050,
    0xAA550000, 0xAA555500, 0xAAAA5500, 0x90909090, 0x94949494, 0xA4A4A4A4, 0xA9A59450, 0x2A0A4250,
    0xA5945040, 0x0A425054, 0xA5A5A500, 0x55A0A0A0, 0xA8A85454, 0x6A6A4040, 0xA4A45000, 0x1A1A0500,
    0x0050A4A4, 0xAAA59090, 0x14696914, 0x69691400, 0xA08585A0, 0xAA821414, 0x50A4A450, 0x6A5A0200,
    0xA9A58000, 0x5090A0A8, 0xA8A09050, 0x24242424, 0x00AA5500, 0x24924924, 0x24499224, 0x50A50A50,
    0x500AA550, 0xAAAA4444, 0x66660000, 0xA5A0A5A0, 0x50A050A0, 0x69286928, 0x44AAAA44, 0x66666600,
    0xAA444444, 0x54A854A8, 0x95809580, 0x96969600, 0xA85454A8, 0x80959580, 0xAA141414, 0x96960000,
    0xAAAA1414, 0xA05050A0, 0xA0A5A5A0, 0x96000000, 0x40804080, 0xA9A8A9A8, 0xAAAAAA44, 0x2A4A5254,
];

const BC7_ANCHOR_2: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 2, 8, 2, 2, 8, 8, 15, 2, 8,
    2, 2, 8, 8, 2, 2, 15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6, 6, 2, 6, 8, 15, 15, 2,
    2, 15, 15, 15, 15, 15, 2, 2, 15,
];

const BC7_ANCHOR_3_2: [u8; 64] = [
    3, 3, 15, 15, 8, 3, 15, 15, 8, 8, 6, 6, 6, 5, 3, 3, 3, 3, 8, 15, 3, 3, 6, 10, 5, 8, 8, 6, 8, 5,
    15, 15, 8, 15, 3, 5, 6, 10, 8, 15, 15, 3, 15, 5, 15, 15, 15, 15, 3, 15, 5, 5, 5, 8, 5, 10, 5,
    10, 8, 13, 15, 12, 3, 3,
];

const BC7_ANCHOR_3_3: [u8; 64] = [
    15, 8, 8, 3, 15, 15, 3, 8, 15, 15, 15, 15, 15, 15, 15, 8, 15, 8, 15, 3, 15, 8, 15, 8, 3, 15, 6,
    10, 15, 15, 10, 8, 15, 3, 15, 10, 10, 8, 9, 10, 6, 15, 8, 15, 3, 6, 6, 8, 15, 3, 15, 15, 15,
    15, 15, 15, 15, 15, 15, 15, 3, 15, 15, 8,
];

fn bc7_unquantize(val: u32, bits: u8, pbit: Option<u32>) -> u8 {
    let total_bits = bits + u8::from(pbit.is_some());
    let mut v = val << (8 - bits);
    if let Some(p) = pbit {
        v |= p << (7 - bits);
    }
    v |= v >> total_bits;
    v as u8
}

fn bc7_interp(e0: u8, e1: u8, weight: u16) -> u8 {
    (((64 - weight) * u16::from(e0) + weight * u16::from(e1) + 32) >> 6) as u8
}

fn decode_bc7_block(block: &[u8], out: &mut [[u8; 4]; 16]) {
    let mode_byte = block[0];
    if mode_byte == 0 {
        out.fill([0, 0, 0, 0]);
        return;
    }
    let mode_idx = mode_byte.trailing_zeros() as usize;
    let info = BC7_MODES[mode_idx];
    let mut br = BitReader::new(block);
    let _mode_bits = br.read_bits(mode_idx + 1);

    let partition = if info.partition_bits > 0 {
        br.read_bits(info.partition_bits as usize) as usize
    } else {
        0
    };
    let rotation = if info.rotation_bits > 0 {
        br.read_bits(info.rotation_bits as usize)
    } else {
        0
    };
    let index_sel = if info.index_sel_bit > 0 {
        br.read_bits(1) != 0
    } else {
        false
    };

    let endpoint_count = (info.subsets as usize) * 2;
    let mut raw_rgba = [[0u32; 4]; 6];
    for ch in 0..3 {
        for ep in raw_rgba.iter_mut().take(endpoint_count) {
            ep[ch] = br.read_bits(info.color_bits as usize);
        }
    }
    if info.alpha_bits > 0 {
        for ep in raw_rgba.iter_mut().take(endpoint_count) {
            ep[3] = br.read_bits(info.alpha_bits as usize);
        }
    }

    let mut pbits = [None; 6];
    if info.endpoint_pbits {
        for pbit in pbits.iter_mut().take(endpoint_count) {
            *pbit = Some(br.read_bits(1));
        }
    } else if info.shared_pbits {
        for s in 0..(info.subsets as usize) {
            let p = br.read_bits(1);
            pbits[s * 2] = Some(p);
            pbits[s * 2 + 1] = Some(p);
        }
    }

    let mut endpoints = [[0u8; 4]; 6];
    for i in 0..endpoint_count {
        for ch in 0..3 {
            endpoints[i][ch] = bc7_unquantize(raw_rgba[i][ch], info.color_bits, pbits[i]);
        }
        endpoints[i][3] = if info.alpha_bits > 0 {
            bc7_unquantize(raw_rgba[i][3], info.alpha_bits, pbits[i])
        } else {
            255
        };
    }

    let mut subset_of = [0usize; 16];
    if info.subsets == 2 {
        let p = BC7_PARTITION_2[partition & 63];
        for (i, s) in subset_of.iter_mut().enumerate() {
            *s = ((p >> (i * 2)) & 0x3) as usize;
        }
    } else if info.subsets == 3 {
        let p = BC7_PARTITION_3[partition & 63];
        for (i, s) in subset_of.iter_mut().enumerate() {
            *s = ((p >> (i * 2)) & 0x3) as usize;
        }
    }

    let mut idx1 = [0usize; 16];
    for (i, dst) in idx1.iter_mut().enumerate() {
        let is_anchor = i == 0
            || (info.subsets == 2 && i == BC7_ANCHOR_2[partition & 63] as usize)
            || (info.subsets == 3
                && (i == BC7_ANCHOR_3_2[partition & 63] as usize
                    || i == BC7_ANCHOR_3_3[partition & 63] as usize));
        let bits = (info.index_bits as usize) - usize::from(is_anchor);
        *dst = br.read_bits(bits) as usize;
    }

    let mut idx2 = [0usize; 16];
    if info.index2_bits > 0 {
        for (i, dst) in idx2.iter_mut().enumerate() {
            let bits = (info.index2_bits as usize) - usize::from(i == 0);
            *dst = br.read_bits(bits) as usize;
        }
    }

    let weights_for = |bits: u8| -> &'static [u16] {
        match bits {
            2 => &BC7_WEIGHTS_2,
            3 => &BC7_WEIGHTS_3,
            4 => &BC7_WEIGHTS_4,
            _ => &BC7_WEIGHTS_2,
        }
    };
    let w1_table = weights_for(info.index_bits);
    let w2_table = if info.index2_bits > 0 {
        weights_for(info.index2_bits)
    } else {
        w1_table
    };

    for i in 0..16 {
        let s = subset_of[i];
        let e0 = endpoints[s * 2];
        let e1 = endpoints[s * 2 + 1];
        let cw = if index_sel {
            w2_table[idx2[i]]
        } else {
            w1_table[idx1[i]]
        };
        let aw = if info.index2_bits > 0 {
            if index_sel {
                w1_table[idx1[i]]
            } else {
                w2_table[idx2[i]]
            }
        } else {
            cw
        };
        let mut px = [
            bc7_interp(e0[0], e1[0], cw),
            bc7_interp(e0[1], e1[1], cw),
            bc7_interp(e0[2], e1[2], cw),
            bc7_interp(e0[3], e1[3], aw),
        ];
        match rotation {
            1 => px.swap(0, 3),
            2 => px.swap(1, 3),
            3 => px.swap(2, 3),
            _ => {}
        }
        out[i] = px;
    }
}

#[cfg(test)]
pub(crate) fn build_test_dds(
    width: u32,
    height: u32,
    fourcc: &[u8; 4],
    dxgi_format: Option<u32>,
    payload: &[u8],
) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"DDS ");
    buf.extend_from_slice(&124u32.to_le_bytes());
    buf.extend_from_slice(&0x1007u32.to_le_bytes());
    buf.extend_from_slice(&height.to_le_bytes());
    buf.extend_from_slice(&width.to_le_bytes());
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes());
    buf.extend_from_slice(&[0u8; 44]);
    // DDS_PIXELFORMAT
    buf.extend_from_slice(&32u32.to_le_bytes());
    buf.extend_from_slice(&DDPF_FOURCC.to_le_bytes());
    buf.extend_from_slice(fourcc);
    buf.extend_from_slice(&[0u8; 20]);
    // caps + reserved
    buf.extend_from_slice(&0x1000u32.to_le_bytes());
    buf.extend_from_slice(&[0u8; 16]);
    if let Some(dxgi) = dxgi_format {
        buf.extend_from_slice(&dxgi.to_le_bytes());
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
    }
    buf.extend_from_slice(payload);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_bc1_bc2_bc3_bc5_and_bc7_dds() {
        // BC1: c0 = pure red (0xF800), c1 = pure blue (0x001F), row0=c0, row1=c1, row2=c2, row3=c3
        let mut bc1 = [0u8; 8];
        bc1[0..2].copy_from_slice(&0xF800u16.to_le_bytes());
        bc1[2..4].copy_from_slice(&0x001Fu16.to_le_bytes());
        bc1[4..8].copy_from_slice(&[0x00, 0x55, 0xAA, 0xFF]);
        let dds1 = DdsImage::parse(&build_test_dds(4, 4, b"DXT1", None, &bc1)).unwrap();
        let rgba1 = dds1.decode_mip_to_rgba8(0).unwrap();
        assert_eq!(&rgba1[0..4], &[255, 0, 0, 255]);
        assert_eq!(&rgba1[16..20], &[0, 0, 255, 255]);

        // BC2: explicit 4-bit alpha (0xF on pixel 0, 0x0 on pixel 1)
        let mut bc2 = [0u8; 16];
        bc2[0] = 0x0F;
        bc2[8..10].copy_from_slice(&0xFFFFu16.to_le_bytes());
        bc2[10..12].copy_from_slice(&0x0000u16.to_le_bytes());
        let dds2 = DdsImage::parse(&build_test_dds(4, 4, b"DXT3", None, &bc2)).unwrap();
        let rgba2 = dds2.decode_mip_to_rgba8(0).unwrap();
        assert_eq!(rgba2[3], 255);
        assert_eq!(rgba2[7], 0);

        // BC3: interpolated alpha (255 -> 0)
        let mut bc3 = [0u8; 16];
        bc3[0] = 255;
        bc3[1] = 0;
        bc3[2] = 0b001_000; // pixel 0 -> index 0 (255), pixel 1 -> index 1 (0)
        bc3[8..10].copy_from_slice(&0xFFFFu16.to_le_bytes());
        let dds3 = DdsImage::parse(&build_test_dds(4, 4, b"DXT5", None, &bc3)).unwrap();
        let rgba3 = dds3.decode_mip_to_rgba8(0).unwrap();
        assert_eq!(rgba3[3], 255);
        assert_eq!(rgba3[7], 0);

        // BC5 unorm: R=200, G=100
        let mut bc5 = [0u8; 16];
        bc5[0] = 200;
        bc5[1] = 200;
        bc5[8] = 100;
        bc5[9] = 100;
        let dds5 = DdsImage::parse(&build_test_dds(4, 4, b"ATI2", None, &bc5)).unwrap();
        let rgba5 = dds5.decode_mip_to_rgba8(0).unwrap();
        assert_eq!(&rgba5[0..4], &[200, 100, 0, 255]);

        // BC7 Mode 6 (DXGI 98): bit 6 set (0x40), 7-bit RGBA endpoints + P-bits, all indices 0
        let mut bc7 = [0u8; 16];
        let mut val: u128 = 0x40;
        // R0=0x7F, R1=0x7F, G0=0, G1=0, B0=0, B1=0, A0=0x7F, A1=0x7F, P0=1, P1=1
        val |= 0x7Fu128 << 7;
        val |= 0x7Fu128 << 14;
        val |= 0x7Fu128 << 49;
        val |= 0x7Fu128 << 56;
        val |= 1u128 << 63;
        val |= 1u128 << 64;
        bc7.copy_from_slice(&val.to_le_bytes());
        let dds7 = DdsImage::parse(&build_test_dds(4, 4, b"DX10", Some(98), &bc7)).unwrap();
        let rgba7 = dds7.decode_mip_to_rgba8(0).unwrap();
        assert_eq!(&rgba7[0..4], &[255, 1, 1, 255]);
    }
}
