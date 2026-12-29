//! 解码不 panic：穷举每个偏移的单字节改写，以及随机字节输入。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{arm_payload, encode_block, requested};
use deskrawl_exec_proto::layout::{MAGIC, OFF_VERSION, PROTOCOL_VERSION};
use deskrawl_exec_proto::{
    ActionsFile, ArmPayload, Block, Command, ComponentVersion, FailureReason, Outcome, Rarity,
    Response, SHM_SIZE, ShmBuf, component_claim, component_respond, host_cancel, host_init,
};

/// 不依赖外部 crate 的确定性伪随机数（xorshift64*）。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn bases() -> Vec<(&'static str, Box<ShmBuf>)> {
    let mut idle = Box::new([0u8; SHM_SIZE]);
    host_init(&mut idle, 77);

    let arm = requested(Command::Arm(arm_payload()));

    let mut executing = requested(Command::SalvageAll {
        rarity: Rarity::Rare,
    });
    component_claim(&mut executing).unwrap();

    let mut done = requested(Command::DepositAll);
    component_claim(&mut done).unwrap();
    component_respond(
        &mut done,
        &Response {
            outcome: Outcome::Failed(FailureReason::ManagedException),
            returned_a: 3,
            returned_b: 1,
            main_thread_ok: true,
            armed: true,
            managed_armed: false,
            m14_armed: false,
            m16_armed: false,
            result: None,
            callback_thread_id: 10,
            window_thread_id: 10,
            elapsed_us: 99,
            component_version: ComponentVersion {
                major: 0,
                minor: 1,
                patch: 0,
            },
            before_signature: 1,
            after_signature: 2,
            exception: Some("虚构的空引用".to_owned()),
        },
    )
    .unwrap();

    let mut cancelled = requested(Command::SellAll);
    host_cancel(&mut cancelled).unwrap();

    vec![
        ("idle", idle),
        ("arm", arm),
        ("executing", executing),
        ("done", done),
        ("cancelled", cancelled),
    ]
}

/// 解码成功时，重新编码再解码必须得到同一个值（解码结果自洽）。
fn check(buf: &ShmBuf) -> bool {
    match Block::decode(buf) {
        Ok(block) => {
            let again = encode_block(&block);
            assert_eq!(Block::decode(&again).unwrap(), block);
            true
        }
        Err(_) => false,
    }
}

#[test]
fn every_single_byte_mutation_decodes_or_errors() {
    for (name, base) in bases() {
        assert!(check(&base), "{name} 基准应合法");
        let mut accepted = 0usize;
        let mut rejected = 0usize;
        for off in 0..SHM_SIZE {
            let orig = base[off];
            for value in [0x00, 0x01, 0x7F, 0x80, 0xFF, orig ^ 0x01, orig ^ 0x80] {
                if value == orig {
                    continue;
                }
                let mut buf = base.clone();
                buf[off] = value;
                if check(&buf) {
                    accepted += 1;
                } else {
                    rejected += 1;
                }
            }
        }
        // 保留区与载荷区占了大部分字节，绝大多数改写必须被拒绝。
        assert!(
            rejected > accepted,
            "{name}: 接受 {accepted}，拒绝 {rejected}"
        );
    }
}

#[test]
fn random_buffers_never_panic() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..3000 {
        let mut buf = Box::new([0u8; SHM_SIZE]);
        // 一半的样本带合法魔数与版本，让解码走得更深。
        if round % 2 == 0 {
            buf[..8].copy_from_slice(&MAGIC);
            buf[OFF_VERSION..OFF_VERSION + 4].copy_from_slice(&PROTOCOL_VERSION.to_le_bytes());
        }
        let writes = 1 + rng.below(64);
        for _ in 0..writes {
            let off = rng.below(SHM_SIZE);
            buf[off] = rng.next() as u8;
        }
        check(&buf);
    }
}

#[test]
fn random_multi_byte_mutations_of_valid_blocks_never_panic() {
    let mut rng = Rng(0x0123_4567_89AB_CDEF);
    let bases = bases();
    for _ in 0..3000 {
        let (_, base) = &bases[rng.below(bases.len())];
        let mut buf = base.clone();
        for _ in 0..1 + rng.below(4) {
            let off = rng.below(SHM_SIZE);
            buf[off] = rng.next() as u8;
        }
        check(&buf);
    }
}

#[test]
fn random_json_inputs_never_panic() {
    let mut rng = Rng(0xDEAD_BEEF_CAFE_F00D);
    let seed = common::actions_json().into_bytes();
    let arm = arm_payload().encode().unwrap();
    for _ in 0..3000 {
        let mut a = seed.clone();
        let mut b = arm.clone();
        for _ in 0..1 + rng.below(8) {
            let i = rng.below(a.len());
            a[i] = rng.next() as u8;
            let j = rng.below(b.len());
            b[j] = rng.next() as u8;
        }
        let _ = ActionsFile::parse(&a);
        let _ = ArmPayload::decode(&b);
        let len = rng.below(64);
        let noise: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let _ = ActionsFile::parse(&noise);
        let _ = ArmPayload::decode(&noise);
    }
}
