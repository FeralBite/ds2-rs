use super::*;
use EsdOp::*;
use EsdValue::Int;
use EsdVmError::*;
use ds2_formats::esd::{EsdCommand, EsdCondition, EsdFile, EsdState, EsdStateGroup};

#[derive(Default)]
struct MockEsdHost {
    trace: Vec<(i32, i32, Vec<EsdValue>)>,
    ready: bool,
}
impl EsdHost for MockEsdHost {
    fn function_bank(&self) -> i32 {
        99
    }
    fn eval_function(&mut self, b: i32, id: i32, args: &[EsdValue]) -> Result<EsdValue> {
        self.trace.push((b, id, args.to_vec()));
        Ok(Int(i32::from(self.ready)))
    }
    fn exec_command(&mut self, b: i32, id: i32, args: &[EsdValue]) -> Result<()> {
        self.trace.push((b, id, args.to_vec()));
        Ok(())
    }
    fn control(&self, b: i32, id: i32, args: &[EsdValue]) -> Result<EsdControl> {
        Ok(match (b, id, args) {
            (99, 9901, _) => EsdControl::Call(EsdLocation {
                group: 990_100,
                state: 990_101,
            }),
            (99, 9902, [value]) => EsdControl::Return(value.clone()),
            (99, 9903, _) => return Err(Host("unbound".into())),
            _ => EsdControl::Execute,
        })
    }
}
fn eval(ops: &[EsdOp]) -> Result<EsdValue> {
    EsdEvaluator::default().evaluate(ops, &mut MockEsdHost::default(), EsdLimits::default())
}
#[test]
fn arithmetic_and_numeric_truth() {
    for (op, n) in [
        (B::Add, 9),
        (B::Sub, 5),
        (B::Mul, 14),
        (B::Div, 3),
        (B::Less, 0),
        (B::LessEqual, 0),
        (B::Greater, 1),
        (B::GreaterEqual, 1),
        (B::Equal, 0),
        (B::NotEqual, 1),
        (B::LogicalAnd, 1),
        (B::LogicalOr, 1),
    ] {
        assert_eq!(eval(&[PushInt(7), PushInt(2), BinaryOp(op)]), Ok(Int(n)));
    }
    for (op, n) in [
        (U::Negate, 2),
        (U::Abs, 2),
        (U::LogicalNot, 0),
        (U::LessZero, 1),
        (U::LessEqualZero, 1),
        (U::GreaterZero, 0),
        (U::GreaterEqualZero, 0),
        (U::EqualZero, 0),
        (U::NotEqualZero, 1),
    ] {
        assert_eq!(eval(&[PushInt(-2), UnaryOp(op)]), Ok(Int(n)));
    }
    assert_eq!(
        eval(&[PushInt(16777217), PushFloat(16777216.), BinaryOp(B::Equal)]),
        Ok(Int(0))
    );
    assert_eq!(
        eval(&[PushFloat(1.5), PushDouble(2.25), BinaryOp(B::Add)]),
        Ok(EsdValue::Double(3.75))
    );
    assert_eq!(
        eval(&[GetMachineStatus, PushMachineOngoing, BinaryOp(B::Equal)]),
        Ok(Int(1))
    );
}
#[test]
fn guards_registers_and_argument_order() {
    let mut vm = EsdEvaluator::default();
    let mut host = MockEsdHost::default();
    for r in 0..8 {
        assert_eq!(
            vm.evaluate(
                &[PushInt(4), StoreReg(r), LoadReg(r), BinaryOp(B::Add)],
                &mut host,
                Default::default()
            ),
            Ok(Int(8))
        );
    }
    vm.evaluate(
        &[
            PushInt(8888),
            LoadReg(7),
            PushString("mod".into()),
            CallEnvQuery { argc: 2 },
            AbortIfFalse,
            CallEnvQuery { argc: 0 },
        ],
        &mut host,
        Default::default(),
    )
    .unwrap();
    assert_eq!(
        host.trace,
        [(99, 8888, vec![Int(4), EsdValue::String("mod".into())])]
    );
    assert_eq!(
        eval(&[
            PushInt(0),
            ContinueIfFalse,
            Nop,
            PushInt(2),
            BinaryOp(B::Add),
            Terminate,
            Unknown(255)
        ]),
        Ok(Int(2))
    );
}
#[test]
fn bounded_malformed_expressions() {
    assert_eq!(
        eval(&[PushInt(i32::MIN), PushInt(-1), BinaryOp(B::Div)]),
        Err(Overflow)
    );
    assert_eq!(
        eval(&[PushInt(1), PushFloat(-0.), BinaryOp(B::Div)]),
        Err(DivisionByZero)
    );
    assert_eq!(eval(&[CallEnvQuery { argc: 7 }]), Err(StackUnderflow));
    assert_eq!(eval(&[LoadReg(8)]), Err(InvalidRegister(8)));
    assert_eq!(eval(&[Unknown(255)]), Err(UnknownOpcode(255)));
    assert_eq!(
        eval(&[PushInt(-1), GetMachineArg]),
        Err(InvalidArgument(-1))
    );
    let mut limits = EsdLimits {
        max_stack: 1,
        ..Default::default()
    };
    let run = |limits| {
        EsdEvaluator::default().evaluate(
            &[PushInt(1), PushInt(1)],
            &mut MockEsdHost::default(),
            limits,
        )
    };
    assert_eq!(run(limits), Err(StackOverflow));
    limits.max_ops = 1;
    assert_eq!(run(limits), Err(OpLimit));
}
fn state(id: u32) -> EsdState {
    EsdState {
        id,
        entry_commands: vec![],
        while_commands: vec![],
        exit_commands: vec![],
        conditions: vec![],
    }
}
fn cmd(id: i32) -> EsdCommand {
    EsdCommand {
        bank: 99,
        id,
        args: vec![],
    }
}
fn edge(target_state: Option<u32>) -> EsdCondition {
    EsdCondition {
        evaluator: vec![0x41, 0xa1],
        target_state,
        pass_commands: vec![],
        subconditions: vec![],
    }
}
fn file(groups: Vec<(u32, Vec<EsdState>)>) -> EsdFile {
    EsdFile {
        long_format: true,
        version_major: 2,
        version_minor: 2,
        unk04: 0,
        project_unk0: 0,
        project_guid: [0; 16],
        name: None,
        state_groups: groups
            .into_iter()
            .map(|(id, states)| {
                (
                    id,
                    EsdStateGroup {
                        id,
                        states: states.into_iter().map(|s| (s.id, s)).collect(),
                    },
                )
            })
            .collect(),
    }
}
#[test]
fn modded_ids_nested_priority_and_lifecycle() {
    let mut a = state(900001);
    let mut b = state(900002);
    a.entry_commands.push(cmd(7777));
    a.while_commands.push(cmd(7778));
    a.exit_commands.push(cmd(7779));
    let mut outer = edge(None);
    outer.pass_commands.push(cmd(7780));
    let mut inner = edge(Some(b.id));
    inner.pass_commands.push(cmd(7781));
    inner.evaluator = vec![0x82];
    inner.evaluator.extend(8888i32.to_le_bytes());
    inner.evaluator.extend([0x84, 0xa1]);
    outer.subconditions.push(inner);
    a.conditions.push(outer);
    b.entry_commands.push(EsdCommand {
        args: vec![vec![0x42, 0x43, 0x8f, 0xa1]],
        ..cmd(7782)
    });
    let mut host = MockEsdHost::default();
    let mut fallback = edge(Some(999999));
    // This query runs only when the nested branch fails. A second
    // evaluation on the winning tick would point to a missing state.
    fallback.evaluator = vec![0x82];
    fallback.evaluator.extend(8889i32.to_le_bytes());
    fallback.evaluator.extend([0x84, 0xa1]);
    a.conditions.push(fallback);
    let file = file(vec![(900000, vec![a, b])]);
    let mut vm = EsdMachine::new(&file, 900000, 900001).unwrap();
    vm.step(0.25, &mut host).unwrap();
    assert_eq!(vm.snapshot().elapsed_secs, 0.25);
    host.ready = true;
    vm.step(0.25, &mut host).unwrap();
    assert_eq!(vm.snapshot().active.state, 900002);
    assert_eq!(vm.snapshot().elapsed_secs, 0.);
    assert_eq!(vm.snapshot().last_command, Some((99, 7782)));
    assert!(host.trace.iter().all(|t| t.0 == 99));
    assert_eq!(
        host.trace.iter().map(|t| t.1).collect::<Vec<_>>(),
        [7777, 7778, 8888, 8889, 7778, 8888, 7779, 7780, 7781, 7782]
    );
    assert_eq!(host.trace.last().unwrap().2, [Int(6)]);
}
#[test]
fn child_suspends_then_returns_argument_to_caller() {
    let mut caller = state(990001);
    caller.entry_commands.push(EsdCommand {
        args: vec![vec![0x47, 0xa1]],
        ..cmd(9901)
    });
    let mut resume = edge(Some(990002));
    resume.evaluator = vec![0xb9, 0x47, 0x95, 0xa1];
    caller.conditions.push(resume);
    let mut child = state(990101);
    let mut ret = edge(None);
    ret.evaluator = vec![0x42, 0x84, 0xa1];
    ret.pass_commands.push(EsdCommand {
        args: vec![vec![0x40, 0xb8, 0xa1]],
        ..cmd(9902)
    });
    child.conditions.push(ret);
    let file = file(vec![
        (990000, vec![caller, state(990002)]),
        (990100, vec![child]),
    ]);
    let mut vm = EsdMachine::new(&file, 990000, 990001).unwrap();
    let mut host = MockEsdHost::default();
    vm.step(0.1, &mut host).unwrap();
    assert_eq!(vm.snapshot().call_depth, 1);
    host.ready = true;
    vm.step(0.1, &mut host).unwrap();
    assert_eq!(vm.snapshot().call_depth, 0);
    assert_eq!(vm.snapshot().active.state, 990002);
}
#[test]
fn loops_missing_targets_and_host_failures_are_errors() {
    let mut a = state(900001);
    a.conditions.push(edge(Some(a.id)));
    let mut b = state(900002);
    b.entry_commands.push(cmd(9903));
    let file = file(vec![(900000, vec![a, b])]);
    let mut host = MockEsdHost::default();
    let mut vm = EsdMachine::new(&file, 900000, 900001).unwrap();
    vm.limits.max_transitions_per_tick = 2;
    assert_eq!(vm.step(0., &mut host), Err(TransitionLimit));
    vm.limits.max_ops = 3;
    assert_eq!(vm.step(0., &mut host), Err(OpLimit));
    assert!(matches!(
        EsdMachine::new(&file, 900000, 999999),
        Err(MissingState(_))
    ));
    assert!(matches!(
        EsdMachine::new(&file, 999999, 999999),
        Err(MissingMachine(_))
    ));
    assert!(matches!(
        EsdMachine::new(&file, 900000, 900002)
            .unwrap()
            .step(0., &mut host),
        Err(Host(_))
    ));
}

#[test]
fn recursive_calls_stop_at_configured_depth() {
    let mut child = state(990101);
    child.entry_commands.push(cmd(9901));
    let file = file(vec![(990100, vec![child])]);
    let mut vm = EsdMachine::new(&file, 990100, 990101).unwrap();
    vm.limits.max_call_depth = 3;
    assert_eq!(vm.step(0., &mut MockEsdHost::default()), Err(CallLimit));
    assert_eq!(vm.snapshot().call_depth, 3);
}

#[test]
fn root_return_finishes_once_and_keeps_result() {
    let mut root = state(990001);
    root.exit_commands.push(cmd(9999));
    let mut ret = edge(None);
    ret.pass_commands.push(EsdCommand {
        args: vec![vec![0x40, 0xb8, 0xa1]],
        ..cmd(9902)
    });
    root.conditions.push(ret);
    let file = file(vec![(990000, vec![root])]);
    let mut vm = EsdMachine::new(&file, 990000, 990001)
        .unwrap()
        .with_args(vec![Int(42)]);
    let mut host = MockEsdHost::default();
    for _ in 0..3 {
        vm.step(0.1, &mut host).unwrap();
    }
    assert_eq!(vm.result(), Some(&Int(42)));
    assert!(vm.snapshot().finished);
    assert_eq!(host.trace.len(), 1);
}
