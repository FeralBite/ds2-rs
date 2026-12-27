//! SotFS x64 SimpleBundle. Every pointer is relative to its owning record.
//! Node, state, condition, animation and binder indices are separate namespaces.
use crate::{FormatError, MorphemeBundle, ParamFile};
use std::collections::BTreeMap;
type Result<T> = std::result::Result<T, FormatError>;
fn bad() -> FormatError {
    FormatError::MalformedRecord {
        format: "Morpheme network",
        detail: "invalid offset, count or reference".into(),
    }
}
#[derive(Clone, Copy)]
struct View<'a>(&'a [u8]);
impl<'a> View<'a> {
    fn at(self, p: usize) -> Result<Self> {
        Ok(Self(self.0.get(p..).ok_or_else(bad)?))
    }
    fn bytes<const N: usize>(self, p: usize) -> Result<[u8; N]> {
        self.at(p)?.0.first_chunk().copied().ok_or_else(bad)
    }
    fn h(self, p: usize) -> Result<u16> {
        Ok(u16::from_le_bytes(self.bytes(p)?))
    }
    fn w(self, p: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes(p)?))
    }
    fn f(self, p: usize) -> Result<f32> {
        Ok(f32::from_bits(self.w(p)?))
    }
    fn ptr(self, p: usize) -> Result<usize> {
        usize::try_from(u64::from_le_bytes(self.bytes(p)?)).map_err(|_| bad())
    }
    fn sub(self, p: usize) -> Result<Self> {
        self.at(self.ptr(p)?)
    }
    fn ids(self, p: usize, count: u16) -> Result<Vec<u16>> {
        let v = self.sub(p)?;
        (0..count as usize).map(|i| v.h(i * 2)).collect()
    }
    fn strings(self) -> Result<BTreeMap<u32, String>> {
        let n = self.w(0)? as usize;
        let ids = self.sub(8)?;
        let offsets = self.sub(16)?;
        let data = self.sub(24)?;
        let data = View(data.0.get(..self.w(4)? as usize).ok_or_else(bad)?);
        let mut out = BTreeMap::new();
        if n > 65536 {
            return Err(bad());
        }
        for i in 0..n {
            let s = data.at(offsets.w(i * 4)? as usize)?.0;
            let end = s.iter().take(4096).position(|x| *x == 0).ok_or_else(bad)?;
            out.insert(
                ids.w(4 * i)?,
                String::from_utf8_lossy(&s[..end]).into_owned(),
            );
        }
        Ok(out)
    }
}
#[derive(Clone, Debug)]
pub struct MorphemeNetwork {
    pub root: u16,
    pub nodes: Vec<NodeDef>,
    pub messages: BTreeMap<u32, String>,
    pub clips: BTreeMap<u32, String>,
    /// Ordered normalized foot contacts from discrete event tracks.
    pub contacts: BTreeMap<u32, Vec<f32>>,
}
#[derive(Clone, Debug)]
pub struct NodeDef {
    pub id: u16,
    pub name: String,
    pub type_id: u32,
    pub flags: u16,
    pub parent: u16,
    pub children: Vec<u16>,
    pub inputs: Vec<(u16, u16)>,
    pub kind: Kind,
}
#[derive(Clone, Debug)]
pub enum Kind {
    Network,
    Control(Value),
    Machine(StateMachineDef),
    Switch(Vec<f32>),
    Blend(BlendDef),
    /// Channels removed from the child transform buffer, per animation set.
    Filter(Vec<Vec<u32>>),
    Transition {
        duration: f32,
        sync: bool,
    },
    Leaf {
        clip: u32,
        looping: bool,
        seconds: f32,
    },
    Opaque(Vec<u8>),
}
#[derive(Clone, Debug)]
pub struct BlendDef {
    /// The extra knot on a wrapping axis maps back to child zero.
    pub knots: Vec<f32>,
    pub masks: Vec<Vec<f32>>,
    pub sync: bool,
    pub additive: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Float(f32),
    Int(i32),
    Bool(bool),
    Vector([f32; 3]),
}
#[derive(Clone, Debug)]
pub struct StateMachineDef {
    pub initial: u16,
    pub states: Vec<State>,
    pub global: State,
    pub conditions: Vec<Condition>,
}
#[derive(Clone, Debug, Default)]
pub struct State {
    pub node: u16,
    pub requires: Vec<u16>,
    pub exits: Vec<u16>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Compare {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}
#[derive(Clone, Copy, Debug)]
pub enum Test {
    Message(u32),
    Control(u16, Compare, Value),
    Progress(f32),
    Event(u32),
    EventRange(u32, u32),
    AtEnd,
    Unknown,
}
#[derive(Clone, Copy, Debug)]
pub struct Condition {
    pub type_id: u16,
    pub invert: bool,
    pub test: Test,
}
impl View<'_> {
    fn condition(self) -> Result<Condition> {
        let type_id = self.h(0)?;
        let id = self.h(72)?;
        let test = match type_id {
            601 => Test::Message(self.w(72)?),
            602 => Test::Event(self.w(84)?),
            603 if self.f(84)? == 1. => Test::AtEnd,
            603 => Test::Progress(self.f(84)?),
            618 => Test::EventRange(self.w(84)?, self.w(88)?),
            625 => Test::Control(id, Compare::Eq, Value::Int(self.w(80)? as i32)),
            627 => Test::Control(id, Compare::Eq, Value::Float(self.f(80)?)),
            606 | 608 | 623 | 624 => {
                let inclusive = self.bytes::<1>(80)?[0] != 0;
                let op = match (type_id, inclusive) {
                    (606 | 623, true) => Compare::Ge,
                    (606 | 623, false) => Compare::Gt,
                    (_, true) => Compare::Le,
                    _ => Compare::Lt,
                };
                let value = if type_id < 620 {
                    Value::Float(self.f(76)?)
                } else {
                    Value::Int(self.w(76)? as i32)
                };
                Test::Control(id, op, value)
            }
            _ => Test::Unknown,
        };
        Ok(Condition {
            type_id,
            invert: self.bytes::<1>(2)?[0] != 0,
            test,
        })
    }
    fn machine(self, children: &[u16]) -> Result<StateMachineDef> {
        let initial = self.h(16)?;
        let count = self.h(18)? as usize;
        if count != children.len() || initial as usize >= count {
            return Err(bad());
        }
        let nc = self.h(42)?;
        let table = self.sub(48)?;
        let conditions = (0..nc as usize)
            .map(|i| self.at(table.ptr(i * 8)?)?.condition())
            .collect::<Result<_>>()?;
        // Bound total expansion even for malicious records which alias
        // every list to the same large region of the machine.
        let mut remaining = self.0.len() / 2;
        let mut read = |v: Self| -> Result<State> {
            remaining = remaining
                .checked_sub(v.h(2)? as usize + v.h(34)? as usize)
                .ok_or_else(bad)?;
            let requires = v.ids(8, v.h(2)?)?;
            let exits = v.ids(40, v.h(34)?)?;
            if requires.iter().any(|&k| k >= nc) || exits.iter().any(|&k| k as usize >= count) {
                return Err(bad());
            }
            Ok(State {
                node: v.h(0)?,
                requires,
                exits,
            })
        };
        let table = self.sub(24)?;
        let states = (0..count)
            .map(|i| read(table.at(48 * i)?))
            .collect::<Result<Vec<_>>>()?;
        if states.iter().map(|s| s.node).ne(children.iter().copied()) {
            return Err(bad());
        }
        let global = read(self.sub(32)?)?;
        Ok(StateMachineDef {
            initial,
            states,
            global,
            conditions,
        })
    }
    fn node(self, id: u16, name: String) -> Result<NodeDef> {
        if self.h(6)? != id {
            return Err(bad());
        }
        let type_id = self.w(0)?;
        let children = self.ids(32, self.h(10)?)?;
        let pins = self.sub(40)?;
        let inputs: Vec<_> = (0..self.bytes::<1>(14)?[0] as usize)
            .map(|j| Ok((pins.h(j * 4)?, pins.h(j * 4 + 2)?)))
            .collect::<Result<_>>()?;
        let attr = |index| self.at(self.sub(48)?.ptr(index * 24usize)?);
        let kind = match type_id {
            9 => Kind::Network,
            10 => Kind::Machine(attr(0)?.machine(&children)?),
            20 => Kind::Control(Value::Float(attr(0)?.f(16)?)),
            21 => {
                let a = attr(0)?;
                Kind::Control(Value::Vector([a.f(16)?, a.f(20)?, a.f(24)?]))
            }
            23 => Kind::Control(Value::Bool(attr(0)?.bytes::<1>(16)?[0] != 0)),
            24 => Kind::Control(Value::Int(attr(0)?.w(16)? as i32)),
            104 => {
                let src = attr(1)?;
                Kind::Leaf {
                    clip: src.w(116)?,
                    seconds: src.f(136)?,
                    looping: attr(0)?.bytes::<1>(16)?[0] != 0,
                }
            }
            105 => {
                let sets = self.h(16)? as usize;
                if sets == 0 || sets > 64 || children.len() != 1 {
                    return Err(bad());
                }
                Kind::Filter(
                    (0..sets)
                        .map(|i| {
                            let a = attr(i)?;
                            let count = u16::try_from(a.w(16)?).map_err(|_| bad())?;
                            let data = a.sub(24)?;
                            (0..count as usize)
                                .map(|j| data.w(j * 4))
                                .collect::<Result<Vec<_>>>()
                        })
                        .collect::<Result<_>>()?,
                )
            }
            107 | 108 | 114 => {
                let slots = self.h(16)? as usize;
                let feather = type_id == 114;
                if inputs.is_empty()
                    || children.len() < 2
                    || (type_id != 108 && children.len() != 2)
                    || (feather && (slots == 0 || !slots.is_multiple_of(6) || slots > 384))
                    || (!feather && slots != 5)
                {
                    return Err(bad());
                }
                let axis = attr(0)?;
                let count = axis.w(16)? as usize;
                if count != children.len() && count != children.len() + 1 {
                    return Err(bad());
                }
                let floats = |a: Self, n: usize| {
                    let v = a.sub(24)?;
                    (0..n)
                        .map(|j| {
                            v.f(j * 4)
                                .and_then(|x| x.is_finite().then_some(x).ok_or_else(bad))
                        })
                        .collect::<Result<Vec<_>>>()
                };
                let knots = floats(axis, count)?;
                let mut masks = vec![];
                if feather {
                    for set in 0..slots / 6 {
                        let a = attr(1 + set * 6)?;
                        // Trajectory channel precedes the rig channel count.
                        let weights = floats(a, a.h(18)? as usize)?;
                        if weights.is_empty() || weights.iter().any(|v| !(0.0..=1.0).contains(v)) {
                            return Err(bad());
                        }
                        masks.push(weights);
                    }
                }
                Kind::Blend(BlendDef {
                    knots,
                    masks,
                    sync: self.sub(48)?.ptr(if feather { 48 } else { 24 })? != 0,
                    additive: type_id == 107 && self.w(88)? == 13,
                })
            }
            131 => {
                let a = attr(0)?;
                let v = a.sub(24)?;
                let n = a.w(16)? as usize;
                if n != children.len() && n != children.len() + 1 {
                    return Err(bad());
                }
                Kind::Switch((0..n).map(|i| v.f(i * 4)).collect::<Result<_>>()?)
            }
            400 | 402 => Kind::Transition {
                duration: attr(0)?.f(16)?,
                sync: type_id == 400,
            },
            _ => Kind::Opaque(self.0.to_vec()),
        };
        Ok(NodeDef {
            id,
            name,
            type_id,
            flags: self.h(4)?,
            parent: self.h(8)?,
            children,
            inputs,
            kind,
        })
    }
}
impl MorphemeNetwork {
    /// Pass the same decompressed bytes used for the bundle chunk offsets.
    pub fn parse(bundle: &MorphemeBundle, raw: &[u8]) -> Result<Self> {
        let chunk = |ty| {
            let c = bundle
                .chunks
                .iter()
                .find(|c| c.asset_type == ty)
                .ok_or_else(bad)?;
            Ok::<_, FormatError>(View(
                View(raw)
                    .at(c.payload_offset)?
                    .0
                    .get(..c.payload_size)
                    .ok_or_else(bad)?,
            ))
        };
        let clips = chunk(13)?.sub(0)?.strings()?;
        let net = chunk(10)?;
        let mut graph = Self::decode(net, clips)?;
        let mut tracks = BTreeMap::new();
        for c in bundle.chunks.iter().filter(|c| c.asset_type == 3) {
            let data = View(
                View(raw)
                    .at(c.payload_offset)?
                    .0
                    .get(..c.payload_size)
                    .ok_or_else(bad)?,
            );
            let name = data.sub(8)?.0.split(|&x| x == 0).next().unwrap_or_default();
            if !name.windows(4).any(|w| w.eq_ignore_ascii_case(b"foot")) {
                continue;
            }
            let n = data.w(0)? as usize;
            if !(2..=256).contains(&n) {
                continue;
            }
            let events = data.sub(24)?;
            let times = (0..n)
                .map(|i| events.f(i * 12))
                .collect::<Result<Vec<_>>>()?;
            if times.iter().all(|x| (0.0..1.0).contains(x)) && times.windows(2).all(|p| p[0] < p[1])
            {
                tracks.insert(c.asset_id, times);
            }
        }
        let offsets = net.sub(152)?;
        for node in &graph.nodes {
            let Kind::Leaf { clip, .. } = node.kind else {
                continue;
            };
            let index = node.id as usize;
            let end = if index + 1 == graph.nodes.len() {
                net.ptr(224)?
            } else {
                offsets.ptr(8 * (index + 1))?
            };
            let v = View(net.0.get(offsets.ptr(index * 8)?..end).ok_or_else(bad)?);
            let source = v.at(v.sub(48)?.ptr(24)?)?;
            // SourceAnim + 96, followed by SourceEventTrackSet at +64.
            if source.0.len() < 248 || source.w(108)? != 192 {
                continue;
            }
            let set = source.at(160)?;
            let count = set.w(16)? as usize;
            if !(1..=256).contains(&count) {
                continue;
            }
            let ids = set.sub(24)?;
            for i in 0..count {
                if let Some(track) = tracks.get(&ids.w(i * 8)?) {
                    graph.contacts.insert(clip, track.clone());
                    break;
                }
            }
        }
        Ok(graph)
    }
    fn decode(v: View<'_>, clips: BTreeMap<u32, String>) -> Result<Self> {
        if v.w(0)? != 9 {
            return Err(bad());
        }
        let count = v.w(144)? as usize;
        if count == 0 || count > 65535 {
            return Err(bad());
        }
        let mut names = v.sub(200)?.strings()?;
        let messages = v.sub(208)?.strings()?;
        let offsets = v.sub(152)?;
        let mut nodes = Vec::new();
        for i in 0..count {
            let start = offsets.ptr(i * 8)?;
            let end = if i + 1 == count {
                v.ptr(224)?
            } else {
                offsets.ptr(i * 8 + 8)?
            };
            let n = View(v.0.get(start..end).ok_or_else(bad)?)
                .node(i as u16, names.remove(&(i as u32)).unwrap_or_default())
                .map_err(|_| FormatError::MalformedRecord {
                    format: "NodeDef",
                    detail: format!("node {i}"),
                })?;
            let invalid = |&k: &u16| k != u16::MAX && k as usize >= count;
            if invalid(&n.parent)
                || n.children.iter().any(invalid)
                || n.inputs.iter().any(|p| invalid(&p.0))
                || matches!(n.kind,Kind::Leaf{clip,..} if !clips.contains_key(&clip))
            {
                return Err(bad());
            }
            nodes.push(n);
        }
        let root = *nodes[0].children.first().ok_or_else(bad)?;
        if root as usize >= count {
            return Err(bad());
        }
        Ok(Self {
            root,
            nodes,
            messages,
            clips,
            contacts: Default::default(),
        })
    }
}

/// First 57 words reference WeaponAttackMotion rows. The final seven
/// words have a different interpretation and are kept separate.
pub struct WeaponActionCategoryParam(pub [u32; 64]);
impl WeaponActionCategoryParam {
    pub fn motion(&self, motions: &ParamFile, slot: usize) -> Result<(u32, [f32; 2])> {
        let id = *self.0[..57].get(slot).ok_or_else(bad)?;
        let row = View(motions.table().row_bytes(motions.as_bytes(), id, 16)?);
        let rates = [row.f(8)?, row.f(12)?];
        if !rates.iter().all(|x| x.is_finite()) {
            return Err(bad());
        }
        Ok((row.w(0)?, rates))
    }

    pub fn read(file: &ParamFile, id: u32) -> Result<Self> {
        let row = file.table().row_bytes(file.as_bytes(), id, 256)?;
        let mut words = [0; 64];
        for (i, x) in words.iter_mut().enumerate() {
            *x = View(row).w(i * 4)?;
        }
        Ok(Self(words))
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WeaponGraphParams {
    pub category: u32,
    pub weapon_type: u32,
    pub poses: [u32; 8],
}
impl WeaponGraphParams {
    pub fn read(weapons: &ParamFile, types: &ParamFile, id: u32) -> Result<Self> {
        let row = View(weapons.table().row_bytes(weapons.as_bytes(), id, 20)?);
        let weapon_type = row.w(16)?;
        let t = View(types.table().row_bytes(types.as_bytes(), weapon_type, 36)?);
        let mut poses = [0; 8];
        for (i, x) in poses.iter_mut().enumerate() {
            *x = t.w(4 + i * 4)?
        }
        Ok(Self {
            category: row.w(12)?,
            weapon_type,
            poses,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn word(b: &mut [u8], p: usize, x: u32) {
        b[p..p + 4].copy_from_slice(&x.to_le_bytes())
    }
    fn half(b: &mut [u8], p: usize, x: u16) {
        b[p..p + 2].copy_from_slice(&x.to_le_bytes())
    }
    fn synthetic() -> Vec<u8> {
        // Network -> machine with two states and a message edge.
        let mut b = vec![0; 6 * 1024];
        word(&mut b, 144, 6);
        word(&mut b, 152, 256);
        word(&mut b, 200, 320);
        word(&mut b, 208, 320);
        word(&mut b, 224, 6144);
        for (i, (ty, children)) in [
            (9, &[1][..]),
            (10, &[2, 3, 4]),
            (8000, &[]),
            (131, &[2, 5]),
            (402, &[2, 3]),
            (24, &[]),
        ]
        .into_iter()
        .enumerate()
        {
            let o = i * 1024;
            word(&mut b, 256 + 8 * i, o as u32);
            let n = &mut b[o..];
            word(n, 0, ty);
            half(n, 6, i as u16);
            half(n, 10, children.len() as u16);
            word(n, 32, 400);
            word(n, 48, 424);
            word(n, 424, 448);
            for (j, &id) in children.iter().enumerate() {
                half(n, 400 + j * 2, id)
            }
            let a = &mut n[448..];
            match ty {
                10 => {
                    half(a, 18, 3);
                    word(a, 24, 64);
                    word(a, 32, 208);
                    half(a, 42, 1);
                    word(a, 48, 256);
                    word(a, 256, 288);
                    for i in 0..3 {
                        half(a, 64 + i * 48, 2 + i as u16)
                    }
                    half(a, 98, 1);
                    word(a, 104, 208);
                    half(a, 272, 2);
                    half(a, 162, 1);
                    word(a, 168, 116);
                    half(a, 288, 601);
                    word(a, 360, 77);
                }
                131 => {
                    word(a, 16, 2);
                    word(a, 24, 32);
                    word(a, 36, 1f32.to_bits());
                }
                402 => word(a, 16, 0.2f32.to_bits()),
                _ => {}
            }
        }
        b
    }
    #[test]
    fn clip_reference_and_condition_payloads() {
        let mut b = synthetic();
        let node = &mut b[2048..3072];
        word(node, 0, 104);
        word(node, 448, 512);
        word(node, 464, 1);
        word(node, 512 + 116, 42);
        word(node, 512 + 136, 1.5f32.to_bits());
        assert!(MorphemeNetwork::decode(View(&b), BTreeMap::new()).is_err());
        let graph =
            MorphemeNetwork::decode(View(&b), BTreeMap::from([(42, "test".into())])).unwrap();
        assert!(matches!(
            graph.nodes[2].kind,
            Kind::Leaf {
                clip: 42,
                looping: true,
                seconds: 1.5
            }
        ));
        let mut c = [0; 96];
        half(&mut c, 0, 627);
        half(&mut c, 72, 29);
        word(&mut c, 80, 17f32.to_bits());
        c[2] = 1;
        assert!(matches!(
            View(&c).condition().unwrap(),
            Condition {
                test: Test::Control(29, Compare::Eq, Value::Float(17.)),
                invert: true,
                ..
            }
        ));
        half(&mut c, 0, 603);
        word(&mut c, 84, 1f32.to_bits());
        assert!(matches!(View(&c).condition().unwrap().test, Test::AtEnd));
        half(&mut c, 0, 618);
        word(&mut c, 84, 10);
        word(&mut c, 88, 20);
        assert!(matches!(
            View(&c).condition().unwrap().test,
            Test::EventRange(10, 20)
        ));
    }
    #[test]
    fn network_tables_and_bad_references() {
        let mut b = synthetic();
        let parse = |b: &[u8]| MorphemeNetwork::decode(View(b), BTreeMap::new());
        let g = parse(&b).unwrap();
        assert_eq!(g.root, 1);
        let Kind::Machine(m) = &g.nodes[1].kind else {
            panic!()
        };
        assert_eq!(m.states[0].exits, [2]);
        assert_eq!(m.states[2].requires, [0]);
        assert!(matches!(m.conditions[0].test, Test::Message(77)));
        assert!(matches!(g.nodes[2].kind, Kind::Opaque(_)));
        assert!(matches!(&g.nodes[3].kind,Kind::Switch(v) if v==&[0.,1.]));
        assert!(matches!(
            g.nodes[4].kind,
            Kind::Transition { sync: false, .. }
        ));
        assert!(parse(&b[..5000]).is_err());
        half(&mut b, 1024 + 448 + 272, 99);
        assert!(parse(&b).is_err());
        word(&mut b, 256 + 8, u32::MAX);
        assert!(parse(&b).is_err());
    }
}

#[cfg(test)]
mod blend_tests {
    use super::*;
    #[test]
    fn blend_attributes_are_relative_bounded_and_finite() {
        for (ty, count, task) in [(107, 2, 12), (108, 3, 18), (114, 2, 12), (107, 2, 13)] {
            let mut b = vec![0; 512];
            let mut put = |i: usize, x: u32| b[i..i + 4].copy_from_slice(&x.to_le_bytes());
            put(0, ty);
            put(10, count);
            put(14, 1);
            put(16, if ty == 114 { 6 } else { 5 });
            put(32, 144);
            put(40, 152);
            put(48, 160);
            put(88, task);
            put(160, 320);
            put(336, count);
            put(344, 32);
            for i in 0..count {
                put(352 + 4 * i as usize, (i as f32).to_bits());
            }
            if ty == 114 {
                put(184, 384);
                put(400, 3 << 16);
                put(408, 32);
                put(420, 0.25f32.to_bits());
                put(424, 1f32.to_bits());
            }
            let Kind::Blend(def) = View(&b).node(0, String::new()).unwrap().kind else {
                panic!()
            };
            assert_eq!(def.knots.len(), count as usize);
            assert_eq!(def.additive, task == 13);
            if ty == 114 {
                assert_eq!(def.masks[0], [0., 0.25, 1.]);
            }
            b[352..356].copy_from_slice(&f32::NAN.to_le_bytes());
            assert!(View(&b).node(0, String::new()).is_err());
        }
    }
}
