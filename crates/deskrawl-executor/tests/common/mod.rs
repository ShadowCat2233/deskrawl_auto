//! 测试共用的假运行时、假平台与虚构夹具。所有类型名、token、RVA、地址与代码字节都是编造的，
//! 与任何真实游戏无关。

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    dead_code,
    missing_docs
)]

pub mod m14_sim;
pub mod managed_sim;

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;

use deskrawl_exec_proto::{
    ActionsFile, ArmPayload, CODE_DIGEST_LEN, ClassRef, Command, ExecutorEntry, MethodSig, MoveKey,
    Reads, ReceiverRef, Request, Response, SHM_SIZE, SaveBusyRead, ShmBuf, TYPE_BOOLEAN,
    TYPE_INT32, TYPE_VOID, adapter_digest, code_digest_hex, host_begin, host_init,
};
use deskrawl_executor::{
    Arg, ClassHandle, ExecutorState, FieldHandle, HandleReport, Il2cppRuntime, InvokeResult,
    ManagedObject, MethodHandle, MethodInfo, ModuleInfo, ObjectHandle, Platform, ReturnKind,
    StaticFieldRead, Value, handle_request,
};

pub const ADAPTER_ID: &str = "fixture-0.0.1-b1";
pub const HOST_PID: u32 = 4242;
pub const IMAGE: &str = "Fixture.Game.dll";
pub const BASE: usize = 0x1_8000_0000;
pub const ASSEMBLY_SIZE: u64 = 123_456_789;
pub const ASSEMBLY_MTIME: i64 = 1_700_000_000;
pub const MAIN_TID: u32 = 1111;
pub const NOW_MS: u64 = 50_000;
pub const BEFORE_SIG: u64 = 0x1111_2222_3333_4444;
pub const AFTER_SIG: u64 = 0x5555_6666_7777_8888;

pub const SALVAGE_CLASS: ClassHandle = ClassHandle(0x10);
pub const TRADER_CLASS: ClassHandle = ClassHandle(0x20);
pub const VAULT_CLASS: ClassHandle = ClassHandle(0x30);
pub const SALVAGE_TOKEN: u32 = 0x0600_0001;
pub const SELL_TOKEN: u32 = 0x0600_0002;
pub const DEPOSIT_TOKEN: u32 = 0x0600_0003;
pub const SALVAGE_RVA: u32 = 0x1000;
pub const SELL_RVA: u32 = 0x2000;
pub const DEPOSIT_RVA: u32 = 0x3000;
pub const MOVE_IN_TOKEN: u32 = 0x0600_0004;
pub const MOVE_OUT_TOKEN: u32 = 0x0600_0005;
pub const MOVE_RE_TOKEN: u32 = 0x0600_0006;
pub const MOVE_IN_RVA: u32 = 0x4000;
pub const MOVE_OUT_RVA: u32 = 0x4100;
pub const MOVE_RE_RVA: u32 = 0x4200;
pub const MOVE_IN_HANDLE: usize = 0x410;
pub const MOVE_OUT_HANDLE: usize = 0x420;
pub const MOVE_RE_HANDLE: usize = 0x430;
pub const TRADER_OBJ: ObjectHandle = ObjectHandle(0xA000);
pub const VAULT_OBJ: ObjectHandle = ObjectHandle(0xB000);
pub const PAIR_TYPE: &str = "System.ValueTuple<System.Int32,System.Int32>";
pub const TIER_TYPE: &str = "Fixture.Tier";
pub const ARCHIVIST_CLASS: ClassHandle = ClassHandle(0x40);
pub const ARCHIVIST_OBJ: ObjectHandle = ObjectHandle(0xC000);
pub const ARCHIVIST_FIELD: &str = "Instance";
pub const BUSY_OFFSET: u32 = 0x31;
pub const BUSY_FIELD: FieldHandle = FieldHandle(0x4100);

/// 某个 RVA 处的虚构入口代码。
pub fn fake_code(rva: u32) -> Vec<u8> {
    (0..CODE_DIGEST_LEN + 16)
        .map(|i| (i as u32).wrapping_mul(7).wrapping_add(rva >> 8) as u8)
        .collect()
}

fn class_ref(namespace: &str, name: &str) -> ClassRef {
    ClassRef {
        image: IMAGE.to_owned(),
        namespace: namespace.to_owned(),
        name: name.to_owned(),
    }
}

pub fn actions() -> ActionsFile {
    let digest = |rva| code_digest_hex(&fake_code(rva)).unwrap();
    let file = ActionsFile {
        m16: None,
        schema: 1,
        executor: vec![
            ExecutorEntry {
                key: "salvage_all_by_rarity".to_owned(),
                class: class_ref("Fixture", "ScrapWorks"),
                method: MethodSig {
                    token: SALVAGE_TOKEN,
                    is_static: true,
                    params: vec![TIER_TYPE.to_owned()],
                    returns: TYPE_INT32.to_owned(),
                },
                rva: SALVAGE_RVA,
                code_sha256_16: digest(SALVAGE_RVA),
                receiver: None,
                args: vec![0, 1, 2, 3],
            },
            ExecutorEntry {
                key: "merchant_sell_all".to_owned(),
                class: class_ref("", "TraderPanel"),
                method: MethodSig {
                    token: SELL_TOKEN,
                    is_static: false,
                    params: vec![],
                    returns: TYPE_VOID.to_owned(),
                },
                rva: SELL_RVA,
                code_sha256_16: digest(SELL_RVA),
                receiver: Some(ReceiverRef {
                    class: class_ref("", "TraderPanel"),
                    static_field: "Current".to_owned(),
                }),
                args: vec![],
            },
            ExecutorEntry {
                key: "storage_deposit_all".to_owned(),
                class: class_ref("Fixture", "Vault"),
                method: MethodSig {
                    token: DEPOSIT_TOKEN,
                    is_static: false,
                    params: vec![],
                    returns: PAIR_TYPE.to_owned(),
                },
                rva: DEPOSIT_RVA,
                code_sha256_16: digest(DEPOSIT_RVA),
                receiver: Some(ReceiverRef {
                    class: class_ref("Fixture", "Vault"),
                    static_field: "Shared".to_owned(),
                }),
                args: vec![],
            },
        ],
        moves: None,
        managed: None,
        m14: None,
        reads: Some(Reads {
            save_busy: SaveBusyRead {
                class: class_ref("Fixture", "Archivist"),
                static_field: ARCHIVIST_FIELD.to_owned(),
                field_offset: BUSY_OFFSET,
            },
        }),
    };
    file.validate().unwrap();
    file
}

pub fn arm_payload() -> ArmPayload {
    ArmPayload::from_actions(ADAPTER_ID, ASSEMBLY_SIZE, ASSEMBLY_MTIME, &actions()).unwrap()
}

/// 带可选 `moves` 的 `actions.json`（三条搬运目标准备在 `Vault` 上）。
pub fn actions_with_moves() -> ActionsFile {
    let digest = |rva| code_digest_hex(&fake_code(rva)).unwrap();
    let move_entry = |key: MoveKey, token: u32, rva: u32, returns: &str| ExecutorEntry {
        key: key.as_str().to_owned(),
        class: class_ref("Fixture", "Vault"),
        method: MethodSig {
            token,
            is_static: false,
            params: vec![
                TYPE_INT32.to_owned(),
                TYPE_INT32.to_owned(),
                TYPE_INT32.to_owned(),
            ],
            returns: returns.to_owned(),
        },
        rva,
        code_sha256_16: digest(rva),
        receiver: Some(ReceiverRef {
            class: class_ref("Fixture", "Vault"),
            static_field: "Shared".to_owned(),
        }),
        args: vec![],
    };
    let mut file = actions();
    file.moves = Some(vec![
        move_entry(
            MoveKey::InventoryToStorage,
            MOVE_IN_TOKEN,
            MOVE_IN_RVA,
            TYPE_BOOLEAN,
        ),
        move_entry(
            MoveKey::StorageToInventory,
            MOVE_OUT_TOKEN,
            MOVE_OUT_RVA,
            TYPE_BOOLEAN,
        ),
        move_entry(
            MoveKey::StorageToStorage,
            MOVE_RE_TOKEN,
            MOVE_RE_RVA,
            TYPE_VOID,
        ),
    ]);
    file.validate().unwrap();
    file
}

pub fn arm_payload_with_moves() -> ArmPayload {
    ArmPayload::from_actions(
        ADAPTER_ID,
        ASSEMBLY_SIZE,
        ASSEMBLY_MTIME,
        &actions_with_moves(),
    )
    .unwrap()
}

fn method(
    handle: usize,
    token: u32,
    is_static: bool,
    params: &[&str],
    ret: &str,
    rva: u32,
) -> MethodInfo {
    MethodInfo {
        handle: MethodHandle(handle),
        token,
        is_static,
        param_count: params.len() as u32,
        param_types: params.iter().map(|s| (*s).to_owned()).collect(),
        return_type: ret.to_owned(),
        code_address: BASE + rva as usize,
    }
}

/// 可编程的假 IL2CPP 运行时。
#[derive(Debug, Clone)]
pub struct FakeRuntime {
    pub classes: HashMap<(String, String, String), ClassHandle>,
    pub methods: HashMap<(ClassHandle, u32), MethodInfo>,
    pub code: HashMap<usize, Vec<u8>>,
    pub statics: HashMap<(ClassHandle, String), StaticFieldRead>,
    /// （类, 偏移）→ 布尔实例字段。
    pub bool_fields: HashMap<(ClassHandle, u32), FieldHandle>,
    /// 读取 `read_bool_field` 的调用记录。
    pub bool_reads: Vec<(ObjectHandle, ClassHandle, FieldHandle)>,
    pub vm_thread: bool,
    pub attached: bool,
    /// 存档系统单例上“忙”字节的值；`None` 表示读取失败。
    pub save_busy: Option<bool>,
    pub game_state: Option<bool>,
    pub inventory_before: Option<u64>,
    pub inventory_after: Option<u64>,
    pub invoke_result: InvokeResult,
    pub invocations: Vec<(MethodHandle, Option<ObjectHandle>, Vec<Arg>, ReturnKind)>,
    pub panic_on_invoke: bool,
    pub panic_on_resolve: bool,
    /// M13 托管测试虚拟对象表（仅 M13 测试设置为 Some，不影响旧测试路径）。
    pub managed: Option<Box<managed_sim::ManagedSim>>,
}

impl FakeRuntime {
    pub fn new() -> Self {
        let mut classes = HashMap::new();
        let key = |ns: &str, n: &str| (IMAGE.to_owned(), ns.to_owned(), n.to_owned());
        classes.insert(key("Fixture", "ScrapWorks"), SALVAGE_CLASS);
        classes.insert(key("", "TraderPanel"), TRADER_CLASS);
        classes.insert(key("Fixture", "Vault"), VAULT_CLASS);
        classes.insert(key("Fixture", "Archivist"), ARCHIVIST_CLASS);
        let mut methods = HashMap::new();
        methods.insert(
            (SALVAGE_CLASS, SALVAGE_TOKEN),
            method(
                0x100,
                SALVAGE_TOKEN,
                true,
                &[TIER_TYPE],
                TYPE_INT32,
                SALVAGE_RVA,
            ),
        );
        methods.insert(
            (TRADER_CLASS, SELL_TOKEN),
            method(0x200, SELL_TOKEN, false, &[], TYPE_VOID, SELL_RVA),
        );
        methods.insert(
            (VAULT_CLASS, DEPOSIT_TOKEN),
            method(0x300, DEPOSIT_TOKEN, false, &[], PAIR_TYPE, DEPOSIT_RVA),
        );
        for (token, rva, returns, handle) in [
            (MOVE_IN_TOKEN, MOVE_IN_RVA, TYPE_BOOLEAN, MOVE_IN_HANDLE),
            (MOVE_OUT_TOKEN, MOVE_OUT_RVA, TYPE_BOOLEAN, MOVE_OUT_HANDLE),
            (MOVE_RE_TOKEN, MOVE_RE_RVA, TYPE_VOID, MOVE_RE_HANDLE),
        ] {
            methods.insert(
                (VAULT_CLASS, token),
                method(
                    handle,
                    token,
                    false,
                    &[TYPE_INT32, TYPE_INT32, TYPE_INT32],
                    returns,
                    rva,
                ),
            );
        }
        let mut code = HashMap::new();
        for rva in [
            SALVAGE_RVA,
            SELL_RVA,
            DEPOSIT_RVA,
            MOVE_IN_RVA,
            MOVE_OUT_RVA,
            MOVE_RE_RVA,
        ] {
            code.insert(BASE + rva as usize, fake_code(rva));
        }
        let mut statics = HashMap::new();
        statics.insert((TRADER_CLASS, "Current".to_owned()), alive(TRADER_OBJ));
        statics.insert((VAULT_CLASS, "Shared".to_owned()), alive(VAULT_OBJ));
        statics.insert(
            (ARCHIVIST_CLASS, ARCHIVIST_FIELD.to_owned()),
            alive(ARCHIVIST_OBJ),
        );
        let mut bool_fields = HashMap::new();
        bool_fields.insert((ARCHIVIST_CLASS, BUSY_OFFSET), BUSY_FIELD);
        Self {
            classes,
            methods,
            code,
            statics,
            bool_fields,
            bool_reads: Vec::new(),
            vm_thread: true,
            attached: true,
            save_busy: Some(false),
            game_state: None,
            inventory_before: Some(BEFORE_SIG),
            inventory_after: Some(AFTER_SIG),
            invoke_result: InvokeResult::Ok(Value::Void),
            invocations: Vec::new(),
            panic_on_invoke: false,
            panic_on_resolve: false,
            managed: None,
        }
    }

    pub fn method_mut(&mut self, class: ClassHandle, token: u32) -> &mut MethodInfo {
        self.methods.get_mut(&(class, token)).unwrap()
    }
}

impl Default for FakeRuntime {
    fn default() -> Self {
        Self::new()
    }
}

pub fn alive(handle: ObjectHandle) -> StaticFieldRead {
    StaticFieldRead {
        self_typed: true,
        object: Some(ManagedObject {
            handle,
            alive: true,
        }),
    }
}

impl Il2cppRuntime for FakeRuntime {
    fn resolve_class(&mut self, image: &str, namespace: &str, name: &str) -> Option<ClassHandle> {
        if self.panic_on_resolve {
            panic!("注入的解析 panic");
        }
        self.classes
            .get(&(image.to_owned(), namespace.to_owned(), name.to_owned()))
            .copied()
    }

    fn find_method_by_token(&mut self, class: ClassHandle, token: u32) -> Option<MethodInfo> {
        self.methods.get(&(class, token)).cloned()
    }

    fn read_code_bytes(&mut self, address: usize, len: usize) -> Option<Vec<u8>> {
        self.code
            .get(&address)
            .and_then(|c| c.get(..len))
            .map(<[u8]>::to_vec)
    }

    fn static_field_object(&mut self, class: ClassHandle, field: &str) -> Option<StaticFieldRead> {
        self.statics.get(&(class, field.to_owned())).copied()
    }

    fn invoke(
        &mut self,
        method: &MethodInfo,
        receiver: Option<ObjectHandle>,
        args: &[Arg],
        ret: ReturnKind,
    ) -> InvokeResult {
        if let Some(sim) = self.managed.as_mut() {
            return sim.invoke(method, receiver, args, ret);
        }
        self.invocations
            .push((method.handle, receiver, args.to_vec(), ret));
        if self.panic_on_invoke {
            panic!("注入的调用 panic");
        }
        self.invoke_result.clone()
    }

    fn is_vm_thread(&mut self) -> bool {
        self.vm_thread
    }

    fn thread_attached(&mut self) -> bool {
        self.attached
    }

    fn instance_bool_field(&mut self, class: ClassHandle, offset: u32) -> Option<FieldHandle> {
        self.bool_fields.get(&(class, offset)).copied()
    }

    fn read_bool_field(
        &mut self,
        object: ObjectHandle,
        class: ClassHandle,
        field: FieldHandle,
    ) -> Option<bool> {
        self.bool_reads.push((object, class, field));
        // 只有存档系统单例上登记过的布尔字段有值；其他组合等同于对象类型不符。
        let known = self
            .bool_fields
            .get(&(ARCHIVIST_CLASS, BUSY_OFFSET))
            .is_some_and(|f| *f == field);
        if object == ARCHIVIST_OBJ && class == ARCHIVIST_CLASS && known {
            self.save_busy
        } else {
            None
        }
    }

    fn game_state_allows(&mut self) -> Option<bool> {
        self.game_state
    }

    fn inventory_digest(&mut self) -> Option<u64> {
        if let Some(sim) = self.managed.as_ref() {
            return sim.digest;
        }
        if self.invocations.is_empty() {
            self.inventory_before
        } else {
            self.inventory_after
        }
    }

    fn find_field_at_offset(
        &mut self,
        class: ClassHandle,
        offset: u32,
        is_static: bool,
    ) -> Option<FieldHandle> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.find_field_at_offset(class, offset, is_static))
    }

    fn field_type_name(&mut self, field: FieldHandle) -> Option<String> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.field_type_name(field))
    }

    fn field_is_static(&mut self, field: FieldHandle) -> bool {
        self.managed
            .as_mut()
            .is_some_and(|sim| sim.field_is_static(field))
    }

    fn param_is_reference(&mut self, method: MethodHandle, index: u32) -> bool {
        self.managed
            .as_mut()
            .is_some_and(|sim| sim.param_is_reference(method, index))
    }

    fn object_alive(&mut self, object: ObjectHandle) -> bool {
        self.managed
            .as_ref()
            .is_some_and(|sim| sim.object_alive(object))
    }

    fn read_bool(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<bool> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.read_bool(object, field))
    }

    fn read_i32(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<i32> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.read_i32(object, field))
    }

    fn read_ref(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<ObjectHandle> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.read_ref(object, field))
    }

    fn read_static_bool(&mut self, field: FieldHandle) -> Option<bool> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.read_static_bool(field))
    }

    fn read_static_i32(&mut self, field: FieldHandle) -> Option<i32> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.read_static_i32(field))
    }

    fn array_len(&mut self, array: ObjectHandle) -> Option<u32> {
        self.managed.as_mut().and_then(|sim| sim.array_len(array))
    }

    fn array_ref_at(&mut self, array: ObjectHandle, index: u32) -> Option<ObjectHandle> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.array_ref_at(array, index))
    }

    fn list_snapshot(&mut self, list: ObjectHandle) -> Option<(ObjectHandle, u32)> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.list_snapshot(list))
    }

    fn string_new_ascii(&mut self, text: &str) -> Option<ObjectHandle> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.string_new_ascii(text))
    }

    fn array_header_offsets(&mut self) -> Option<(u32, u32)> {
        Some((0x18, 0x20))
    }

    fn field_offset_of(&mut self, field: FieldHandle) -> Option<u32> {
        self.managed
            .as_ref()
            .and_then(|sim| sim.m14_field_offset(field))
    }

    fn read_f32(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<f32> {
        self.managed
            .as_ref()
            .and_then(|sim| sim.m14_read_f32(object, field))
    }

    fn string_new_utf8(&mut self, text: &str) -> Option<ObjectHandle> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.m14_string_new_utf8(text))
    }

    fn read_string(&mut self, s: ObjectHandle) -> Option<String> {
        self.managed
            .as_ref()
            .and_then(|sim| sim.strings.get(&s.0).cloned())
    }

    fn string_array_new(
        &mut self,
        method: &MethodInfo,
        param_index: u32,
        items: &[ObjectHandle],
    ) -> Option<ObjectHandle> {
        if param_index >= method.param_count {
            return None;
        }
        self.managed
            .as_mut()
            .and_then(|sim| sim.m14_string_array_new(items))
    }

    fn dict_ref_entries(
        &mut self,
        dict: ObjectHandle,
    ) -> Option<Vec<(ObjectHandle, ObjectHandle)>> {
        self.managed
            .as_ref()
            .and_then(|sim| sim.m14_dict_entries(dict))
    }

    fn find_instance_field_by_type(
        &mut self,
        class: ClassHandle,
        type_name: &str,
    ) -> Option<FieldHandle> {
        self.managed
            .as_ref()
            .and_then(|sim| sim.m14_find_field_by_type(class, type_name))
    }

    fn create_action3_delegate(
        &mut self,
        _method: &MethodInfo,
        _cb_param_idx: u32,
        channel: u32,
        _kind: u32,
        _layout: deskrawl_executor::bridge::Action3Layout,
    ) -> Option<deskrawl_executor::DelegateRef> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.m14_create_delegate(channel, false, None))
    }

    fn create_predicate_delegate(
        &mut self,
        _method: &MethodInfo,
        _cb_param_idx: u32,
        channel: u32,
        target_uid: &str,
    ) -> Option<deskrawl_executor::DelegateRef> {
        self.managed
            .as_mut()
            .and_then(|sim| sim.m14_create_delegate(channel, true, Some(target_uid)))
    }

    fn free_gc_handle(&mut self, gc_handle: usize) {
        if let Some(sim) = self.managed.as_mut() {
            sim.m14_free_gc(gc_handle);
        }
    }
}

/// 可编程的假平台；微秒时钟每次读取前进 5。
#[derive(Debug)]
pub struct FakePlatform {
    pub current_tid: Cell<u32>,
    pub window_tid: Cell<Option<u32>>,
    pub now_ms: Cell<u64>,
    pub now_us: Cell<u64>,
    pub module: Option<ModuleInfo>,
}

impl FakePlatform {
    pub fn new() -> Self {
        Self {
            current_tid: Cell::new(MAIN_TID),
            window_tid: Cell::new(Some(MAIN_TID)),
            now_ms: Cell::new(NOW_MS),
            now_us: Cell::new(1_000),
            module: Some(ModuleInfo {
                base: BASE,
                path: PathBuf::from("C:\\fixture\\GameAssembly.dll"),
                size: ASSEMBLY_SIZE,
                mtime_unix: ASSEMBLY_MTIME,
            }),
        }
    }
}

impl Default for FakePlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl Platform for FakePlatform {
    fn current_thread_id(&self) -> u32 {
        self.current_tid.get()
    }

    fn window_thread_id(&self) -> Option<u32> {
        self.window_tid.get()
    }

    fn monotonic_ms(&self) -> u64 {
        self.now_ms.get()
    }

    fn monotonic_us(&self) -> u64 {
        let v = self.now_us.get();
        self.now_us.set(v + 5);
        v
    }

    fn game_assembly(&self) -> Option<ModuleInfo> {
        self.module.clone()
    }
}

/// 一个完整的假环境：共享内存、运行时、平台与组件状态。
pub struct World {
    pub shm: Box<ShmBuf>,
    pub rt: FakeRuntime,
    pub platform: FakePlatform,
    pub state: ExecutorState,
}

impl World {
    pub fn new() -> Self {
        let mut shm = Box::new([0u8; SHM_SIZE]);
        host_init(&mut shm, HOST_PID);
        Self {
            shm,
            rt: FakeRuntime::new(),
            platform: FakePlatform::new(),
            state: ExecutorState::new(),
        }
    }

    /// 宿主侧的请求（截止时间在当前时间之后）。
    pub fn request(&self, command: Command) -> Request {
        let digest = match &command {
            Command::Arm(p) => adapter_digest(&p.adapter_id),
            Command::ArmManaged(p) => adapter_digest(&p.adapter_id),
            _ => adapter_digest(ADAPTER_ID),
        };
        Request {
            command,
            adapter_digest: digest,
            expected_signature: BEFORE_SIG,
            deadline_ms: NOW_MS + 2_000,
        }
    }

    /// 宿主开始请求。
    pub fn begin(&mut self, request: &Request) -> u64 {
        host_begin(&mut self.shm, request).unwrap()
    }

    /// 组件处理一次。
    pub fn handle(&mut self) -> HandleReport {
        handle_request(&mut self.shm, &mut self.rt, &self.platform, &mut self.state)
    }

    /// 开始请求、处理并解码响应。
    pub fn run_request(&mut self, request: &Request) -> (HandleReport, Response) {
        self.begin(request);
        let report = self.handle();
        let response = Response::decode(&self.shm).expect("处理后缓冲区必须能解码出响应");
        (report, response)
    }

    pub fn run(&mut self, command: Command) -> (HandleReport, Response) {
        let request = self.request(command);
        self.run_request(&request)
    }

    /// 成功启用。
    pub fn arm(&mut self) {
        let (_, r) = self.run(Command::Arm(arm_payload()));
        assert_eq!(
            r.outcome,
            deskrawl_exec_proto::Outcome::Ok,
            "{:?}",
            r.exception
        );
        assert!(self.state.is_armed());
    }

    /// 带搬运条目成功启用。
    pub fn arm_with_moves(&mut self) {
        let (_, r) = self.run(Command::Arm(arm_payload_with_moves()));
        assert_eq!(
            r.outcome,
            deskrawl_exec_proto::Outcome::Ok,
            "{:?}",
            r.exception
        );
        assert!(self.state.is_armed());
    }
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}
