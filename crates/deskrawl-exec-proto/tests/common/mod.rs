//! 测试共用的虚构夹具。所有类型名、token、RVA 与摘要都是编造的，与任何真实游戏无关。

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use deskrawl_exec_proto::layout::{
    OFF_DONE_SEQ, OFF_HOST_PID, OFF_MAGIC, OFF_REQUEST_SEQ, OFF_STATE, OFF_VERSION,
};
use deskrawl_exec_proto::{
    ActionsFile, ArmPayload, Block, Command, MAGIC, MoveDirection, PROTOCOL_VERSION, Rarity,
    Request, SHM_SIZE, ShmBuf, adapter_digest, host_begin, host_init,
};

pub const ADAPTER_ID: &str = "fixture-0.0.1-b1";
pub const HOST_PID: u32 = 4242;

pub fn actions_json() -> String {
    r#"{
  "schema": 1,
  "executor": [
    {
      "key": "salvage_all_by_rarity",
      "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "ScrapWorks" },
      "method": { "token": 100663297, "static": true, "params": ["Fixture.Tier"], "returns": "System.Int32" },
      "rva": 4096,
      "code_sha256_16": "00112233445566778899aabbccddeeff",
      "receiver": null,
      "args": [0, 1, 2, 3]
    },
    {
      "key": "merchant_sell_all",
      "class": { "image": "Fixture.Game.dll", "namespace": "", "name": "TraderPanel" },
      "method": { "token": 100663298, "static": false, "params": [], "returns": "System.Void" },
      "rva": 8192,
      "code_sha256_16": "ffeeddccbbaa99887766554433221100",
      "receiver": {
        "class": { "image": "Fixture.Game.dll", "namespace": "", "name": "TraderPanel" },
        "static_field": "Current"
      },
      "args": []
    },
    {
      "key": "storage_deposit_all",
      "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" },
      "method": { "token": 100663299, "static": false, "params": [], "returns": "System.ValueTuple<System.Int32,System.Int32>" },
      "rva": 12288,
      "code_sha256_16": "0123456789abcdef0123456789abcdef",
      "receiver": {
        "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Vault" },
        "static_field": "Shared"
      },
      "args": []
    }
  ],
  "reads": {
    "save_busy": {
      "class": { "image": "Fixture.Game.dll", "namespace": "Fixture", "name": "Archivist" },
      "static_field": "Instance",
      "field_offset": 49
    }
  }
}"#
    .to_owned()
}

pub fn actions() -> ActionsFile {
    ActionsFile::parse(actions_json().as_bytes()).expect("夹具合法")
}

pub fn actions_value() -> serde_json::Value {
    serde_json::from_str(&actions_json()).expect("夹具是合法 JSON")
}

pub fn arm_payload() -> ArmPayload {
    ArmPayload::from_actions(ADAPTER_ID, 123_456_789, 1_700_000_000, &actions()).expect("合法")
}

pub fn request(command: Command) -> Request {
    let digest = match &command {
        Command::Arm(p) => adapter_digest(&p.adapter_id),
        _ => adapter_digest(ADAPTER_ID),
    };
    Request {
        command,
        adapter_digest: digest,
        expected_signature: 0x0102_0304_0506_0708,
        deadline_ms: 987_654_321,
    }
}

pub fn all_commands() -> Vec<Command> {
    let mut out = vec![Command::Arm(arm_payload()), Command::Probe];
    out.extend(Rarity::ALL.map(|rarity| Command::SalvageAll { rarity }));
    out.extend([Command::SellAll, Command::DepositAll, Command::Unload]);
    out.extend(MoveDirection::ALL.map(|direction| Command::MoveSlot {
        direction,
        from: 3,
        to: 12,
        count: 5,
    }));
    out
}

/// 初始化后开始一个请求，返回缓冲区。
pub fn requested(command: Command) -> Box<ShmBuf> {
    let mut buf = Box::new([0u8; SHM_SIZE]);
    host_init(&mut buf, HOST_PID);
    host_begin(&mut buf, &request(command)).expect("开始请求");
    buf
}

/// 把解码结果完整写回一个新缓冲区，用于核对“解码后再编码”的稳定性。
pub fn encode_block(block: &Block) -> Box<ShmBuf> {
    let mut buf = Box::new([0u8; SHM_SIZE]);
    buf[OFF_MAGIC..OFF_MAGIC + 8].copy_from_slice(&MAGIC);
    buf[OFF_VERSION..OFF_VERSION + 4].copy_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    buf[OFF_HOST_PID..OFF_HOST_PID + 4].copy_from_slice(&block.host_pid.to_le_bytes());
    buf[OFF_REQUEST_SEQ..OFF_REQUEST_SEQ + 8].copy_from_slice(&block.request_seq.to_le_bytes());
    buf[OFF_DONE_SEQ..OFF_DONE_SEQ + 8].copy_from_slice(&block.done_seq.to_le_bytes());
    buf[OFF_STATE..OFF_STATE + 4].copy_from_slice(&block.state.code().to_le_bytes());
    if let Some(r) = &block.request {
        r.encode(&mut buf).expect("解码得到的请求可以重新编码");
    }
    if let Some(r) = &block.response {
        r.encode(&mut buf);
    }
    buf
}

pub fn put_u32(buf: &mut ShmBuf, off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

pub fn put_u64(buf: &mut ShmBuf, off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}
