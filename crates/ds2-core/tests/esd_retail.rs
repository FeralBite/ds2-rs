use ds2_core::esd_vm::*;
use ds2_formats::esd::*;
use ds2_vfs::{BhdBdtSource, RsaPublicKey, bhd5_hash_path, crypto::decrypt_aes128_ecb_ranges};
use std::{
    collections::BTreeMap,
    io::{Read, Seek, SeekFrom},
};

type Counts = BTreeMap<(i32, i32), usize>;
#[derive(Default)]
struct Audit {
    evaluator: EsdEvaluator,
    tags: BTreeMap<u8, usize>,
    queries: Counts,
    commands: Counts,
    streams: usize,
    multi: usize,
    calls: usize,
    returns: usize,
    files: usize,
}
impl Audit {
    fn stream(&mut self, raw: &[u8]) {
        self.streams += 1;
        let mut offset = 0;
        let mut stack = Vec::new();
        let ops = decode_bytecode(raw).unwrap();
        self.evaluator
            .evaluate(&ops, &mut Stub::default(), EsdLimits::default())
            .unwrap();
        // Track literals symbolically so nested calls count the correct function.
        for op in ops {
            use EsdOp::*;
            *self.tags.entry(raw[offset]).or_default() += 1;
            offset += match &op {
                PushInt(_) if raw[offset] == 0x82 => 5,
                PushFloat(_) => 5,
                PushDouble(_) => 9,
                PushString(s) => 3 + 2 * s.encode_utf16().count(),
                _ => 1,
            };
            match op {
                PushInt(i) => stack.push(Some(i)),
                CallEnvQuery { argc } => {
                    stack.truncate(stack.len() - usize::from(argc));
                    let id = stack.pop().unwrap().unwrap();
                    *self.queries.entry((QUERY_BANK, id)).or_default() += 1;
                    stack.push(None);
                }
                BinaryOp(_) => {
                    stack.pop().unwrap();
                    *stack.last_mut().unwrap() = None;
                }
                UnaryOp(_) | GetMachineArg | GetEventArg => *stack.last_mut().unwrap() = None,
                StoreReg(_) | ContinueIfFalse | AbortIfFalse => assert!(!stack.is_empty()),
                Terminate | Nop => (),
                Unknown(b) => panic!("unknown {b}"),
                _ => stack.push(None),
            }
        }
        assert_eq!(offset, raw.len());
        assert_eq!(stack.len(), 1);
    }
    fn cmds(&mut self, cmds: &[EsdCommand]) {
        for c in cmds {
            *self.commands.entry((c.bank, c.id)).or_default() += 1;
            for arg in &c.args {
                self.stream(arg)
            }
        }
    }
    fn conditions(&mut self, conds: &[EsdCondition]) {
        for c in conds {
            self.stream(&c.evaluator);
            if c.target_state.is_none() && c.subconditions.is_empty() {
                let ret = c.pass_commands.last().unwrap();
                assert_eq!((ret.bank, ret.id, ret.args.len()), (7, -1, 1));
                self.returns += 1;
            }
            self.cmds(&c.pass_commands);
            self.conditions(&c.subconditions)
        }
    }
    fn scan(&mut self, file: &EsdFile) {
        // Exercise expressions independently of branch reachability. Seed
        // arguments and registers for reads normally supplied by earlier paths.
        self.evaluator.machine_args = vec![EsdValue::Int(0); 8];
        for r in 0..8 {
            self.evaluator
                .evaluate(
                    &[EsdOp::PushInt(0), EsdOp::StoreReg(r)],
                    &mut Stub::default(),
                    EsdLimits::default(),
                )
                .unwrap();
        }
        self.files += 1;
        self.multi += usize::from(file.state_groups.len() > 1);
        for group in file.state_groups.values() {
            for s in group.states.values() {
                for (i, cmd) in s.entry_commands.iter().enumerate() {
                    if cmd.bank == 6 {
                        assert_eq!(i + 1, s.entry_commands.len());
                        assert!(file.state_groups.contains_key(&(cmd.id as u32)));
                        self.calls += 1;
                    }
                }
                for list in [&s.entry_commands, &s.exit_commands, &s.while_commands] {
                    self.cmds(list)
                }
                self.conditions(&s.conditions);
            }
        }
    }
}
fn top(counts: &Counts) -> Vec<((i32, i32), usize)> {
    let mut pairs: Vec<_> = counts.iter().map(|(&k, &v)| (k, v)).collect();
    pairs.sort_by_key(|p| std::cmp::Reverse(p.1));
    pairs.truncate(8);
    pairs
}
// The stream carries no bank for queries. Zero labels the stub namespace.
const QUERY_BANK: i32 = 0;
#[derive(Default)]
struct Stub {
    queries: usize,
    commands: usize,
}
impl EsdHost for Stub {
    fn function_bank(&self) -> i32 {
        QUERY_BANK
    }
    fn eval_function(&mut self, _: i32, _: i32, _: &[EsdValue]) -> Result<EsdValue, EsdVmError> {
        self.queries += 1;
        Ok(EsdValue::Int(0))
    }
    fn exec_command(&mut self, _: i32, _: i32, _: &[EsdValue]) -> Result<(), EsdVmError> {
        self.commands += 1;
        Ok(())
    }
    fn control(&self, bank: i32, id: i32, args: &[EsdValue]) -> Result<EsdControl, EsdVmError> {
        Ok(match (bank, id, args) {
            (6, group, _) => EsdControl::Call(EsdLocation {
                group: group as u32,
                state: 0,
            }),
            (7, -1, [value]) => EsdControl::Return(value.clone()),
            _ => EsdControl::Execute,
        })
    }
}
#[test]
#[ignore = "requires DS2_GAME_DIR"]
fn verify_retail_esd_vm_smoke_and_audit() {
    let root = ds2_vfs::resolve_game_dir_from_env().unwrap();
    let key = RsaPublicKey::from_pem_file(root.join("GameDataKeyCode.pem")).unwrap();
    let path = root.join("GameDataEbl.bdt");
    let source =
        BhdBdtSource::open_with_key("GameData", root.join("GameDataEbl.bhd"), &path, Some(&key))
            .unwrap();
    let mut data = std::fs::File::open(path).unwrap();
    let index = source.index();
    let mut entries: Vec<_> = index.entries.values().collect();
    entries.sort_by_key(|e| e.data_offset);
    let mut all = Audit::default();
    let mut smoked = 0;
    let mut types = BTreeMap::new();
    for e in entries {
        if e.padded_size < 32 {
            continue;
        }
        data.seek(SeekFrom::Start(e.data_offset)).unwrap();
        // GameData indexes hashes only. Inspect a bounded prefix of every entry.
        let mut prefix = [0; 32];
        data.read_exact(&mut prefix).unwrap();
        let key = index.aes_keys.get(&e.aes_key_offset);
        if let Some(k) = key {
            let mut short = k.clone();
            short.ranges.retain(|r| r.start_offset < 32);
            for r in &mut short.ranges {
                r.end_offset = r.end_offset.min(32)
            }
            decrypt_aes128_ecb_ranges(&mut prefix, &short, "prefix").unwrap();
        }
        if !matches!(&prefix[..4], b"fsSL" | b"fSSL") || prefix[16..20] != 0x54u32.to_le_bytes() {
            continue;
        }
        data.seek(SeekFrom::Start(e.data_offset)).unwrap();
        let mut bytes = vec![0; e.padded_size as usize];
        data.read_exact(&mut bytes).unwrap();
        if let Some(k) = key {
            decrypt_aes128_ecb_ranges(&mut bytes, k, "ESD").unwrap();
        }
        let file = EsdFile::parse(&bytes).unwrap();
        let name = file.name.as_deref().unwrap_or_default();
        let kind = if name.starts_with("ai") {
            "ai"
        } else if name.starts_with("event") {
            "event"
        } else if name.starts_with("talk") {
            "talk"
        } else {
            "other"
        };
        *types.entry(kind).or_insert(0usize) += 1;
        all.scan(&file);
        for label in ["event_m10_04_00_00", "talk_m10_04_00_00", "ai100000"] {
            if e.file_name_hash != bhd5_hash_path(&format!("ezstate/{label}.esd")) {
                continue;
            }
            let mut local = Audit::default();
            local.scan(&file);
            let group = *file.state_groups.keys().next().unwrap();
            let mut vm = EsdMachine::new(&file, group, 0).unwrap();
            let mut host = Stub::default();
            for _ in 0..10 {
                vm.step(1. / 60., &mut host)
                    .unwrap_or_else(|err| panic!("{label} {:?} {err}", vm.snapshot()));
            }
            smoked += 1;
            println!(
                "{label} ({} queries, {} commands executed) top queries {:?} commands {:?}",
                host.queries,
                host.commands,
                top(&local.queries),
                top(&local.commands)
            );
        }
    }
    println!(
        "{types:?} files {} multi-group {} streams {} unique tags {} {:02x?}",
        all.files,
        all.multi,
        all.streams,
        all.tags.len(),
        all.tags.keys().collect::<Vec<_>>()
    );
    println!(
        "{} entry calls, {} targetless returns",
        all.calls, all.returns
    );
    assert_eq!(smoked, 3);
    assert_eq!(all.files, 538);
}
