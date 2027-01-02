use super::*;
const YES: Input = Input {
    confirm: true,
    cancel: false,
    movement: 0,
};
const BACK: Input = Input {
    confirm: false,
    cancel: true,
    movement: 0,
};
const IDLE: Input = Input {
    confirm: false,
    cancel: false,
    movement: 0,
};
const DT: f32 = 1. / 60.;

#[test]
#[ignore = "requires DS2_GAME_DIR and regulation configuration"]
fn verify_retail_majula_ezstate_bonfire_and_talk() {
    let vfs = ds2_vfs::VirtualFileSystem::from_env(None).unwrap();
    let map = MapScripts::load("m10_04_00_00", "english", |p| {
        vfs.read_decompressed(&ds2_vfs::VfsPath::parse(p).ok()?)
            .ok()
    })
    .unwrap();
    assert!(!map.items.is_empty() && !map.item_lots.is_empty());
    let mut rt = EzStateRuntime::new(&map);
    let mut c = CharacterState::from_start(
        Default::default(),
        crate::equipment::ItemBag::new(map.flask_levels.clone()),
    );
    assert_eq!(rt.debug.scripts, 2);
    let (&id, &pos) = map.bonfires.first_key_value().unwrap();
    for _ in 0..4 {
        rt.step_with_character(DT, pos, IDLE, Some(&mut c));
    }
    println!(
        "{} machines, {} generators, {} fires, faults {:?}",
        rt.instances.len(),
        map.generators.len(),
        map.bonfires.len(),
        rt.debug.faults
    );
    assert!(!rt.world.captures());
    let light = rt.world.prompt.clone().unwrap();
    assert_eq!(light.entity, id);
    assert!(!light.label.text.is_empty());
    rt.step_with_character(DT, pos, YES, Some(&mut c));
    assert_eq!(rt.world.bonfire.lit.read(id), 1);
    rt.step_with_character(DT, pos, IDLE, Some(&mut c));
    assert_ne!(rt.world.prompt.as_ref().unwrap().label.id, light.label.id);
    rt.step_with_character(DT, pos, YES, Some(&mut c));
    assert!(rt.world.bonfire.resting && rt.world.bonfire.refill_hp_stamina_estus);
    assert!(!rt.world.bonfire.menu.choices.is_empty());
    assert!(rt.debug.hits.contains_key(&(1, 130131)));
    rt.step_with_character(DT, pos, BACK, Some(&mut c));
    assert!(rt.world.bonfire.exited && !rt.world.bonfire.resting);
    let object = rt
        .instances
        .iter()
        .find_map(|i| (!i.local.event.talk).then_some(i.local.guide).flatten())
        .unwrap()
        .0;
    let p = map.objects[&object];
    rt.step_with_character(DT, p, IDLE, Some(&mut c));
    assert_eq!(rt.world.prompt.as_ref().unwrap().entity, object);
    rt.step_with_character(DT, p, YES, Some(&mut c));
    if rt.world.captures() {
        rt.step_with_character(DT, p, YES, Some(&mut c));
    }
    assert!(!rt.world.captures());
    let npc = rt
        .instances
        .iter()
        .find(|i| {
            i.local.event.talk
                && i.local.guide.is_some()
                && map.enabled(i.local.event.owner, &rt.world)
        })
        .unwrap()
        .local
        .event
        .owner;
    let pos = map.generators[&npc];
    rt.step_with_character(DT, pos, IDLE, Some(&mut c));
    let talk = rt.world.prompt.as_ref().unwrap();
    assert_eq!(talk.entity, npc);
    assert!(!talk.label.text.is_empty());
    rt.step_with_character(DT, pos, YES, Some(&mut c));
    let line = rt
        .world
        .dialogue
        .as_ref()
        .unwrap()
        .message
        .as_ref()
        .unwrap();
    assert!(!line.text.is_empty());
    let first = line.id;
    rt.step_with_character(DT, pos, YES, Some(&mut c));
    assert_ne!(
        rt.world
            .dialogue
            .as_ref()
            .and_then(|d| d.message.as_ref())
            .map(|l| l.id),
        Some(first)
    );
    rt.step_with_character(DT, pos, BACK, Some(&mut c));
    assert!(!rt.world.captures());
    let speakers: Vec<_> = rt
        .instances
        .iter()
        .filter(|i| i.local.event.talk && i.local.guide.is_some())
        .map(|i| i.local.event.owner)
        .collect();
    // Initial Herald placement and gift lot, which also names an unrelated item.
    let herald = 205;
    let p = map.generators[&herald];
    let flask = map.item_lots[&1700000].item_id[0];
    assert!(map.items[&flask].special_reset && map.items[&flask].belt_equippable());
    assert_eq!(c.bag.count(flask), 0);
    let mut award = false;
    let mut event = false;
    for _ in 0..120 {
        let input = if rt.world.prompt.as_ref().is_some_and(|q| q.entity == herald)
            || rt.world.has_dialogue()
        {
            YES
        } else {
            IDLE
        };
        rt.step_with_character(DT, p, input, Some(&mut c));
        if let Some(d) = &rt.world.dialogue {
            assert_eq!(d.speaker, herald);
            award |= d.kind == WindowKind::ItemAward;
            event |= award && d.kind == WindowKind::EventMsg;
        } else if event && rt.focus.is_none() {
            break;
        }
    }
    assert!(award && event && rt.focus.is_none() && !rt.world.has_dialogue());
    assert_eq!(c.bag.count(flask), 1);
    let entry = c.bag.entries.get_mut(&flask).unwrap();
    assert_eq!(entry.charges, Some(1));
    entry.charges = Some(0);
    let fire = map.bonfires[&id];
    rt.step_with_character(DT, fire, IDLE, Some(&mut c));
    rt.step_with_character(DT, fire, YES, Some(&mut c));
    assert!(rt.world.bonfire.resting);
    assert_eq!(c.bag.display_count(flask), c.bag.flask_max_charges());
    rt.step_with_character(DT, fire, BACK, Some(&mut c));
    let mut reached_menu = false;
    for speaker in speakers {
        let p = map.generators[&speaker];
        for _ in 0..60 {
            let action = if rt.world.captures() || rt.world.prompt.is_some() {
                YES
            } else {
                IDLE
            };
            rt.step_with_character(DT, p, action, Some(&mut c));
            if rt
                .world
                .dialogue
                .as_ref()
                .is_some_and(|d| d.kind == WindowKind::None && d.choices.len() > 1)
            {
                reached_menu = true;
                rt.step(
                    DT,
                    p,
                    Input {
                        movement: 1,
                        ..IDLE
                    },
                );
                assert_eq!(rt.world.dialogue.as_ref().unwrap().selected, 1);
                rt.step_with_character(DT, p, YES, Some(&mut c));
                break;
            }
        }
        rt.step_with_character(DT, p, BACK, Some(&mut c));
        if reached_menu {
            break;
        }
    }
    assert!(reached_menu);
    assert!(rt.debug.hits.contains_key(&(0, 130452)));
    for key in [
        (1, 1),
        (1, 130494),
        (1, 131602),
        (1, 131630),
        (1, 131638),
        (1, 131641),
        (0, 131002),
        (0, 131401),
        (0, 131431),
        (0, 132202),
        (0, 132251),
        (1, 131402),
        (0, 130412),
        (1, 130447),
        (0, 130432),
    ] {
        assert!(!rt.debug.unhandled.contains_key(&key), "unbound {key:?}");
    }
    let mut groups: Map<(&str, i32), Vec<String>> = Map::new();
    for (&(bank, id), count) in &rt.debug.hits {
        let status = if rt.debug.unhandled.contains_key(&(bank, id)) {
            "stub"
        } else {
            "bound"
        };
        groups
            .entry((status, bank))
            .or_default()
            .push(format!("{id}({count})"));
    }
    println!("status bank IDs(hits)");
    for ((status, bank), calls) in groups {
        for chunk in calls.chunks(8) {
            println!("{status:5} {bank:4} {}", chunk.join(" "));
        }
    }
    assert!(rt.debug.faults.is_empty(), "{:?}", rt.debug.faults);
}

use ds2_formats::esd::{EsdCommand, EsdCondition, EsdState, EsdStateGroup};
fn literal(n: i32) -> Vec<u8> {
    let mut code = vec![0x82];
    code.extend(n.to_le_bytes());
    code
}
fn query(id: i32) -> Vec<u8> {
    let mut code = literal(id);
    code.push(0x84);
    code
}
fn cmd(bank: i32, id: i32, args: &[i32]) -> EsdCommand {
    EsdCommand {
        bank,
        id,
        args: args.iter().copied().map(literal).collect(),
    }
}
fn state(id: u32, entry: Vec<EsdCommand>, test: Vec<u8>) -> EsdState {
    EsdState {
        id,
        entry_commands: entry,
        exit_commands: vec![],
        while_commands: vec![],
        conditions: if test.is_empty() {
            vec![]
        } else {
            vec![EsdCondition {
                target_state: Some(id + 1),
                evaluator: test,
                pass_commands: vec![],
                subconditions: vec![],
            }]
        },
    }
}
fn fixture(talk: bool, states: Vec<EsdState>) -> MapScripts {
    let group = EsdStateGroup {
        id: 71,
        states: states.into_iter().map(|s| (s.id, s)).collect(),
    };
    let file = EsdFile {
        long_format: true,
        version_major: 2,
        version_minor: 2,
        unk04: 1,
        project_unk0: 1,
        project_guid: [0; 16],
        name: None,
        state_groups: Map::from([(group.id, group)]),
    };
    let mut data = MapScripts::default();
    if talk {
        data.talk = Some(file);
    } else {
        data.event = Some(file);
    }
    data.events.push(Event {
        id: 83,
        group: 71,
        owner: 42,
        talk,
        external: false,
        fire: None,
    });
    data
}
fn label(id: u32) -> Label {
    Label {
        id,
        text: format!("fixture {id}"),
    }
}
#[test]
fn open_id_override() {
    let data = fixture(
        false,
        vec![
            state(0, vec![cmd(99, 7001, &[12])], query(7001)),
            state(1, vec![cmd(1, 130101, &[42, 1])], vec![]),
        ],
    );
    let mut rt = EzStateRuntime::new(&data);
    rt.registry.query_bank = 99;
    rt.registry
        .command(99, 7001, |h, _| h.world.flags.write(88, 1));
    rt.registry.query(
        99,
        7001,
        |h, _| EsdValue::Int(h.world.flags.read(88) as i32),
    );
    rt.registry
        .command(1, 130101, |h, _| h.world.flags.write(42, 12));
    rt.step(DT, Vec3::ZERO, IDLE);
    assert_eq!(rt.world.flags.read(42), 12);
    assert_eq!(rt.debug.unhandled_count(), 0);
}
#[test]
fn unknown_calls_are_counted_once_per_key() {
    let mut s = state(0, vec![], query(777777));
    s.while_commands.push(cmd(91, -222, &[]));
    let data = fixture(false, vec![s]);
    let mut rt = EzStateRuntime::new(&data);
    for _ in 0..3 {
        rt.step(DT, Vec3::ZERO, IDLE);
    }
    assert_eq!(
        rt.debug.unhandled,
        Map::from([((0, 777777), 3), ((91, -222), 3)])
    );
    assert!(rt.debug.faults.is_empty());
}
#[test]
fn bonfire_rest_runs_reset_script_once() {
    let mut data = fixture(
        false,
        vec![state(
            0,
            vec![cmd(1, 130131, &[22, 24, 0]), cmd(1, 130001, &[])],
            vec![],
        )],
    );
    data.events[0].fire = Some(88);
    data.bonfires.insert(88, Vec3::X);
    data.guides.insert(data.roles.light, (label(21), 1., 0.));
    data.guides.insert(data.roles.rest, (label(22), 1., 0.));
    data.flag_list.insert(23, 98);
    data.fire_menu.push(Choice {
        result: data::LEAVE,
        label: label(31),
    });
    let mut rt = EzStateRuntime::new(&data);
    let mut c = CharacterState::from_start(
        Default::default(),
        crate::equipment::ItemBag::new(data.flask_levels.clone()),
    );
    rt.world.flags.write(98, 1);
    rt.step_with_character(DT, Vec3::NEG_X, IDLE, Some(&mut c));
    assert!(rt.world.prompt.is_none());
    rt.step_with_character(DT, Vec3::X, IDLE, Some(&mut c));
    assert_eq!(rt.world.prompt.as_ref().unwrap().label.id, 21);
    rt.step_with_character(DT, Vec3::X, YES, Some(&mut c));
    assert_eq!(rt.world.bonfire.lit.read(88), 1);
    assert_eq!(rt.world.flags.read(98), 1);
    rt.step_with_character(DT, Vec3::X, IDLE, Some(&mut c));
    assert_eq!(rt.world.prompt.as_ref().unwrap().label.id, 22);
    rt.step_with_character(DT, Vec3::X, YES, Some(&mut c));
    assert_eq!(rt.world.flags.read(98), 0);
    assert!(rt.world.bonfire.resting && rt.world.bonfire.refill_hp_stamina_estus);
    assert_eq!(rt.world.bonfire.menu.choices.len(), 1);
    rt.step_with_character(DT, Vec3::X, BACK, Some(&mut c));
    assert!(!rt.world.bonfire.refill_hp_stamina_estus && !rt.world.captures());
    assert_eq!(rt.active_spawn(), Some(Vec3::X));
}
#[test]
fn talk_action_overrides_line_until_cleared() {
    let mut data = fixture(
        true,
        vec![
            state(0, vec![cmd(1, 130408, &[9, 77])], query(132003)),
            state(
                1,
                vec![cmd(1, 130407, &[]), cmd(1, 132001, &[56])],
                query(132002),
            ),
            state(2, vec![cmd(1, 132301, &[93])], call(130341, &[93])),
            state(3, vec![cmd(1, 132001, &[56])], query(132002)),
            state(
                4,
                vec![cmd(1, 132303, &[]), cmd(1, 132001, &[56])],
                query(132002),
            ),
        ],
    );
    data.guides.insert(77, (label(50), 2., 1.));
    data.generators.insert(42, Vec3::ZERO);
    let mut row = [0u8; 12];
    row[0] = 66;
    row[4] = 70;
    row[8] = 84;
    assert_eq!(data.read_talk_row(56, &row), 70);
    data.messages.insert(56, (label(70), true));
    row[4] = 0;
    row[8] = 85;
    assert_eq!(data.read_talk_row(57, &row), 66);
    data.messages.insert(57, (label(66), false));
    let mut rt = EzStateRuntime::new(&data);
    for input in [IDLE, IDLE] {
        rt.step(DT, Vec3::ZERO, input);
    }
    for (line, anim, explicit) in [
        (56, 84, None),
        (57, 85, None),
        (56, 93, Some(93)),
        (57, 93, Some(93)),
        (56, 84, None),
    ] {
        rt.step(DT, Vec3::ZERO, YES);
        let d = rt.world.dialogue.as_ref().unwrap();
        assert_eq!((d.line_id, d.talk_anim_id), (Some(line), Some(anim)));
        assert_eq!(rt.world.talk_actions.get(&42).copied(), explicit);
    }
}
#[test]
fn npc_choice_drives_branch() {
    let mut selected = query(130452);
    selected.extend(literal(73));
    selected.push(0x95);
    let mut data = fixture(
        true,
        vec![
            state(0, vec![cmd(1, 130408, &[9, 77])], query(132003)),
            state(
                1,
                vec![cmd(1, 130407, &[]), cmd(1, 132001, &[56, 0, -1])],
                query(132002),
            ),
            state(2, vec![cmd(1, 130461, &[0, 0, 0, 72])], selected),
            state(
                3,
                vec![cmd(1, 130101, &[81, 1]), cmd(1, 130001, &[])],
                vec![],
            ),
        ],
    );
    data.guides.insert(77, (label(50), 2., 1.));
    data.generators.insert(42, Vec3::ZERO);
    data.messages.insert(56, (label(70), false));
    data.menus.insert(
        72,
        vec![
            Choice {
                result: 78,
                label: label(321),
            },
            Choice {
                result: 73,
                label: label(322),
            },
        ],
    );
    let mut rt = EzStateRuntime::new(&data);
    for input in [IDLE, IDLE, YES] {
        rt.step(DT, Vec3::ZERO, input);
    }
    let d = rt.world.dialogue.as_ref().unwrap();
    assert_eq!(d.message.as_ref().unwrap().id, 70);
    rt.step(DT, Vec3::ZERO, YES);
    assert_eq!(rt.world.dialogue.as_ref().unwrap().choices.len(), 2);
    rt.step(DT, Vec3::ZERO, Input { movement: 1, ..YES });
    assert_eq!(rt.world.flags.read(81), 1);
    assert!(!rt.world.captures());
}

#[test]
fn nested_conditions_are_scoped_and_bounded() {
    let mut condition = literal(140001);
    condition.extend(literal(8));
    condition.push(0x85);
    let data = fixture(
        false,
        vec![
            state(
                0,
                vec![
                    cmd(1, 130101, &[93, 1]),
                    cmd(1, 140301, &[0, 93, 1]),
                    cmd(1, 140001, &[8, 0]),
                ],
                condition.clone(),
            ),
            state(1, vec![cmd(1, 140001, &[8, 8])], condition),
        ],
    );
    let mut rt = EzStateRuntime::new(&data);
    rt.step(DT, Vec3::ZERO, IDLE);
    assert_eq!(rt.debug.active[0].1.state, 1);
    assert!(rt.debug.faults.is_empty());
}

fn param(name: &str, version: u16, rows: &[(u32, Option<&str>, &[u8])]) -> ds2_formats::ParamFile {
    ds2_formats::ParamFile::parse(&ds2_formats::param::encode_param_table(
        name, version, true, false, rows,
    ))
    .unwrap()
}
fn call(id: i32, args: &[i32]) -> Vec<u8> {
    let mut code = literal(id);
    for &arg in args {
        code.extend(literal(arg));
    }
    code.push(0x84 + args.len() as u8);
    code
}
fn closed(id: i32) -> Vec<u8> {
    let mut code = query(id);
    code.extend(literal(0));
    code.push(0x95);
    code
}
#[test]
fn leave_range_rearms_without_completing_line() {
    let mut start = cmd(1, 132001, &[56, 0, -1]);
    start.args[1] = call(131002, &[19]);
    let mut data = fixture(
        true,
        vec![
            state(0, vec![cmd(1, 130408, &[9, 77])], query(132003)),
            state(1, vec![cmd(1, 130407, &[]), start], query(132002)),
            state(
                2,
                vec![cmd(1, 130101, &[81, 1]), cmd(1, 130001, &[])],
                vec![],
            ),
        ],
    );
    data.guides.insert(77, (label(50), 2., 1.));
    data.generators.insert(42, Vec3::X);
    data.messages.insert(56, (label(70), false));
    data.common_floats.insert(19, 3.);
    let mut rt = EzStateRuntime::new(&data);
    for input in [IDLE, IDLE, YES] {
        rt.step(DT, Vec3::X, input);
    }
    rt.step(DT, Vec3::X * 4., IDLE);
    assert!(rt.world.has_dialogue() && !rt.world.captures_menu());
    rt.step(DT, Vec3::X * 5., YES);
    assert!(!rt.world.captures() && rt.focus.is_none());
    assert_eq!(rt.world.flags.read(81), 0);
    for input in [IDLE, IDLE, YES, YES] {
        rt.step(DT, Vec3::X, input);
    }
    assert_eq!(rt.world.flags.read(81), 1);
}

#[test]
fn lot_collision_and_banner_handshakes() {
    let mut data = fixture(
        true,
        vec![
            state(0, vec![cmd(1, 130408, &[9, 77])], query(132003)),
            state(1, vec![cmd(1, 130407, &[])], call(131431, &[55, 1])),
            state(2, vec![cmd(1, 131402, &[55, 1])], query(130412)),
            state(3, vec![], closed(130412)),
            state(4, vec![], call(131401, &[66, 0, 0, 0])),
            state(5, vec![], {
                let mut check = call(131431, &[55, 1]);
                check.extend(literal(0));
                check.push(0x95);
                check
            }),
            state(6, vec![cmd(1, 130494, &[55, 0, 77])], query(130413)),
            state(7, vec![], closed(130413)),
            state(8, vec![cmd(1, 130447, &[13, 0, 0, 0])], query(130432)),
            state(9, vec![], closed(130432)),
            state(10, vec![cmd(1, 130001, &[])], vec![]),
        ],
    );
    data.guides.insert(77, (label(50), 2., 1.));
    data.generators.insert(42, Vec3::ZERO);
    data.windows.insert(13, label(13));
    data.item_names.insert(66, label(66));
    let mut ty = [0; 28];
    ty[24] = 8;
    ty[27] = 1;
    let mut item = [0; 84];
    item[20..44].fill(255);
    item[64] = 11;
    item[74] = 1;
    item[79] = 8;
    let mut passive = item;
    passive[64] = 12;
    passive[74] = 3;
    data.items = ItemParamRecord::parse(
        &param("ITEM_PARAM", 21, &[(55, None, &passive), (66, None, &item)]),
        &param(
            "ITEM_TYPE_PARAM",
            1,
            &[(11, None, &ty), (12, None, &[0; 28])],
        ),
    );
    assert!(data.items[&66].belt_equippable() && !data.items[&55].belt_equippable());
    let mut lot = [0; 124];
    lot[0] = 3;
    lot[4] = 1;
    lot[44] = 66;
    data.item_lots = ItemLotRecord::parse(&param("ITEM_LOT_PARAM2", 2, &[(55, None, &lot)]));
    data.flask_levels = join_flask_levels(
        &mut data.items,
        &param(
            "ESTUS_FLASK_LV_DATA_PARAM",
            1,
            &[
                (0, None, &[0, 0, 0, 0, 1, 0, 0, 0]),
                (1, None, &[0, 0, 0, 0, 4, 0, 0, 0]),
            ],
        ),
    );
    let mut rt = EzStateRuntime::new(&data);
    let mut c = CharacterState::from_start(
        Default::default(),
        crate::equipment::ItemBag::new(data.flask_levels.clone()),
    );
    for input in [IDLE, IDLE, YES] {
        rt.step_with_character(DT, Vec3::ZERO, input, Some(&mut c));
    }
    for (kind, input) in [
        (WindowKind::ItemAward, YES),
        (WindowKind::AwardFailed, BACK),
        (WindowKind::EventMsg, YES),
    ] {
        let d = rt.world.dialogue.as_ref().unwrap();
        assert_eq!(d.kind, kind);
        assert!(!rt.world.captures_menu());
        assert_eq!(
            d.message.as_ref().unwrap().id,
            if kind == WindowKind::EventMsg { 13 } else { 66 }
        );
        rt.step_with_character(DT, Vec3::ZERO, input, Some(&mut c));
    }
    assert!(!rt.world.has_dialogue() && rt.world.completed.contains(&83));
    let bag = &mut c.bag;
    assert_eq!(bag.count(55), 0);
    assert_eq!(bag.count(66), 1);
    assert_eq!(bag.add(55, 9, &data.items), 3);
    assert_eq!(bag.display_count(66), 1);
    bag.entries.get_mut(&66).unwrap().charges = Some(0);
    bag.recharge_on_rest();
    assert_eq!(bag.display_count(66), 1);
    assert!(bag.strengthen_flask() && !bag.strengthen_flask());
    assert_eq!(bag.display_count(66), 4);
    assert_eq!(bag.display_count(55), 3);
    assert!(rt.debug.unhandled.is_empty());
}

#[test]
fn object_guide_suppression_and_script_values() {
    let mut record = cmd(1, 130101, &[93, 0]);
    record.args[1] = call(132251, &[44, 5]);
    let mut random = cmd(1, 130101, &[94, 0]);
    random.args[1] = call(1, &[2]);
    let mut data = fixture(
        false,
        vec![
            state(
                0,
                vec![
                    cmd(1, 1, &[2, 11, 7]),
                    random,
                    record,
                    cmd(1, 131602, &[1, 9, 8, 7, 6, 0]),
                    cmd(1, 131641, &[42, 13, 43]),
                    cmd(1, 131638, &[42, 1]),
                ],
                query(132202),
            ),
            state(1, vec![cmd(1, 140205, &[1, 42])], vec![]),
        ],
    );
    let mut info = [0; 48];
    info[44] = 57;
    data.load_npc_info(&param("NPC_INFO_PARAM", 1, &[(44, None, &info)]));
    data.objects.insert(42, Vec3::ZERO);
    data.object_guides.insert(42, 77);
    data.guides.insert(77, (label(50), 2., 1.));
    let mut rt = EzStateRuntime::new(&data);
    for _ in 0..2 {
        rt.step(DT, Vec3::ZERO, IDLE);
    }
    assert_eq!(rt.world.flags.read(93), 57);
    assert!((7..=11).contains(&rt.world.flags.read(94)));
    assert_eq!(rt.world.unlock_infos[&42].flag_id, 6);
    assert_eq!(rt.world.object_attachments[&43], (42, 13));
    assert!(rt.world.prompt.is_none());
    assert!(rt.world.disabled_guides.remove(&42));
    rt.step(DT, Vec3::ZERO, IDLE);
    assert_eq!(rt.world.prompt.unwrap().entity, 42);
    assert!(rt.debug.unhandled.is_empty());
}

#[test]
#[ignore = "requires DS2_GAME_DIR and regulation configuration"]
fn retail_herald_level_up_returns_to_menu() {
    let vfs = ds2_vfs::VirtualFileSystem::from_env(None).unwrap();
    let map = MapScripts::load("m10_04_00_00", "english", |p| {
        vfs.read_decompressed(&ds2_vfs::VfsPath::parse(p).ok()?)
            .ok()
    })
    .unwrap();
    let mut rt = EzStateRuntime::new(&map);
    let p = map.generators[&205];
    let level_row = |rt: &EzStateRuntime<'_>| {
        rt.world
            .dialogue
            .as_ref()?
            .choices
            .iter()
            .position(|c| c.result == 21)
    };
    for _ in 0..900 {
        if level_row(&rt).is_some() {
            break;
        }
        let input = if rt.world.has_dialogue()
            || rt.world.prompt.as_ref().is_some_and(|q| q.entity == 205)
        {
            YES
        } else {
            IDLE
        };
        rt.step(DT, p, input);
    }
    for commit in [false, true] {
        let row = level_row(&rt).unwrap_or_else(|| {
            panic!(
                "no level up choice {:?} {:?}",
                rt.debug.focused, rt.world.dialogue
            )
        });
        let choice = &rt.world.dialogue.as_ref().unwrap().choices[row];
        assert_eq!(choice.label.id, 10119);
        assert!(choice.label.text.eq_ignore_ascii_case("Level up"));
        assert!(!choice.label.text.eq_ignore_ascii_case("Give equipment"));
        rt.step(
            DT,
            p,
            Input {
                movement: row as i32,
                ..YES
            },
        );
        for _ in 0..300 {
            if rt.world.service.is_some() {
                break;
            }
            rt.step(DT, p, IDLE);
        }
        assert_eq!(
            rt.world.service.map(|s| s.kind),
            Some(ServiceMenuKind::LevelUp),
            "{:?}",
            rt.debug.focused
        );
        rt.complete_service(commit);
        let mut sync = false;
        for _ in 0..400 {
            rt.step(DT, p, IDLE);
            sync |= rt.debug.focused.is_some_and(|at| at.state == 8);
            if level_row(&rt).is_some() {
                break;
            }
        }
        assert!(level_row(&rt).is_some(), "stuck at {:?}", rt.debug.focused);
        assert_eq!(sync, commit);
    }
}

fn sync_test() -> Vec<u8> {
    let mut expr = call(130371, &[43]);
    expr.push(0xa6);
    expr.extend(literal(37));
    expr.push(0x95);
    expr
}

#[test]
fn npc_level_up_handoff() {
    for action in [Some(false), Some(true), None] {
        let mut selected = query(130452);
        selected.extend(literal(21));
        selected.push(0x95);
        let mut branch = state(3, vec![cmd(1, 130464, &[])], query(130453));
        let mut canceled = branch.conditions[0].clone();
        canceled.evaluator = closed(130453);
        canceled.target_state = Some(6);
        branch.conditions.push(canceled);
        let mut data = fixture(
            true,
            vec![
                state(0, vec![cmd(1, 130408, &[9, 77])], query(132003)),
                state(
                    1,
                    vec![cmd(1, 130407, &[]), cmd(1, 130461, &[5, 0, 0, 72])],
                    selected,
                ),
                state(2, vec![cmd(1, 130455, &[0, 77, 1])], closed(130434)),
                branch,
                state(4, vec![], sync_test()),
                state(5, vec![cmd(1, 130101, &[81, 1])], vec![]),
                state(6, vec![cmd(1, 130101, &[82, 1])], vec![]),
            ],
        );
        data.generators.insert(42, Vec3::ZERO);
        data.guides.insert(77, (label(50), 2., 1.));
        data.menus.insert(
            72,
            vec![Choice {
                result: 21,
                label: label(322),
            }],
        );
        let mut rt = EzStateRuntime::new(&data);
        for input in [IDLE, IDLE, YES] {
            rt.step(DT, Vec3::ZERO, input);
        }
        assert_eq!(rt.world.dialogue.as_ref().unwrap().max_distance, Some(5.));
        for input in [YES, IDLE, BACK, YES] {
            rt.step(DT, Vec3::ZERO, input);
            assert!(rt.world.captures() && rt.world.captures_menu());
            assert_eq!(rt.world.service.unwrap().max_distance, Some(2.));
            assert_eq!(rt.debug.focused.unwrap().state, 2);
        }
        let Some(commit) = action else {
            rt.step(DT, Vec3::X * 3., YES);
            assert!(rt.world.service.is_none() && rt.focus.is_none());
            assert!(!rt.world.captures());
            continue;
        };
        rt.complete_service(commit);
        rt.step(DT, Vec3::ZERO, IDLE);
        assert_eq!(rt.world.flags.read(81), i64::from(commit));
        assert_eq!(rt.world.flags.read(82), i64::from(!commit));
    }
}

#[test]
fn sync_requires_single_non_hostile_exit_and_no_explicit_flag() {
    for case in [
        "single",
        "plain",
        "hostile",
        "hostile_arg",
        "multiple",
        "explicit",
    ] {
        let mut test = sync_test();
        if case == "plain" {
            test.retain(|&b| b != 0xa6);
        }
        if case.starts_with("hostile") {
            test.extend(call(132004, if case == "hostile" { &[] } else { &[8] }));
            test.push(0x99);
        }
        let mut start = state(0, vec![], test);
        if case == "multiple" {
            start.conditions.push(start.conditions[0].clone());
        }
        let data = fixture(
            false,
            vec![start, state(1, vec![cmd(1, 130101, &[81, 1])], vec![])],
        );
        let mut rt = EzStateRuntime::new(&data);
        if case == "explicit" {
            rt.world.own_ezstate_flags.insert((42, 43), 0);
        }
        rt.step(DT, Vec3::ZERO, IDLE);
        assert_eq!(
            rt.world.flags.read(81),
            i64::from(matches!(case, "single" | "plain")),
            "{case}"
        );
    }
}

#[test]
fn soul_commands_compare_balance_and_memory_separately() {
    for (op, rhs) in [(0, 10), (1, 11), (2, 9), (3, 10), (4, 11), (5, 10)] {
        let data = fixture(
            false,
            vec![
                state(
                    0,
                    vec![
                        cmd(1, 132211, &[30]),
                        cmd(1, 132211, &[-20]),
                        cmd(1, 140701, &[9, rhs, op, 0]),
                        cmd(1, 140702, &[9, 30, 0, 0]),
                    ],
                    call(140001, &[9]),
                ),
                state(1, vec![cmd(1, 130101, &[81, 1])], vec![]),
            ],
        );
        let mut rt = EzStateRuntime::new(&data);
        let mut c = CharacterState::from_start(
            Default::default(),
            crate::equipment::ItemBag::new(data.flask_levels.clone()),
        );
        rt.step_with_character(DT, Vec3::ZERO, IDLE, Some(&mut c));
        assert_eq!(rt.world.flags.read(81), 1, "comparison {op}");
        assert_eq!((c.wallet.souls, c.wallet.soul_memory), (10, 30));
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and regulation configuration"]
fn retail_merchant_shops() {
    let vfs = ds2_vfs::VirtualFileSystem::from_env(None).unwrap();
    let mut requested = false;
    let map = MapScripts::load("m10_04_00_00", "english", |p| {
        requested |= p == "param/ShopLineupParam.param";
        vfs.read_decompressed(&ds2_vfs::VfsPath::parse(p).ok()?)
            .ok()
    })
    .unwrap();
    assert!(requested && !map.shop_lineup.is_empty());
    for (owner, line) in [(105, 76100000), (415, 77700400)] {
        let mut rt = EzStateRuntime::new(&map);
        let mut c = CharacterState::from_start(
            Default::default(),
            crate::equipment::ItemBag::new(map.flask_levels.clone()),
        );
        let pos = map.generators[&owner];
        c.wallet.grant_souls(100000);
        for _ in 0..900 {
            if rt.world.service.is_some() {
                break;
            }
            let input = if let Some(d) = rt.world.dialogue.as_ref() {
                if let Some(i) = d.choices.iter().position(|c| c.result == data::BUY) {
                    Input {
                        movement: i as i32 - d.selected as i32,
                        ..YES
                    }
                } else {
                    YES
                }
            } else if rt.world.prompt.as_ref().is_some_and(|p| p.entity == owner) {
                YES
            } else {
                IDLE
            };
            rt.step_with_character(DT, pos, input, Some(&mut c));
        }
        let service = rt.world.service.unwrap();
        let ServiceMenuKind::Shop { npc_event_id } = service.kind else {
            panic!("expected shop")
        };
        let entries = rt.visible_shop_entries(&c);
        let entry = entries.iter().find(|e| e.lineup_id == line).unwrap();
        assert_eq!(entry.price, if owner == 105 { 1200 } else { 13400 });
        assert_eq!(entry.remaining, if owner == 105 { None } else { Some(1) });
        assert!(rt.try_purchase_shop_item(&mut c, line, 1));
        assert_eq!(c.bag.count(entry.item_id), 1);
        assert_eq!(c.wallet.spent_souls[&npc_event_id], entry.price);
        rt.step_with_character(DT, pos, IDLE, Some(&mut c));
        let local = &mut rt
            .instances
            .iter_mut()
            .find(|i| i.local.event.id == service.event_id)
            .unwrap()
            .local;
        let mut host = Host {
            character: Some(&mut c),
            world: &mut rt.world,
            registry: &rt.registry,
            local,
            data: &map,
            debug: &mut rt.debug,
        };
        assert_eq!(
            host.eval_function(0, 130453, &[]).unwrap(),
            EsdValue::Int(1)
        );
        if owner == 415 {
            assert!(!rt.try_purchase_shop_item(&mut c, line, 1));
            assert!(
                !rt.visible_shop_entries(&c)
                    .iter()
                    .any(|e| e.lineup_id == line)
            );
            assert_eq!(rt.world.shop_sold[&line], 1);
        } else {
            // Maughlin's unlimited equipment stays available after the first copy.
            let item = &map.items[&entry.item_id];
            assert!(item.weapon_param_id > 0 || item.armor_param_id > 0);
            assert_eq!(item.max_num, 1);
            assert!(rt.try_purchase_shop_item(&mut c, line, 1));
            assert_eq!(c.bag.count(entry.item_id), 2);
            assert_eq!(rt.world.globals.read(227), 2400);
            assert!(!entries.iter().any(|e| e.lineup_id == 76100211));
            // The merchant's tier event evaluates on map entry. Carry the earned
            // global into a fresh set of machines and let retail ESD set the flags.
            let mut reload = EzStateRuntime::new(&map);
            reload.world.globals = rt.world.globals.clone();
            for _ in 0..60 {
                reload.step_with_character(DT, pos, IDLE, Some(&mut c));
            }
            assert_eq!(reload.world.flags.read(102611), 1);
            reload.world.service = Some(service);
            assert!(
                reload
                    .visible_shop_entries(&c)
                    .iter()
                    .any(|e| e.lineup_id == 76100211)
            );
        }
        rt.close_shop_overlay();
        assert!(rt.world.service.is_none());
        assert!(!rt.world.dialogue.unwrap().choices.is_empty());
    }
}

#[test]
fn npc_menu_uses_localized_offsets_independent_of_results() {
    let mut npc = [0; 48];
    npc[0] = 1;
    npc[3] = 5;
    let events = NpcEventRecord::parse(&param("NPC_EVENT_PARAM", 1, &[(72, None, &npc)]));
    let labels = ds2_formats::FmgTable {
        version: 1,
        big_endian: false,
        strings: [302, 316, 317, 319, 321]
            .into_iter()
            .map(|id| (id, format!("loc-{id}")))
            .collect(),
    };
    let choices = events[&72].menu(&labels, 300);
    assert_eq!(
        choices
            .iter()
            .map(|c| (c.result, c.label.id))
            .collect::<Vec<_>>(),
        [(2, 302), (21, 319), (16, 316), (17, 317)]
    );
    assert_eq!(choices[1].label.text, "loc-319");
}

fn shop_fixture() -> MapScripts {
    let mut data = fixture(
        true,
        vec![
            state(0, vec![cmd(1, 130408, &[9, 77])], query(132003)),
            state(
                1,
                vec![cmd(1, 130407, &[]), cmd(1, 130461, &[5, 0, 0, 72])],
                closed(130451),
            ),
            state(2, vec![], vec![]),
        ],
    );
    data.generators.insert(42, Vec3::ZERO);
    data.guides.insert(77, (label(50), 2., 1.));
    data.menus.insert(
        72,
        vec![Choice {
            result: data::BUY,
            label: label(322),
        }],
    );
    let mut npc = [0; 48];
    npc[0] = 1;
    npc[4] = 81;
    npc[8] = 82;
    npc[31] = 1;
    npc[32] = 53;
    data.npc_events = NpcEventRecord::parse(&param("NPC_EVENT_PARAM", 1, &[(72, None, &npc)]));
    let mut row = [0; 36];
    row[0] = 61;
    row[4] = 7;
    row[8] = 41;
    row[12] = 43;
    row[16] = 47;
    row[20] = 48;
    row[28..32].copy_from_slice(&1.5f32.to_le_bytes());
    row[32] = 2;
    let mut unlimited = [0; 36];
    unlimited[0] = 62;
    unlimited[4] = 4;
    unlimited[32] = 255;
    data.shop_lineup = ShopLineupRecord::parse(&param(
        "SHOP_LINEUP_PARAM",
        1,
        &[
            (81, None, &row),
            (82, None, &unlimited),
            (83, None, &unlimited),
        ],
    ));
    data
}

fn shop_items(reference: usize) -> Map<u32, ItemParamRecord> {
    let mut equipment = [0; 84];
    equipment[0] = 99;
    equipment[reference] = 7;
    equipment[48] = 5;
    equipment[74] = 1;
    let mut consumable = [0; 84];
    consumable[20..44].fill(255);
    consumable[74] = 3;
    ItemParamRecord::parse(
        &param(
            "ITEM_PARAM",
            1,
            &[(61, None, &equipment), (62, None, &consumable)],
        ),
        &param("ITEM_TYPE_PARAM", 1, &[(0, None, &[0; 28])]),
    )
}

#[test]
fn unlimited_equipment_and_spells_allow_repeated_purchases() {
    for reference in [20, 24, 32, 36] {
        let mut data = shop_fixture();
        data.items = shop_items(reference);
        data.shop_lineup.get_mut(&82).unwrap().item_id = 61;
        let mut rt = EzStateRuntime::new(&data);
        let mut c = CharacterState::from_start(
            Default::default(),
            crate::equipment::ItemBag::new(data.flask_levels.clone()),
        );
        for input in [IDLE, IDLE, YES, YES, IDLE] {
            rt.step_with_character(DT, Vec3::ZERO, input, Some(&mut c));
        }
        c.wallet.grant_souls(100);
        for count in 1..=3 {
            assert!(rt.try_purchase_shop_item(&mut c, 82, 1));
            assert_eq!(c.bag.count(61), count);
        }
    }
}

#[test]
fn shop_gates_prices_stock_and_atomic_spend() {
    let mut data = shop_fixture();
    data.items = shop_items(20);
    let mut rt = EzStateRuntime::new(&data);
    let mut c = CharacterState::from_start(
        Default::default(),
        crate::equipment::ItemBag::new(data.flask_levels.clone()),
    );
    for input in [IDLE, IDLE, YES, YES, IDLE] {
        rt.step_with_character(DT, Vec3::ZERO, input, Some(&mut c));
    }
    assert!(rt.world.captures_menu());
    assert_eq!(rt.visible_shop_entries(&c).len(), 1);
    assert!(!rt.try_purchase_shop_item(&mut c, 81, 1));
    rt.world.flags.write(41, 1);
    assert_eq!(rt.visible_shop_entries(&c).len(), 1);
    c.bag.add(47, 1, &data.items);
    c.bag.add(48, 1, &data.items);
    assert_eq!(rt.visible_shop_entries(&c).len(), 1);
    c.bag.remove(48, 1);
    let entries = rt.visible_shop_entries(&c);
    assert_eq!((entries[0].price, entries[1].price), (8, 4));
    assert!(!rt.try_purchase_shop_item(&mut c, 81, 1));
    c.wallet.grant_souls(100);
    for (id, n) in [(81, 0), (81, 3), (82, 4), (83, 1)] {
        assert!(!rt.try_purchase_shop_item(&mut c, id, n));
    }
    assert_eq!(c.wallet.souls, 100);
    assert!(rt.world.shop_sold.is_empty() && c.wallet.spent_souls.is_empty());
    assert_eq!(rt.world.globals.read(53), 0);
    assert!(rt.try_purchase_shop_item(&mut c, 81, 1));
    assert_eq!(rt.visible_shop_entries(&c)[0].remaining, Some(1));
    assert_eq!(rt.world.flags.read(43), 0);
    assert!(rt.try_purchase_shop_item(&mut c, 81, 1));
    assert_eq!(rt.world.flags.read(43), 1);
    assert!(!rt.try_purchase_shop_item(&mut c, 81, 1));
    assert!(rt.try_purchase_shop_item(&mut c, 82, 3));
    assert!(!rt.try_purchase_shop_item(&mut c, 82, 1));
    assert_eq!(rt.visible_shop_entries(&c)[0].remaining, None);
    assert_eq!(c.bag.count(61), 2);
    assert_eq!(c.wallet.souls, 72);
    assert_eq!(c.wallet.spent_souls[&72], 28);
    assert_eq!(rt.world.globals.read(53), 28);
    rt.close_shop_overlay();
    assert!(!rt.try_purchase_shop_item(&mut c, 82, 1));
    assert!(rt.world.captures_menu());
    rt.step_with_character(DT, Vec3::ZERO, YES, Some(&mut c));
    assert!(rt.world.service.is_some());
}

#[test]
fn global_variable_conditions_compare_literals_and_ids() {
    for (op, rhs) in [(0, 10), (1, 9), (2, 9), (3, 10), (4, 11), (5, 10)] {
        let data = fixture(
            false,
            vec![
                state(
                    0,
                    vec![
                        cmd(1, 130122, &[31, 12]),
                        cmd(1, 130124, &[31, -2]),
                        cmd(1, 130121, &[32, rhs]),
                        cmd(1, 140311, &[8, 0, 31, rhs, op]),
                        cmd(1, 140321, &[8, 0, 31, 1, 32, op]),
                    ],
                    call(140001, &[8]),
                ),
                state(1, vec![cmd(1, 130101, &[36, 1])], vec![]),
            ],
        );
        let mut rt = EzStateRuntime::new(&data);
        rt.step(DT, Vec3::ZERO, IDLE);
        assert_eq!(rt.world.flags.read(36), 1, "operator {op}");
        assert!(rt.debug.unhandled.is_empty());
    }
}

#[test]
#[ignore = "requires DS2_GAME_DIR and regulation configuration"]
fn retail_shop_lineup_override_precedes_regulation() {
    let vfs = ds2_vfs::VirtualFileSystem::from_env(None).unwrap();
    let mut row = [0; 36];
    row[0] = 57;
    row[32] = 13;
    let map = MapScripts::load("m10_04_00_00", "english", |path| {
        if path == "param/ShopLineupParam.param" {
            return Some(ds2_formats::param::encode_param_table(
                "SHOP_LINEUP_PARAM",
                1,
                true,
                false,
                &[(91, None, &row)],
            ));
        }
        vfs.read_decompressed(&ds2_vfs::VfsPath::parse(path).ok()?)
            .ok()
    })
    .unwrap();
    assert_eq!(map.shop_lineup.len(), 1);
    assert_eq!(map.shop_lineup[&91].item_id, 57);
    assert_eq!(map.shop_lineup[&91].stock, 13);
}
