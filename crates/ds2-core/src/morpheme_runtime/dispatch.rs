use super::*;
use crate::{equipment::EquippedWeapon, timeact::Timelines};

pub type Motion = (u32, [f32; 2]);

#[derive(Clone, Copy, Debug, Default)]
pub struct ExtraMotions {
    pub left: [Motion; 4],
    pub support: [Motion; 2],
}
impl ExtraMotions {
    pub fn read(category: &WeaponActionCategoryParam, motions: &ds2_formats::ParamFile) -> Self {
        let read = |slot| category.motion(motions, slot).unwrap_or_default();
        Self {
            left: [40, 41, 42, 43].map(read),
            support: [50, 51].map(read),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    Guard,
    Parry,
    Attack,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandButton {
    R1,
    R2,
    L1,
    L2,
}
impl HandButton {
    pub const ALL: [Self; 4] = [Self::R1, Self::R2, Self::L1, Self::L2];

    pub fn apply(self, stance: WeaponStance, kind: ActionKind, input: &mut crate::LocomotionInput) {
        use WeaponStance::*;
        match kind {
            ActionKind::Guard => input.block = true,
            ActionKind::Parry => input.parry_pressed = true,
            ActionKind::Attack => {
                let left = matches!(self, Self::L1 | Self::L2);
                let heavy = matches!(self, Self::R2 | Self::L2);
                input.dual_pressed = left && stance == Powerstance;
                input.left_pressed = left && stance == OneHanded;
                if matches!(stance, TwoHandedRight | TwoHandedLeft)
                    && left != (stance == TwoHandedLeft)
                {
                    input.support_light_pressed = !heavy;
                    input.shield_bash_pressed = heavy;
                } else if heavy {
                    input.heavy_attack_pressed = true
                } else {
                    input.attack_pressed = true
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Dispatch {
    pub kind: ActionKind,
    pub left: bool,
    pub motion: Motion,
    pub clip: i32,
    pub state: u16,
    pub attack: Option<AttackRoute>,
    pub guard: Option<GuardRoute>,
}

/// Resolve on a snapshot so inspecting another button cannot change playback.
pub struct ActionDispatchResolver<'a> {
    pub runtime: &'a MorphemeRuntime,
    pub timelines: &'a Timelines,
}
impl ActionDispatchResolver<'_> {
    pub fn request(
        stance: WeaponStance,
        button: HandButton,
        right: &EquippedWeapon,
        left: &EquippedWeapon,
    ) -> (bool, Motion) {
        use HandButton::*;
        use WeaponStance::*;
        let off = matches!(button, L1 | L2);
        let heavy = usize::from(matches!(button, R2 | L2));
        let bank = |w: &EquippedWeapon, b: usize| (w.motions[b][2 * heavy], w.speeds[b][2 * heavy]);
        match stance {
            OneHanded if off => (true, left.extra.left[2 * heavy]),
            Powerstance if off => (true, bank(right, 2)),
            OneHanded | Powerstance => (false, bank(right, 0)),
            TwoHandedRight | TwoHandedLeft => {
                let is_left = stance == TwoHandedLeft;
                let w = if is_left { left } else { right };
                (
                    is_left,
                    if off != is_left {
                        w.extra.support[heavy]
                    } else {
                        bank(w, 1)
                    },
                )
            }
        }
    }
    pub fn resolve(
        &self,
        stance: WeaponStance,
        button: HandButton,
        right: &EquippedWeapon,
        left: &EquippedWeapon,
    ) -> Option<Dispatch> {
        let (left, motion) = Self::request(stance, button, right, left);
        let code = motion.0;
        if code == 0 {
            return None;
        }
        let mut runtime = self.runtime.clone();
        runtime.set_float(
            "TwoHandStance",
            match stance {
                WeaponStance::TwoHandedLeft => -1.,
                WeaponStance::TwoHandedRight => 1.,
                _ => 0.,
            },
        );
        if let Some(route) = runtime.attack(code) {
            let clip = i32::try_from(route.selection.clip).ok()?;
            let t = self.timelines.get(&clip)?;
            if t.id != code {
                return None;
            }
            // A guard window can cover a damaging bash. Check whether its
            // category switch is a counter bank or also selects ordinary hits.
            let counter_window = t
                .parries
                .iter()
                .any(|p| t.hits.iter().all(|h| p.end <= h.time.end));
            let kind = if counter_window || (!t.parries.is_empty() && self.counter_bank(&route)) {
                ActionKind::Parry
            } else if !t.hits.is_empty() {
                ActionKind::Attack
            } else {
                return None;
            };
            return Some(Dispatch {
                kind,
                left,
                motion,
                clip,
                state: route.state,
                attack: Some(route),
                guard: None,
            });
        }
        runtime.set_guard(code, left);
        let guard = runtime.guard_route()?;
        let clip = i32::try_from(guard.hold.clip).ok()?;
        if self.timelines.get(&clip)?.id != code {
            return None;
        }
        Some(Dispatch {
            kind: ActionKind::Guard,
            left,
            motion,
            clip,
            state: *guard.hold.path.first()?,
            attack: None,
            guard: Some(guard),
        })
    }
    fn counter_bank(&self, route: &AttackRoute) -> bool {
        let Some(bank) = route
            .selection
            .path
            .iter()
            .rev()
            .filter_map(|&i| self.runtime.node(i))
            .find(|n| matches!(n.kind, Kind::Switch(_)))
        else {
            return true;
        };
        !bank
            .children
            .iter()
            .filter_map(|&id| self.runtime.select(id, Branch::Action))
            .filter_map(|s| self.timelines.get(&(s.clip as i32)))
            .any(|t| !t.hits.is_empty() && t.parries.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeact::{ActionTimeline, HitboxWindow, Window};
    use HandButton::*;
    use WeaponStance::*;

    #[test]
    fn custom_category_executes_with_relocated_controls() {
        let mut item = PlayerLoadout::default().unarmed();
        item.id = 99_000_001;
        let table = |name: &str, id, words: &[u32]| {
            let data: Vec<_> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            ds2_formats::ParamFile::parse(&ds2_formats::param::encode_param_table(
                name,
                1,
                true,
                false,
                &[(id, None, &data)],
            ))
            .unwrap()
        };
        let weapons = table("WEAPON_PARAM", item.id, &[0, 0, 0, 999, 777]);
        let types = table("WEAPON_TYPE_PARAM", 777, &[0; 9]);
        item.graph = WeaponGraphParams::read(&weapons, &types, item.id).unwrap();
        let code = 999_070_123;
        let mut slots = [0; 64];
        slots[2] = 4567;
        let categories = table("WEAPON_ACTION_CATEGORY_PARAM", 999, &slots);
        let motions = table(
            "WEAPON_ATTACK_MOTION_PARAM",
            4567,
            &[code, 0, 1f32.to_bits(), 1f32.to_bits()],
        );
        let category = WeaponActionCategoryParam::read(&categories, item.graph.category).unwrap();
        (item.motions[0][2], item.speeds[0][2]) = category.motion(&motions, 2).unwrap();
        let mut net = (*super::super::tests::synthetic().network).clone();
        net.nodes[10].id = 10;
        net.nodes[11].id = 11;
        net.nodes[2].inputs = vec![(10, 0)];
        net.nodes[2].kind = Kind::Switch(vec![2., 999.]);
        let Kind::Machine(m) = &mut net.nodes[0].kind else {
            unreachable!()
        };
        m.states[0].exits = vec![3, 4];
        m.states[4].requires = vec![1];
        m.conditions[0].test = Test::Control(11, Compare::Eq, Value::Float(70123.));
        m.conditions[1].test = Test::Message(7);
        net.messages.insert(7, "Attack_R".into());
        net.clips.insert(2, "a999_07_0123_test.nsa".into());
        let mut runtime = MorphemeRuntime::new(net);
        let window = Window {
            start: 0.1,
            end: 0.3,
        };
        for parry in [false, true] {
            let mut t = ActionTimeline {
                id: code,
                duration: 1.,
                ..Default::default()
            };
            if parry {
                t.parries.push(window)
            } else {
                t.hits.push(HitboxWindow {
                    time: window,
                    selector: 0,
                })
            }
            let timelines = Arc::new([(2, t)].into());
            let resolver = ActionDispatchResolver {
                runtime: &runtime,
                timelines: &timelines,
            };
            let d = resolver.resolve(OneHanded, R2, &item, &item).unwrap();
            assert_eq!(
                d.kind,
                if parry {
                    ActionKind::Parry
                } else {
                    ActionKind::Attack
                }
            );
            assert_eq!(
                runtime
                    .play_attack(&d.attack.unwrap(), d.left, 0, 0., 1.)
                    .unwrap()
                    .selection
                    .clip,
                2
            );
            assert_eq!(runtime.control(10), Some(Value::Float(999.)));
        }
    }
    #[test]
    fn shield_slots_follow_guard_and_counter_capabilities() {
        use ActionKind::*;
        let mut net = (*super::super::tests::synthetic().network).clone();
        // Both attack categories share one number and have different windows.
        net.nodes[2].kind = Kind::Switch(vec![701., 702.]);
        let Kind::Machine(machine) = &mut net.nodes[0].kind else {
            unreachable!()
        };
        machine.conditions[0].test = Test::Control(29, Compare::Eq, Value::Float(70123.));
        let hit = 701_070_123;
        let parry = 702_070_123;
        let guard = 703_080_456;
        net.clips.extend([
            (1, "a701_07_0123_hit.nsa".into()),
            (2, "a702_07_0123_parry.nsa".into()),
            (3, "a703_08_0456_guard.nsa".into()),
        ]);
        let mut add =
            |kind: Kind, children: Vec<u16>, inputs: Vec<(u16, u16)>, parent: u16, name: &str| {
                let id = net.nodes.len() as u16;
                net.nodes.push(NodeDef {
                    id,
                    kind,
                    children,
                    inputs,
                    parent,
                    name: name.into(),
                    flags: 0,
                    type_id: 0,
                });
                id
            };
        let [side, num, cat, cancel, speed, fraction] = [
            "GuardStance",
            "GuardID_Number",
            "GuardID_Category",
            "GuardCancelSpeedCategory",
            "GuardSpeed",
            "Fraction",
        ]
        .map(|name| {
            add(
                Kind::Control(Value::Float(1.)),
                vec![],
                vec![],
                0,
                &format!("ControlParameters|{name}"),
            )
        });
        let feather = || {
            Kind::Blend(BlendDef {
                knots: vec![],
                masks: vec![vec![0., 1.]],
                sync: false,
                additive: false,
            })
        };
        let edge = || Kind::Transition {
            duration: 0.15,
            sync: false,
        };
        let switch = add(Kind::Switch(vec![703.]), vec![3], vec![(cat, 0)], 0, "");
        let rate = add(Kind::Network, vec![switch], vec![(speed, 0)], 0, "");
        let start = add(feather(), vec![1, rate], vec![], 0, "");
        let fixed = add(Kind::Network, vec![switch], vec![(fraction, 0)], 0, "");
        let delta = add(Kind::Network, vec![1, 1], vec![], 0, "");
        let filter = add(Kind::Filter(vec![vec![0]]), vec![delta], vec![], 0, "");
        let blend = add(Kind::Network, vec![fixed, filter], vec![], 0, "");
        let hold = add(feather(), vec![1, blend], vec![], 0, "");
        let fade = add(edge(), vec![start, hold], vec![], 0, "");
        let entry = add(edge(), vec![1, 3], vec![], 0, "");
        let selected = add(edge(), vec![3, start], vec![], 0, "");
        let release = add(edge(), vec![hold, 1], vec![], 0, "");
        let states = [
            (start, vec![]),
            (hold, vec![]),
            (fade, vec![]),
            (entry, vec![0]),
            (selected, vec![1]),
            (release, vec![2]),
        ]
        .map(|(node, requires)| State {
            node,
            requires,
            ..Default::default()
        })
        .into();
        let conditions = [(side, 1.), (num, 80456.), (side, 0.), (cancel, 1.)]
            .map(|(pin, v)| Condition {
                test: Test::Control(pin, Compare::Eq, Value::Float(v)),
                invert: false,
                type_id: 0,
            })
            .into();
        let root = add(
            Kind::Machine(StateMachineDef {
                initial: 0,
                global: Default::default(),
                states,
                conditions,
            }),
            vec![start, hold],
            vec![],
            0,
            "",
        );
        net.nodes[switch as usize].parent = rate;
        net.nodes[rate as usize].parent = start;
        net.nodes[start as usize].parent = root;
        let runtime = MorphemeRuntime::new(net);
        let window = Window {
            start: 0.2,
            end: 0.4,
        };
        let timelines = Arc::new(
            [
                (
                    1,
                    ActionTimeline {
                        id: hit,
                        hits: vec![HitboxWindow {
                            time: window,
                            selector: 0,
                        }],
                        ..Default::default()
                    },
                ),
                (
                    2,
                    ActionTimeline {
                        id: parry,
                        parries: vec![window],
                        ..Default::default()
                    },
                ),
                (
                    3,
                    ActionTimeline {
                        id: guard,
                        ..Default::default()
                    },
                ),
            ]
            .into(),
        );
        let resolver = ActionDispatchResolver {
            runtime: &runtime,
            timelines: &timelines,
        };
        for (counter, kind) in [(parry, Parry), (hit, Attack)] {
            let mut w = PlayerLoadout::default().unarmed();
            for bank in &mut w.motions[..2] {
                bank[0] = guard;
                bank[2] = counter;
            }
            w.extra.support = [(hit, [1.; 2]); 2];
            let resolve = |stance, b| resolver.resolve(stance, b, &w, &w).unwrap().kind;
            assert_eq!(resolve(OneHanded, R1), Guard);
            assert_eq!(resolve(OneHanded, R2), kind);
            assert_eq!(
                HandButton::ALL.map(|b| resolve(TwoHandedRight, b)),
                [Guard, kind, Attack, Attack]
            );
        }
    }

    #[test]
    fn asymmetric_slots_mirror_the_active_hand() {
        let mut right = PlayerLoadout::default().unarmed();
        let mut left = right;
        for (base, w) in [(100, &mut right), (200, &mut left)] {
            for (i, bank) in w.motions.iter_mut().enumerate() {
                bank[0] = base + 10 * i as u32;
                bank[2] = bank[0] + 2;
            }
            w.extra.support = [(base + 50, [1.; 2]), (base + 51, [1.; 2])];
            w.extra.left[0].0 = base + 40;
            w.extra.left[2].0 = base + 42;
        }
        for (stance, expected) in [
            (OneHanded, [100, 102, 240, 242]),
            (TwoHandedRight, [110, 112, 150, 151]),
            (TwoHandedLeft, [250, 251, 210, 212]),
            (Powerstance, [100, 102, 120, 122]),
        ] {
            assert_eq!(
                HandButton::ALL.map(
                    |b| ActionDispatchResolver::request(stance, b, &right, &left)
                        .1
                        .0
                ),
                expected
            );
        }
    }
}
