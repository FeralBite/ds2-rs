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
    let mut rt = EzStateRuntime::new(&map);
    assert_eq!(rt.debug.scripts, 2);
    let (&id, &pos) = map.bonfires.first_key_value().unwrap();
    for _ in 0..4 {
        rt.step(DT, pos, IDLE);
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
    rt.step(DT, pos, YES);
    assert_eq!(rt.world.bonfire.lit.read(id), 1);
    rt.step(DT, pos, IDLE);
    assert_ne!(rt.world.prompt.as_ref().unwrap().label.id, light.label.id);
    rt.step(DT, pos, YES);
    assert!(rt.world.bonfire.resting && rt.world.bonfire.refill_hp_stamina_estus);
    assert!(!rt.world.bonfire.menu.choices.is_empty());
    assert!(rt.debug.hits.contains_key(&(1, 130131)));
    rt.step(DT, pos, BACK);
    assert!(rt.world.bonfire.exited && !rt.world.bonfire.resting);
    let object = rt
        .instances
        .iter()
        .find_map(|i| (!i.local.event.talk).then_some(i.local.guide).flatten())
        .unwrap()
        .0;
    let p = map.objects[&object];
    rt.step(DT, p, IDLE);
    assert_eq!(rt.world.prompt.as_ref().unwrap().entity, object);
    rt.step(DT, p, YES);
    if rt.world.captures() {
        rt.step(DT, p, YES);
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
    rt.step(DT, pos, IDLE);
    let talk = rt.world.prompt.as_ref().unwrap();
    assert_eq!(talk.entity, npc);
    assert!(!talk.label.text.is_empty());
    rt.step(DT, pos, YES);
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
    rt.step(DT, pos, YES);
    assert_ne!(
        rt.world
            .dialogue
            .as_ref()
            .and_then(|d| d.message.as_ref())
            .map(|l| l.id),
        Some(first)
    );
    rt.step(DT, pos, BACK);
    assert!(!rt.world.captures());
    let speakers: Vec<_> = rt
        .instances
        .iter()
        .filter(|i| i.local.event.talk && i.local.guide.is_some())
        .map(|i| i.local.event.owner)
        .collect();
    let mut reached_menu = false;
    for speaker in speakers {
        let p = map.generators[&speaker];
        for _ in 0..60 {
            let action = if rt.world.captures() || rt.world.prompt.is_some() {
                YES
            } else {
                IDLE
            };
            rt.step(DT, p, action);
            if rt
                .world
                .dialogue
                .as_ref()
                .is_some_and(|d| !d.window && d.choices.len() > 1)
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
                rt.step(DT, p, YES);
                break;
            }
        }
        rt.step(DT, p, BACK);
        if reached_menu {
            break;
        }
    }
    assert!(reached_menu);
    assert!(rt.debug.hits.contains_key(&(0, 130452)));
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
    rt.world.flags.write(98, 1);
    rt.step(DT, Vec3::NEG_X, IDLE);
    assert!(rt.world.prompt.is_none());
    rt.step(DT, Vec3::X, IDLE);
    assert_eq!(rt.world.prompt.as_ref().unwrap().label.id, 21);
    rt.step(DT, Vec3::X, YES);
    assert_eq!(rt.world.bonfire.lit.read(88), 1);
    assert_eq!(rt.world.flags.read(98), 1);
    rt.step(DT, Vec3::X, IDLE);
    assert_eq!(rt.world.prompt.as_ref().unwrap().label.id, 22);
    rt.step(DT, Vec3::X, YES);
    assert_eq!(rt.world.flags.read(98), 0);
    assert!(rt.world.bonfire.resting && rt.world.bonfire.refill_hp_stamina_estus);
    assert_eq!(rt.world.bonfire.menu.choices.len(), 1);
    rt.step(DT, Vec3::X, BACK);
    assert!(!rt.world.bonfire.refill_hp_stamina_estus && !rt.world.captures());
    assert_eq!(rt.active_spawn(), Some(Vec3::X));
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
