//! SotFS NVG2. Face edge references pack an edge index and a side bit.
use crate::{BinaryCursor, FormatError};
use glam::Vec3;

#[derive(Debug, Clone)]
pub struct Face {
    pub vertices: [usize; 3],
    pub neighbors: [Option<usize>; 3],
    pub flags: u32,
}
#[derive(Debug, Clone, Default)]
pub struct Ngp {
    pub vertices: Vec<Vec3>,
    pub faces: Vec<Face>,
}
const NAME: &str = "NVG2";
fn invalid() -> FormatError {
    FormatError::MalformedRecord {
        format: NAME,
        detail: "invalid mesh range or reference".into(),
    }
}
fn offset(c: &mut BinaryCursor) -> Result<usize, FormatError> {
    usize::try_from(c.read_u64_le(NAME)?).map_err(|_| invalid())
}
fn words<const N: usize>(c: &mut BinaryCursor) -> Result<[usize; N], FormatError> {
    let mut out = [0; N];
    for x in &mut out {
        *x = c.read_u16_le(NAME)? as usize;
    }
    Ok(out)
}
impl Ngp {
    pub fn parse(bytes: &[u8]) -> Result<Self, FormatError> {
        let mut c = BinaryCursor::new(bytes);
        c.expect_magic(NAME, *b"NVG2")?;
        let version = c.read_u32_le(NAME)?;
        if version != 2 {
            return Err(FormatError::UnsupportedVersion {
                format: NAME,
                version: version.to_string(),
            });
        }
        let count = c.read_u32_le(NAME)? as usize;
        let groups = c.read_u32_le(NAME)? as usize;
        c.seek(20, NAME)?;
        let references = c.read_u32_le(NAME)? as usize;
        c.seek(32, NAME)?;
        let mut floor = 64usize
            .checked_add(count.checked_mul(8).ok_or_else(invalid)?)
            .ok_or_else(invalid)?;
        if count == 0 || floor > bytes.len() {
            return Err(invalid());
        }
        let mut tables = [0; 4];
        for entry in &mut tables {
            let start = offset(&mut c)?;
            if start < floor || start > bytes.len() {
                return Err(invalid());
            }
            floor = start;
            *entry = start;
        }
        let [links, end_links, refs, end_refs] = tables;
        if groups > (end_links - links) / 36 || references > (end_refs - refs) / 4 {
            return Err(invalid());
        }
        let mut boundaries = Vec::new();
        let mut result = Self::default();
        for _ in 0..count {
            let mesh = offset(&mut c)?;
            if mesh < floor {
                return Err(invalid());
            }
            let mut m = BinaryCursor::new(bytes);
            m.seek(mesh, NAME)?;
            m.read_bytes(40, NAME)?;
            let nv = m.read_u32_le(NAME)? as usize;
            let [nt, ne] = words(&mut m)?;
            m.read_bytes(16, NAME)?;
            let mut sections = [0; 6];
            for s in &mut sections {
                *s = offset(&mut m)?;
            }
            floor = m.offset();
            for (&s, stride, n) in sections
                .iter()
                .zip([12, 4, 12, 16, 0, 0])
                .zip([nv, nt, nt, ne, 0, 0])
                .map(|((s, k), n)| (s, k, n))
            {
                if s < floor || s > bytes.len() || n > (bytes.len() - s) / stride.max(1) {
                    return Err(invalid());
                }
                floor = s + stride * n;
            }
            let [a, f, t, e, _, _] = sections;
            let base = result.vertices.len();
            m.seek(a, NAME)?;
            for _ in 0..nv {
                let p = Vec3::new(
                    m.read_f32_le(NAME)?,
                    m.read_f32_le(NAME)?,
                    m.read_f32_le(NAME)?,
                );
                if !p.is_finite() {
                    return Err(invalid());
                }
                result.vertices.push(p);
            }
            let mut boundary = vec![None; ne];
            let first = result.faces.len();
            for i in 0..nt {
                m.seek(f + 4 * i, NAME)?;
                let flags = m.read_u32_le(NAME)?;
                m.seek(t + 12 * i, NAME)?;
                let ids = words::<3>(&mut m)?;
                let refs = words::<3>(&mut m)?;
                if ids.iter().any(|&j| j >= nv) {
                    return Err(invalid());
                }
                let mut neighbors = [None; 3];
                for (k, r) in refs.into_iter().enumerate() {
                    if r / 2 >= ne {
                        return Err(invalid());
                    }
                    m.seek(e + 16 * (r / 2), NAME)?;
                    let [u, v, _, _, _, _, l, h] = words(&mut m)?;
                    let sides = [l, h];
                    let other = sides[1 - r % 2];
                    if u >= nv || v >= nv || sides.iter().any(|&x| x != 0x7fff && x >= nt) {
                        return Err(invalid());
                    }
                    // Retail collapsed triangles can reuse stale half-edges. Seal these portals.
                    if sides[r % 2] == i
                        && other != i
                        && [u, v].contains(&ids[k])
                        && [u, v].contains(&ids[(k + 1) % 3])
                    {
                        if other == 0x7fff {
                            boundary[r / 2] = Some((first + i, k));
                        } else {
                            neighbors[k] = Some(first + other);
                        }
                    }
                }
                result.faces.push(Face {
                    vertices: ids.map(|j| base + j),
                    neighbors,
                    flags,
                });
            }
            boundaries.push(boundary);
        }
        // The global portal table pairs runs of packed boundary-edge IDs.
        let endpoint = |index: usize| -> Result<(usize, usize), FormatError> {
            if index >= references {
                return Err(invalid());
            }
            let mut r = BinaryCursor::new(bytes);
            r.seek(refs + index * 4, NAME)?;
            let packed = r.read_u32_le(NAME)? as usize;
            boundaries
                .get((packed >> 17) & 0x7f)
                .and_then(|edges| edges.get(packed & 0x7fff))
                .copied()
                .flatten()
                .ok_or_else(invalid)
        };
        let mut total = 0;
        for group in 0..groups {
            c.seek(links + 36 * group + 16, NAME)?;
            let [length, _, a, b] = words(&mut c)?;
            total += length;
            if total > references / 2 {
                return Err(invalid());
            }
            for j in 0..length {
                let (i, k) = endpoint(a + j)?;
                let (n, l) = endpoint(b + j)?;
                for t in 0..2 {
                    let x = result.vertices[result.faces[i].vertices[(k + t) % 3]];
                    let y = result.vertices[result.faces[n].vertices[(l + 1 - t) % 3]];
                    if !x.abs_diff_eq(y, 0.001) {
                        return Err(invalid());
                    }
                }
                result.faces[i].neighbors[k] = Some(n);
                result.faces[n].neighbors[l] = Some(i);
            }
        }
        Ok(result)
    }
}

#[test]
fn triangle_and_corruption() {
    let mut b = vec![0u8; 288];
    b[..4].copy_from_slice(b"NVG2");
    for (i, n) in [
        (4, 2u32),
        (8, 1),
        (32, 72),
        (40, 72),
        (48, 72),
        (56, 72),
        (64, 72),
        (112, 3),
        (116, 1 + 3 * 65536),
        (136, 184),
        (144, 220),
        (152, 224),
        (160, 236),
        (168, 284),
        (176, 288),
        (196, 1f32.to_bits()),
        (216, 1f32.to_bits()),
        (220, 7),
    ] {
        b[i..i + 4].copy_from_slice(&n.to_le_bytes());
    }
    for i in 0..3 {
        b[224 + i * 2] = i as u8;
        b[230 + i * 2] = 2 * i as u8;
        b[236 + i * 16] = i as u8;
        b[238 + i * 16] = ((i + 1) % 3) as u8;
        b[250 + i * 16..252 + i * 16].copy_from_slice(&32767u16.to_le_bytes());
    }
    assert_eq!(Ngp::parse(&b).unwrap().faces[0].neighbors, [None; 3]);
    for n in 0..b.len() {
        assert!(Ngp::parse(&b[..n]).is_err())
    }
    for i in [0, 4, 8, 64, 112, 136, 184, 224, 230, 250] {
        let mut bad = b.clone();
        bad[i..i + 4].fill(255);
        assert!(Ngp::parse(&bad).is_err());
    }
}
