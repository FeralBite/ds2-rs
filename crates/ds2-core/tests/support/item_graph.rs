use ds2_core::morpheme_runtime::MorphemeRuntime;
use ds2_formats::morpheme_network::*;
pub fn graph() -> MorphemeRuntime {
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
