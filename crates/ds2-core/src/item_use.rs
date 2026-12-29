//! Belt actions own an independent Morpheme clock. Only TimeAct edges spend inventory.
use crate::{
    ActionState, DerivedStats, defense,
    equipment::*,
    ezstate::EventFlagStore,
    morpheme_runtime::{ItemUseRoute, MorphemeRuntime},
    sp_effect_runtime::{ApplyOutcome, SpEffectRuntime},
    timeact::{ClipTimeline, Timelines},
};
use ds2_formats::sp_effect::SpEffectScript;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub struct Consumables {
    pub items: BTreeMap<u32, ItemParamRecord>,
    pub active_item_effects: BTreeMap<u32, SpEffectScript>,
    pub limits: EstusMaxReinforceRecord,
    pub agility_speeds: AgilitySpeedTable,
}

pub struct ItemContext<'a> {
    pub data: &'a Consumables,
    pub loadout: &'a mut PlayerLoadout,
    pub bag: &'a mut ItemBag,
    pub effects: &'a mut SpEffectRuntime,
    pub max_hp: i32,
    pub timelines: &'a Timelines,
}
#[derive(Debug, PartialEq, Eq)]
pub enum StartItemOutcome {
    Started,
    Empty,
    Unsupported,
    Rejected,
}

#[derive(Debug)]
struct Action {
    id: u32,
    effect: Option<u32>,
    ty: ItemTypeRecord,
    route: ItemUseRoute,
    repeat: bool,
    committed: bool,
    spent: bool,
    clip_ticks: u64,
}
#[derive(Default, Debug)]
pub struct ItemUseController {
    action: Option<Action>,
    cap_weight: f32,
    movement: ItemTypeRecord,
}
impl ItemUseController {
    pub fn active(&self) -> bool {
        self.action.is_some()
    }
    pub fn route(&self) -> Option<&ItemUseRoute> {
        Some(&self.action.as_ref()?.route)
    }
    pub fn cancel(&mut self) {
        *self = Self::default()
    }
    pub fn try_start(
        &mut self,
        ctx: &ItemContext<'_>,
        graph: &MorphemeRuntime,
        hollow: bool,
        flags: Option<&EventFlagStore>,
    ) -> StartItemOutcome {
        use StartItemOutcome::*;
        if self.active() {
            return Rejected;
        }
        let Some(slot) = ctx.loadout.active_belt_item() else {
            return Empty;
        };
        let id = slot.id;
        let data = ctx.data;
        let Some(item) = data.items.get(&id) else {
            return Unsupported;
        };
        let Some(ty) = item.item_type else {
            return Unsupported;
        };
        if item.enchant_type() != 0 {
            return Unsupported;
        }
        let empty = ctx.bag.display_count(id) == 0;
        // Keep the refillable's category. Its machine branches on IsDrinkUp;
        // item_id_when_failure may point to a completely different consumable.
        let effect = if empty {
            if !item.special_reset || ctx.bag.count(id) == 0 {
                return Empty;
            }
            None
        } else {
            let Some(usage) = item.item_usage else {
                return Unsupported;
            };
            let level = ctx.bag.entries[&id].reinforce_level;
            let Some(key) =
                item.reinforced_effect_id(level, data.limits, &data.active_item_effects)
            else {
                return Unsupported;
            };
            match ctx
                .effects
                .can_apply(key, item, &data.active_item_effects[&key], ctx.max_hp)
            {
                ApplyOutcome::Unsupported => return Unsupported,
                ApplyOutcome::RejectedDuplicate => return Rejected,
                ApplyOutcome::Applied => {}
            }
            if !usage.permit_offline
                || !matches!((usage.condition, hollow), (1, false) | (6, true) | (7, _))
                || (usage.event_flag > 0
                    && !flags.is_some_and(|f| f.read(usage.event_flag as u32) != 0))
            {
                return Rejected;
            }
            Some(key)
        };
        let a = ctx.loadout.effective_attrs_with(Some(ctx.effects));
        let speed = item.motion_speed_rate
            * data
                .agility_speeds
                .scale_for(DerivedStats::compute_agility(a.attunement, a.adaptability));
        if !speed.is_finite() || speed <= 0. {
            return Unsupported;
        }
        let mut graph = graph.clone();
        let Some(start) = graph.begin_item_use(ty.item_motion_type, speed, empty) else {
            return Unsupported;
        };
        if !ctx.timelines.contains_key(&(start.clip as i32)) {
            return Unsupported;
        }
        self.movement = ty;
        self.action = Some(Action {
            id,
            effect,
            ty,
            route: ItemUseRoute { graph, blend: 0. },
            repeat: false,
            committed: false,
            spent: false,
            clip_ticks: 0,
        });
        Started
    }
    pub fn queue_repeat(&mut self, ctx: &ItemContext<'_>) {
        if let Some(a) = &mut self.action
            && a.effect.is_some()
            && ctx.data.items[&a.id]
                .item_usage
                .is_some_and(|u| u.allow_multiple_use)
            && ctx.bag.display_count(a.id) > u32::from(!a.committed)
            && let Some(p) = &a.route.graph.playback
            && ctx
                .timelines
                .get(&(p.selection.clip as i32))
                .is_some_and(|t| t.crossed_item_commit(-1., p.selection.seconds))
        {
            a.repeat = true;
        }
    }
    pub fn can_cancel_recovery(&self, timeline: Option<&ClipTimeline>) -> bool {
        self.action.as_ref().is_none_or(|a| {
            a.spent
                && a.route
                    .graph
                    .playback
                    .as_ref()
                    .is_some_and(|p| timeline.is_some_and(|t| !t.item_lock_active(p.elapsed)))
        })
    }
    pub fn cancellable(&self, timelines: &Timelines) -> bool {
        self.can_cancel_recovery(
            self.route()
                .and_then(|r| timelines.get(&(r.graph.playback.as_ref()?.selection.clip as i32))),
        )
    }
    /// Interpolate from unrestricted locomotion to the authored fraction of walk speed.
    pub fn speed_limit(&self, base_walk: f32, max_speed: f32) -> Option<f32> {
        (self.cap_weight > 0.).then(|| {
            max_speed
                + (base_walk * self.movement.item_use_max_speed.clamp(0., 1.) - max_speed)
                    * self.cap_weight
        })
    }
    pub fn tick_60hz(&mut self, ctx: &mut ItemContext<'_>, state: ActionState, moving: bool) {
        if !defense::free(state) {
            self.cancel();
            return;
        }
        let Some(a) = &mut self.action else {
            self.cap_weight = (self.cap_weight - step(self.movement.speed_return_sec)).max(0.);
            return;
        };
        self.cap_weight = (self.cap_weight + step(a.ty.speed_change_sec)).min(1.);
        let graph = &mut a.route.graph;
        let walking = moving && a.ty.item_use_max_speed > 0.;
        a.route.blend = if walking {
            (a.route.blend + step(a.ty.speed_change_sec)).min(1.)
        } else {
            (a.route.blend - step(a.ty.speed_return_sec)).max(0.)
        };
        graph.set_item_move_blend(a.route.blend);
        let Some(p) = graph.playback.as_mut() else {
            self.cancel();
            return;
        };
        let Some(t) = ctx.timelines.get(&(p.selection.clip as i32)) else {
            self.cancel();
            return;
        };
        let prev = p.elapsed;
        a.clip_ticks += 1;
        p.elapsed = (a.clip_ticks as f32 * p.speed / 60.).min(p.selection.seconds);
        p.normalized = p.elapsed / p.selection.seconds;
        let done = p.elapsed >= p.selection.seconds;
        if !a.committed
            && t.crossed_item_commit(prev, p.elapsed)
            && let Some(key) = a.effect
        {
            let item = &ctx.data.items[&a.id];
            let script = &ctx.data.active_item_effects[&key];
            if ctx.effects.can_apply(key, item, script, ctx.max_hp) != ApplyOutcome::Applied
                || !ctx.bag.consume_one(a.id)
            {
                self.cancel();
                return;
            }
            ctx.effects.apply_active_item(key, item, script, ctx.max_hp);
            ctx.loadout.sync_belt_with_bag(ctx.bag);
            a.committed = true;
            a.spent = true;
            graph.set_drink_up(ctx.bag.display_count(a.id) == 0);
        }
        if done {
            if a.committed && (a.repeat || ctx.bag.display_count(a.id) == 0) {
                graph.request_item_use_loop(ctx.bag.display_count(a.id) == 0);
            }
            a.clip_ticks = 0;
            a.repeat = false;
            a.committed = false;
            if graph.next_item_stage().is_none() {
                self.action = None
            }
        }
    }
}
fn step(seconds: f32) -> f32 {
    1. / (60. * seconds).max(1.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use StartItemOutcome::*;
    use ds2_formats::{
        ParamFile,
        morpheme_network::*,
        param::encode_param_table,
        sp_effect::*,
        timeact::{ClipTracks, TimeActArg, TimeActEvent, TimeActTimeline},
    };
    fn graph() -> MorphemeRuntime {
        let machine = StateMachineDef {
            initial: 0,
            global: State::default(),
            states: vec![
                State {
                    node: 1,
                    exits: vec![2],
                    ..Default::default()
                },
                State {
                    node: 2,
                    ..Default::default()
                },
                State {
                    node: 3,
                    requires: vec![0],
                    ..Default::default()
                },
            ],
            conditions: vec![Condition {
                type_id: 0,
                invert: false,
                test: Test::Message(72),
            }],
        };
        let leaf = |clip| Kind::Leaf {
            clip,
            seconds: 1.5,
            looping: false,
        };
        let nodes = [
            Kind::Machine(machine),
            leaf(7),
            Kind::Switch(vec![811., 812.]),
            Kind::Transition {
                duration: 0.,
                sync: false,
            },
            leaf(13),
            leaf(14),
            Kind::Control(Value::Float(0.)),
            Kind::Control(Value::Int(0)),
            Kind::Machine(StateMachineDef {
                initial: 0,
                global: State::default(),
                states: vec![
                    State {
                        node: 4,
                        exits: vec![2],
                        ..Default::default()
                    },
                    State {
                        node: 9,
                        ..Default::default()
                    },
                    State {
                        node: 10,
                        requires: vec![0],
                        ..Default::default()
                    },
                ],
                conditions: vec![Condition {
                    type_id: 0,
                    invert: false,
                    test: Test::Control(7, Compare::Gt, Value::Int(0)),
                }],
            }),
            leaf(15),
            Kind::Transition {
                duration: 0.,
                sync: false,
            },
        ]
        .into_iter()
        .enumerate()
        .map(|(i, kind)| NodeDef {
            id: i as u16,
            kind,
            type_id: 0,
            parent: 0,
            flags: 0,
            name: match i {
                2 => "BT_ItemUse",
                6 => "ControlParameters|ItemUseCategory",
                7 => "ControlParameters|IsDrinkUp",
                _ => "",
            }
            .into(),
            children: match i {
                2 => vec![8, 5],
                10 => vec![4, 9],
                3 => vec![1, 2],
                _ => vec![],
            },
            inputs: vec![(6, 0)],
        })
        .collect();
        MorphemeRuntime::new(MorphemeNetwork {
            nodes,
            root: 0,
            messages: [(72, "ItemUse".into())].into(),
            contacts: Default::default(),
            clips: Default::default(),
        })
    }
    fn fixture(flask: bool, mut run: impl FnMut(&mut ItemUseController, &mut ItemContext<'_>)) {
        let table = |name: &str, rows: &[(u32, Option<&str>, &[u8])]| {
            ParamFile::parse(&encode_param_table(name, 1, true, false, rows)).unwrap()
        };
        let mut item = [0; 84];
        item[4..8].copy_from_slice(&91i32.to_le_bytes());
        item[56..60].copy_from_slice(&1f32.to_le_bytes());
        item[64] = 2;
        item[68] = 9;
        item[74] = 5;
        item[79] = 8;
        let mut failed = item;
        failed[64] = 3;
        let mut ty = [0; 28];
        ty[0] = 12;
        ty[24] = 8;
        ty[16..20].copy_from_slice(&811u32.to_le_bytes());
        let mut other = ty;
        other[16..20].copy_from_slice(&812u32.to_le_bytes());
        let mut items = ItemParamRecord::parse_with_usage(
            &table("ITEM_PARAM", &[(11, None, &item), (12, None, &failed)]),
            &table("ITEM_TYPE_PARAM", &[(2, None, &ty), (3, None, &other)]),
            &table("ITEM_USAGE_PARAM", &[(9, None, &[0, 0, 0, 0, 7, 76, 0, 0])]),
        );
        let levels = join_flask_levels(
            &mut items,
            &table(
                "ESTUS_FLASK_LV_DATA_PARAM",
                &[(1, None, &[if flask { 11 } else { 12 }, 0, 0, 0, 1, 0, 0, 0])],
            ),
        );
        let mut bag = ItemBag::new(levels);
        assert_eq!(bag.add(11, 1, &items), 1);
        let mut loadout = PlayerLoadout::default();
        loadout.belt[0] = Some(BeltItem {
            id: 11,
            icon_id: 0,
            max_num: 5,
            special_reset: flask,
        });
        let script = SpEffectScript {
            heals: vec![SpEffectHeal {
                kind: HealKind::FlatHp(120.),
                time_sec: 1.,
                ends_when_max_hp: true,
            }],
            ..Default::default()
        };
        let data = Consumables {
            items,
            active_item_effects: [(91, script)].into(),
            ..Default::default()
        };
        let timeline = || {
            ClipTimeline::compile(
                &TimeActTimeline {
                    id: 17,
                    frames: 45,
                    tracks: vec![],
                    events: [(220000, 0.5), (220100, 0.)]
                        .map(|(kind, start)| TimeActEvent {
                            kind,
                            start,
                            end: 1.1,
                            args: TimeActArg(&[]),
                        })
                        .into(),
                },
                &ClipTracks {
                    seconds: 1.5,
                    ..Default::default()
                },
            )
        };
        let timelines =
            std::sync::Arc::new([(13, timeline()), (14, timeline()), (15, timeline())].into());
        run(
            &mut ItemUseController::default(),
            &mut ItemContext {
                data: &data,
                loadout: &mut loadout,
                bag: &mut bag,
                effects: &mut SpEffectRuntime::default(),
                max_hp: 500,
                timelines: &timelines,
            },
        );
    }
    fn advance(c: &mut ItemUseController, x: &mut ItemContext<'_>, ticks: usize) {
        for _ in 0..ticks {
            c.tick_60hz(x, ActionState::Idle, false)
        }
    }
    #[test]
    fn hit_stun_before_commit_preserves_item() {
        for flask in [true, false] {
            fixture(flask, |c, x| {
                assert_eq!(c.try_start(x, &graph(), false, None), Started);
                advance(c, x, 24);
                c.tick_60hz(
                    x,
                    ActionState::Stagger {
                        remaining_frames: 8,
                    },
                    false,
                );
                advance(c, x, 60);
                let mut hp = 1;
                x.effects.tick_60hz(&mut hp, 500);
                assert_eq!(hp, 1);
                assert!(!c.active());
                assert_eq!(x.bag.display_count(11), 1);
            });
        }
    }
    #[test]
    fn flask_commit_failure_and_refill() {
        fixture(true, |c, x| {
            assert_eq!(c.try_start(x, &graph(), false, None), Started);
            advance(c, x, 29);
            assert_eq!(x.bag.display_count(11), 1);
            advance(c, x, 1);
            assert_eq!(x.bag.display_count(11), 0);
            assert_eq!(x.bag.count(11), 1);
            assert_eq!(x.loadout.active_belt_item().unwrap().id, 11);
            assert!(!c.cancellable(x.timelines));
            advance(c, x, 38);
            assert!(c.cancellable(x.timelines));
            advance(c, x, 120);
            assert_eq!(x.effects.active.len(), 1);
            assert_eq!(c.try_start(x, &graph(), false, None), Started);
            let clip = |c: &ItemUseController| {
                c.route()
                    .unwrap()
                    .graph
                    .playback
                    .as_ref()
                    .unwrap()
                    .selection
                    .clip
            };
            assert_eq!(clip(c), 13);
            advance(c, x, 90);
            assert_eq!(clip(c), 15);
            advance(c, x, 90);
            assert!(!c.active());
            assert_eq!(x.bag.count(11), 1);
            assert_eq!(x.effects.active.len(), 1);
            assert_eq!(x.bag.display_count(11), 0);
            x.bag.recharge_on_rest();
            assert_eq!(x.bag.display_count(11), x.bag.flask_max_charges());
        });
    }
    #[test]
    fn stack_depletion_clears_slot() {
        fixture(false, |c, x| {
            assert_eq!(c.try_start(x, &graph(), false, None), Started);
            advance(c, x, 30);
            assert!(!x.bag.entries.contains_key(&11));
            assert!(x.loadout.active_belt_item().is_none());
            let mut hp = 1;
            x.effects.tick_60hz(&mut hp, 500);
            assert_eq!(hp, 3);
        });
    }
    #[test]
    fn unsupported_never_starts() {
        fixture(false, |c, x| {
            let mut data = x.data.clone();
            let mut reject = |data: &Consumables| {
                let ctx = ItemContext {
                    data,
                    loadout: x.loadout,
                    bag: x.bag,
                    effects: x.effects,
                    max_hp: x.max_hp,
                    timelines: x.timelines,
                };
                assert_eq!(c.try_start(&ctx, &graph(), false, None), Unsupported);
                assert!(!c.active());
                assert_eq!(ctx.bag.count(11), 1);
            };
            for tag in [
                SpEffectUnsupportedMask::PROJECTILE,
                SpEffectUnsupportedMask::WARP,
                SpEffectUnsupportedMask::SOUL,
            ] {
                let mut unsupported = data.clone();
                unsupported.active_item_effects.insert(
                    91,
                    SpEffectScript {
                        unsupported_tags: tag,
                        ..Default::default()
                    },
                );
                reject(&unsupported);
            }
            data.items.get_mut(&11).unwrap().flags[0] = 1;
            reject(&data);
        });
    }
}
