//! SotFS little-endian 64-bit TAE. Absolute pointers, signed seconds, 30 Hz metadata.
use crate::MorphemeBundle;
use std::collections::HashMap;

#[derive(Debug)]
pub struct TimeActBank<'a> {
    pub timelines: Vec<TimeActTimeline<'a>>,
}
#[derive(Debug)]
pub struct TimeActTimeline<'a> {
    pub id: u32,
    pub frames: u32,
    pub events: Vec<TimeActEvent<'a>>,
    pub tracks: Vec<TimeActTrack>,
}
#[derive(Debug)]
pub struct TimeActTrack {
    pub kind: u32,
    pub indices: Vec<usize>,
}
#[derive(Debug)]
pub struct TimeActEvent<'a> {
    pub kind: u32,
    pub start: f32,
    pub end: f32,
    pub args: TimeActArg<'a>,
}
/// Includes alignment padding. TAE has no independent argument length field.
#[derive(Debug)]
pub struct TimeActArg<'a>(pub &'a [u8]);

#[derive(Debug, PartialEq, thiserror::Error)]
#[error("invalid SotFS TimeAct record at {0:#x}")]
pub struct Invalid(pub usize);
type Result<T> = std::result::Result<T, Invalid>;
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn bytes(&self, p: usize, n: usize) -> Result<&'a [u8]> {
        self.0.get(p..).and_then(|s| s.get(..n)).ok_or(Invalid(p))
    }
    fn word(&self, p: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes(p, 4)?.try_into().unwrap()))
    }
    fn ptr(&self, p: usize) -> Result<usize> {
        let v = u64::from_le_bytes(self.bytes(p, 8)?.try_into().unwrap());
        if v > self.0.len() as u64 {
            return Err(Invalid(p));
        }
        Ok(v as usize)
    }
    fn table(&self, p: usize, count: usize, stride: usize) -> Result<usize> {
        let base = self.ptr(p)?;
        if count > 0 && base == 0 {
            return Err(Invalid(p));
        }
        self.bytes(base, count.checked_mul(stride).ok_or(Invalid(p))?)?;
        Ok(base)
    }
}
impl<'a> TimeActBank<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        let r = Reader(data);
        if r.bytes(0, 8)? != b"TAE \0\0\0\xff"
            || r.word(8)? != 0x1000c
            || r.word(12)? as usize != data.len()
        {
            return Err(Invalid(0));
        }
        let count = r.word(84)? as usize;
        let table = r.table(88, count, 16)?;
        let mut timelines = Vec::new();
        let mut budget = data.len();
        for i in 0..count {
            let row = table + 16 * i;
            let id = r.word(row)?;
            let t = r.table(row + 8, 1, 48)?;
            let n = r.word(t + 32)? as usize;
            let g = r.word(t + 36)? as usize;
            let nt = r.word(t + 40)? as usize;
            let headers = r.table(t, n, 24)?;
            let groups = r.table(t + 8, g, 32)?;
            let times = r.table(t + 16, nt, 4)?;
            let info = r.table(t + 24, 1, 48)?;
            let frames = r.word(info + 28)?;
            let time = |p| {
                let v = r.ptr(p)?;
                if !(times..times + nt * 4).contains(&v) || v % 4 != 0 {
                    return Err(Invalid(p));
                }
                let f = f32::from_bits(r.word(v)?);
                if !f.is_finite() {
                    return Err(Invalid(v));
                }
                Ok(f)
            };
            let mut events = Vec::new();
            let mut tracks = Vec::new();
            for j in 0..n {
                budget = budget.checked_sub(24).ok_or(Invalid(t))?;
                let h = headers + 24 * j;
                let start = time(h)?;
                let end = time(h + 8)?;
                let z = r.table(h + 16, 1, 16)?;
                let next = if j + 1 < n { r.ptr(h + 40)? } else { groups };
                if end < start || z < headers + 24 * n || r.ptr(z + 8)? != z + 16 || next > groups {
                    return Err(Invalid(h));
                }
                let args = TimeActArg(data.get(z + 16..next).ok_or(Invalid(z))?);
                events.push(TimeActEvent {
                    kind: r.word(z)?,
                    start,
                    end,
                    args,
                });
            }
            let mut seen = vec![false; n];
            for j in 0..g {
                budget = budget.checked_sub(32).ok_or(Invalid(t))?;
                let h = groups + 32 * j;
                let len = r.ptr(h)?;
                let refs = r.table(h + 8, len, 8)?;
                let kind = r.word(r.table(h + 16, 1, 4)?)?;
                let mut indices = Vec::new();
                for k in 0..len {
                    let off = r
                        .ptr(refs + 8 * k)?
                        .checked_sub(headers)
                        .ok_or(Invalid(h))?;
                    let index = off / 24;
                    if off % 24 != 0 || index >= n || seen[index] {
                        return Err(Invalid(h));
                    }
                    seen[index] = true;
                    indices.push(index);
                }
                tracks.push(TimeActTrack { kind, indices });
            }
            if seen.contains(&false) {
                return Err(Invalid(t));
            }
            timelines.push(TimeActTimeline {
                id,
                frames,
                events,
                tracks,
            });
        }
        Ok(Self { timelines })
    }
}

/// Static animation source and duration-track bindings only. No graph execution.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipTracks {
    pub timeline: u32,
    pub seconds: f32,
    /// (user data, normalized end) for the named CancelControl tracks.
    pub cancels: Vec<(u32, f32)>,
    /// AttackSpeedControl user data and normalized start/end.
    pub speeds: Vec<(u32, f32, f32)>,
}
pub fn clip_tracks(bundle: &MorphemeBundle, raw: &[u8]) -> HashMap<i32, ClipTracks> {
    let payload =
        |c: &crate::MorphemeBundleChunk| raw.get(c.payload_offset..)?.get(..c.payload_size);
    let mut tracks = HashMap::new();
    for c in bundle.chunks.iter().filter(|c| c.asset_type == 4) {
        let Some(data) = payload(c) else { continue };
        let r = Reader(data);
        let (Ok(count), Ok(name), Ok(32)) = (r.word(0), r.ptr(8), r.ptr(24)) else {
            continue;
        };
        if !(1..=256).contains(&count) || r.bytes(32, count as usize * 12).is_err() {
            continue;
        }
        let name = data[name..].split(|&x| x == 0).next().unwrap_or_default();
        tracks.insert(c.asset_id, (name, &data[32..32 + count as usize * 12]));
    }
    let mut out = HashMap::new();
    for net in bundle
        .chunks
        .iter()
        .filter(|c| c.asset_type == 10)
        .filter_map(payload)
    {
        // SourceAnim immediately precedes its SourceEventTrackSet. Its three arrays
        // (discrete, curve, duration) have relative offsets from the set at +64.
        for pos in (0..net.len().saturating_sub(151)).step_by(16) {
            let r = Reader(&net[pos..]);
            if r.word(12) != Ok(192) || r.word(88) != Ok(88) {
                continue;
            }
            let seconds = f32::from_bits(r.word(40).unwrap());
            let n = r.word(128).unwrap() as usize;
            if !seconds.is_finite() || seconds <= 0. || n > 256 {
                continue;
            }
            let set = Reader(&net[pos + 64..]);
            let Ok(base) = set.table(72, n, 8) else {
                continue;
            };
            if set.ptr(80).ok() != Some(base + n * 8) {
                continue;
            }
            let mut binding = ClipTracks {
                seconds,
                ..Default::default()
            };
            let mut found = false;
            for i in 0..n {
                let Ok(track) = set.word(base + i * 8) else {
                    continue;
                };
                let Some(&(name, events)) = tracks.get(&track) else {
                    continue;
                };
                for event in events.as_chunks::<12>().0 {
                    let r = Reader(event);
                    let start = f32::from_bits(r.word(0).unwrap());
                    let duration = f32::from_bits(r.word(4).unwrap());
                    let key = r.word(8).unwrap();
                    if name == b"TimeAct" && events.len() == 12 {
                        binding.timeline = key;
                        found = true;
                    } else if (0.0..=1.0).contains(&start)
                        && duration > 0.
                        && start + duration <= 1.00001
                    {
                        let end = (start + duration).min(1.);
                        if name == b"AttackSpeedControl" && matches!(key, 150 | 151) {
                            binding.speeds.push((key, start, end));
                        } else if name.starts_with(b"CancelControl_") {
                            binding.cancels.push((key, end));
                        }
                    }
                }
            }
            if found {
                out.entry(r.word(20).unwrap() as i32).or_insert(binding);
            }
        }
    }
    out
}

/// Prefer explicit network links. Unreferenced NSA assets can still have a
/// player timeline named by the decimal aXX_YY_ZZZZ motion code.
pub fn resolve_tracks(
    bank: &TimeActBank,
    mut tracks: HashMap<i32, ClipTracks>,
    binder: &crate::Bnd4Archive,
) -> HashMap<i32, ClipTracks> {
    let clips: std::collections::HashSet<_> = binder
        .entries()
        .iter()
        .filter(|e| e.name.as_deref().is_some_and(|n| n.ends_with(".nsa")))
        .filter_map(|e| e.id)
        .collect();
    tracks.retain(|clip, _| clips.contains(clip));
    let ids: std::collections::HashSet<_> = bank.timelines.iter().map(|t| t.id).collect();
    for entry in binder.entries() {
        let (Some(clip), Some(path)) = (entry.id, entry.name.as_deref()) else {
            continue;
        };
        if tracks.get(&clip).is_some_and(|b| ids.contains(&b.timeline)) {
            continue;
        }
        let Some(timeline) = motion_id(path).filter(|id| ids.contains(id)) else {
            continue;
        };
        let Ok(data) = binder.entry_bytes(entry.index) else {
            continue;
        };
        let Ok(bits) = Reader(&data).word(0x28) else {
            continue;
        };
        let seconds = f32::from_bits(bits);
        if seconds.is_finite() && seconds > 0. {
            tracks.insert(
                clip,
                ClipTracks {
                    timeline,
                    seconds,
                    ..Default::default()
                },
            );
        }
    }
    tracks
}

fn motion_id(path: &str) -> Option<u32> {
    let name = path
        .rsplit(['/', '\\'])
        .next()?
        .strip_suffix(".nsa")?
        .strip_prefix('a')?;
    let mut fields = name.split('_');
    let mut id = 0;
    for width in [2, 2, 4] {
        let digits = fields.next()?;
        if digits.len() != width || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        id = id * 10u32.pow(width as u32) + digits.parse::<u32>().ok()?;
    }
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decimal_motion_code() {
        assert_eq!(motion_id("chr/a32_01_0011_test.nsa"), Some(32010011));
        assert_eq!(motion_id("a00_12_0021.nsa"), Some(120021));
        assert_eq!(motion_id("a32_1_0011.nsa"), None);
    }
    fn put(b: &mut [u8], p: usize, v: usize) {
        b[p..p + 4].copy_from_slice(&(v as u32).to_le_bytes())
    }
    fn synthetic() -> Vec<u8> {
        let mut b = vec![0; 832];
        b[..8].copy_from_slice(b"TAE \0\0\0\xff");
        for (p, v) in [(8, 0x1000c), (12, 832), (84, 2), (88, 192)] {
            put(&mut b, p, v)
        }
        for i in 0..2 {
            let t = 224 + i * 48;
            let z = 320 + i * 256;
            let kind = if i == 0 { 2200 } else { 999999 };
            for (p, v) in [
                (192 + i * 16, i + 1),
                (200 + i * 16, t),
                (t, z + 64),
                (t + 8, z + 128),
                (t + 16, z + 48),
                (t + 24, z),
                (t + 32, 1),
                (t + 36, 1),
                (t + 40, 2),
                (z + 28, 30),
                (z + 48, (-0.1f32).to_bits() as usize),
                (z + 52, 1f32.to_bits() as usize),
                (z + 64, z + 48),
                (z + 72, z + 52),
                (z + 80, z + 96),
                (z + 96, kind),
                (z + 104, z + 112),
                (z + 112, 123),
                (z + 128, 1),
                (z + 136, z + 192),
                (z + 144, z + 160),
                (z + 160, kind),
                (z + 192, z + 64),
            ] {
                put(&mut b, p, v)
            }
        }
        b
    }
    #[test]
    fn borrowed_events_and_tracks() {
        let b = synthetic();
        let bank = TimeActBank::parse(&b).unwrap();
        assert_eq!(bank.timelines.len(), 2);
        assert_eq!(bank.timelines[0].events[0].kind, 2200);
        let t = &bank.timelines[1];
        assert_eq!(t.tracks[0].indices, [0]);
        assert_eq!(t.events[0].kind, 999999);
        assert_eq!(t.events[0].start, -0.1);
        assert_eq!(t.events[0].args.0, &b[688..704]);
        assert_eq!(t.events[0].args.0[0], 123);
    }
    #[test]
    fn reject_bad_offsets_counts_and_times() {
        let b = synthetic();
        for i in 0..b.len() {
            assert!(TimeActBank::parse(&b[..i]).is_err())
        }
        for p in [
            0, 8, 84, 88, 200, 204, 224, 256, 368, 384, 400, 424, 448, 512,
        ] {
            let mut bad = b.clone();
            put(&mut bad, p, u32::MAX as usize);
            assert!(TimeActBank::parse(&bad).is_err(), "{p}");
        }
    }

    #[test]
    fn network_links_clip_via_duration_asset_ids() {
        let chunk =
            |asset_type, asset_id, payload_offset, payload_size| crate::MorphemeBundleChunk {
                asset_type,
                asset_id,
                payload_offset,
                payload_size,
                guid: [0; 16],
                alignment: 16,
                platform_flags: 0,
            };
        let bundle = MorphemeBundle {
            chunks: vec![
                chunk(10, 1, 0, 192),
                chunk(4, 17, 192, 80),
                chunk(4, 18, 272, 80),
                chunk(4, 19, 352, 80),
            ],
            ..Default::default()
        };
        let mut raw = vec![0; 432];
        for (off, val) in [
            (12, 192),
            (20, 7),
            (40, 2f32.to_bits() as usize),
            (88, 88),
            (128, 3),
            (136, 88),
            (144, 112),
            (152, 17),
            (160, 18),
            (168, 19),
            (352, 2),
            (360, 56),
            (376, 32),
            (388, 0.25f32.to_bits() as usize),
            (392, 150),
            (396, 0.5f32.to_bits() as usize),
            (400, 0.25f32.to_bits() as usize),
            (404, 151),
        ] {
            put(&mut raw, off, val)
        }
        for (pos, name, key) in [(192, "TimeAct", 123), (272, "CancelControl_Move", 31)] {
            for (off, val) in [
                (0, 1),
                (8, 44),
                (24, 32),
                (36, 0.5f32.to_bits() as usize),
                (40, key),
            ] {
                put(&mut raw, pos + off, val)
            }
            raw[pos + 44..pos + 44 + name.len()].copy_from_slice(name.as_bytes());
        }
        raw[408..426].copy_from_slice(b"AttackSpeedControl");
        let bindings = clip_tracks(&bundle, &raw);
        assert_eq!(
            bindings[&7],
            ClipTracks {
                timeline: 123,
                seconds: 2.,
                cancels: vec![(31, 0.5)],
                speeds: vec![(150, 0., 0.25), (151, 0.5, 0.75)]
            }
        );
        put(&mut raw, 136, usize::MAX);
        assert!(clip_tracks(&bundle, &raw).is_empty());
    }
}
