# 进程内执行器技术预研（M8c）

本文记录 M8c 预研的结论。按 D-022，托管模式要自动执行游戏的三个批量动作：按品质全部分解、商人全部出售、仓库全部存入。执行器是一个进程内组件，在 Unity 主线程调用这些批量按钮本来就会调用的游戏方法，不做界面输入。本文回答五个问题：

1. 三个批量动作各调用哪个游戏方法：签名、接收对象、只读取得方式、前置条件、检查内容与副作用，以及不打开面板时调用是否安全；
2. 由 Rust 构建的原生组件用什么机制在主线程执行，以及外部 `deskrawl_auto` 如何与它通信、如何调用 IL2CPP 方法；
3. 安全设计：命令白名单、参数校验、按适配包锁定版本、超时、任一方中途退出时的处理与卸载策略；
4. 如何接入 `deskrawl-managed` 状态机，回执与测试策略；
5. 分阶段实施计划。

按 `clean-room.md` 与 `privacy.md`，本文不含游戏文本、字符串字面量、存档内容、地址、偏移、token 或代码摘要，只出现类型名、字段名、枚举常量名等结构性标识；混淆的方法名与类型名按职责描述。下文数据来自本机游戏（Unity 6000.3，IL2CPP，metadata v39）、对 `GameAssembly.dll` 的静态反汇编，以及以只读权限对运行中游戏的观察。预研期间没有注入、没有在游戏中执行代码、没有写游戏内存或存档、没有模拟输入。

## 0. 结论

- **三个入口都已按结构唯一识别**，都直接操作背包单例，**不依赖面板是否打开**：
  - **分解**：一个混淆的静态“分解”类型上的静态方法 `int (ItemRarity)`，返回分解的件数。分解面板四个品质按钮的回调都是只设置品质参数（0–3）后尾调用它的静态 lambda。没有接收对象。
  - **出售**：`MerchantUI` 上的一个无参实例方法，由面板的 `Awake` 注册为“全部出售”按钮的回调。接收对象是 `MerchantUI` 单例；出售范围由面板上的五个筛选开关（`Toggle.isOn`）决定。
  - **存入**：`Storage` 上的一个无参实例方法，返回 `ValueTuple<int, int>`（存入的格子数、未能放入的格子数）。仓库面板的按钮回调只是调用它，再按返回值显示提示。接收对象是 `Storage` 单例。
- **三者都跳过锁定物品**，并且调用的是同一个格子检查（有实例时读实例的 `Locked`，否则读格子的 `Locked`，与 M7 写的是同一对字段）。分解另外跳过受保护物品，存入另外跳过分配给战斗自动化的消耗品。**M8 的“先锁定要保留的物品，再执行批量操作”在自动执行时同样成立。**
- **只有出售会检查存档系统的“忙”标志**，忙时直接返回；**分解与存入不检查**。执行器必须自己在调用前检查这个标志。主线程执行本身保证了调用不会与保存流程在同一帧内交错。
- **在线经济日志**：分解与出售在逐件处理时各写一条经济日志（分解记录带实例与掉落编号），与玩家按按钮完全相同；存入不写经济日志。这正是 D-022 要求“调用同一个方法”的原因。
- **接收对象只读可得**：实测在城镇中、没有打开任何批量面板时，背包、仓库、战斗自动化、存档系统、玩家数据、商人面板、分解面板、仓库面板这 8 个单例都存在，原生对象都存活；商人面板的五个筛选开关都可读。
- **推荐机制**：用 `SetWindowsHookExW(WH_GETMESSAGE, …, 游戏窗口线程)` 让 Windows 把 Rust 组件加载进游戏进程，组件在钩子回调中（即游戏窗口线程、也就是 Unity 主线程的消息泵中）处理 `deskrawl_auto` 投递的注册窗口消息，命令与结果经命名共享内存传递，调用用 `il2cpp_runtime_invoke` 并捕获托管异常。它不需要 `CreateRemoteThread` 或 `WriteProcessMemory`，不修改游戏文件或代码，卸载由 `UnhookWindowsHookEx` 完成，平时没有任何逐帧开销。详见第 3 节。
- **所需的 IL2CPP 导出全部存在**（第 3.4 节表），Unity 的 `PlayerLoop.GetCurrentPlayerLoop/SetPlayerLoop` 与 `GameObject.activeInHierarchy` 也保留在构建中，可作备选。
- **版本锁定**：GAP 的 `data/actions.json`（`gap-spec.md` 第 8 节已预留）记录三个入口的声明类型、签名、token、RVA 与代码摘要，执行器在进程内用 token 解析方法并逐项核对；任何一项不符就禁用执行器，没有降级路径。
- **待实机核对的假设**：游戏窗口所属线程就是 IL2CPP 主线程。按 Unity Windows 播放器的结构这是成立的，但本预研没有在运行中的游戏上验证线程编号（只读查询也被本任务的审核拦下），列为第 1 阶段的第一项验收（第 6 节）。

## 1. 方法与工具

- 探针：
  - `crates/deskrawl-game/examples/write_probe.rs` 新增 `entries` 子命令：

    ```
    cargo run -p deskrawl-game --example write_probe -- [--game <游戏目录>] entries
    ```

    按结构识别三个入口，打印签名、token、RVA、入口代码的 SHA-256 摘要（前 16 位）、三者共同调用的格子检查、是否读取存档系统，并检查执行器需要的 IL2CPP 导出与 Unity 方法是否保留。识别规则：
    - **分解**：`SalvagePanelUI` 的编译器生成嵌套类型中，形如“清零方法信息参数、给第一个参数赋常量、尾调用”的 lambda，目标签名为 `static int (ItemRarity)`，且所有 lambda 指向同一目标；
    - **出售**：`MerchantUI.Awake` 中唯一一个以方法引用形式出现的无参 `void` 实例方法；
    - **存入**：`Storage` 上无参、返回 `ValueTuple<int, int>`、并调用 `CombatAutomationSystem` 方法的唯一实例方法（同签名的另一个方法是“全部取出”，它不读取战斗自动化）。

    任一规则的候选不是恰好一个就报错。
  - `crates/deskrawl-game/examples/state_probe.rs` 新增 `--receivers`：打印第 2.4 节的接收对象是否存在、原生对象是否存活（`UnityEngine.Object` 的原生指针字段非 0），以及商人面板五个筛选开关的值。
- **静态分析**：沿用 M7、M8 的方法指针表、元数据用法槽与 `iced-x86` 反汇编（`write_probe disasm/calls/refs`），从按钮回调追踪到实际修改背包的方法。
- **运行时观察**：只以 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION` 打开游戏进程，类型按类型信息引用槽定位并与 metadata 核对类名、token 与字段偏移。
- 探针只把结果打印到控制台。临时输出只放在 `%TEMP%`，结束后已删除。

## 2. 问题一：三个批量方法

### 2.1 调用链

| 动作 | 按钮回调 | 实际方法 | 接收对象 | 返回值 |
| --- | --- | --- | --- | --- |
| 按品质全部分解 | 分解面板四个品质按钮，各是一个静态 lambda | 静态分解类型的“按品质全部分解” | 无（静态方法） | `int`：分解件数 |
| 全部出售 | 商人面板 `Awake` 注册的无参实例方法 | 该方法本身 | `MerchantUI` 单例 | 无 |
| 全部存入 | 仓库面板的回调，调用后按返回值显示提示 | `Storage` 的“全部存入” | `Storage` 单例 | `ValueTuple<int, int>`：存入格子数、未放入格子数 |

- 分解 lambda 传入的品质值是 `ItemRarity` 的 0–3，对应面板上的四个按钮。更高品质没有按钮，也不应由执行器传入。
- 出售与存入的实际方法就是回调本身或回调唯一调用的方法，面板回调除了调用之外只做提示，执行器不需要经过回调。
- 三个方法都只依赖单例与背包，不读取面板是否打开，也不检查当前是否在城镇或商人旁边。游戏只是通过“只有在城镇中靠近 NPC 才能打开面板”来限制它们的调用时机。

### 2.2 逐件检查

| 检查 | 分解 | 出售 | 存入 |
| --- | --- | --- | --- |
| 背包单例存在且原生对象存活 | 是，否则返回 0 | 是，否则返回 | 否（直接访问，空时抛托管空引用异常） |
| 存档系统“忙”标志 | **否** | 是，忙时直接返回 | **否** |
| 空格子 | 跳过 | 跳过 | 跳过 |
| 锁定（实例或格子的 `Locked`） | 跳过 | 跳过 | 跳过 |
| 其他排除 | 物品不可分解；受保护（远古、黑雾、神圣与符文套装品质，与 M8 预研第 3.1 节一致）；品质不等于参数 | 面板开关：两个类型开关（装备、消耗品）与三个品质开关（普通、优秀、稀有）；不在开关范围内的跳过 | 分配给战斗自动化的消耗品；仓库放不下的留在背包 |

- 品质取法与 M5 相同：有实例时用实例品质，否则用物品定义的基础品质。
- 出售的开关值随 PlayerPrefs 保存，面板 `Awake` 时读入。实测面板关闭时 `MerchantUI` 单例与五个开关对象都存在，可以只读取得，因此执行前就能算出“将被出售”的完整范围。单例在 `Awake` 中赋值，只有面板对象激活过才会出现；本次实测的会话是否打开过商人面板未知，所以“单例非空且原生对象存活”必须作为出售的执行前提逐次检查（第 4.4 节），不能假定始终成立。

### 2.3 副作用

| 动作 | 逐件 | 结束后 |
| --- | --- | --- |
| 分解 | 计算材料；**在线时写一条分解经济日志**（带实例与掉落编号）；清空格子；从物品注册表删除实例；材料加入背包 | 有分解时：音效、背包变化事件、材料飘字（位置取场景中的对象）、分解类型的静态事件（分解面板据此刷新材料行） |
| 出售 | 计算售价；登记到回购列表（按调用关系推断）；**在线时写一条出售经济日志**；清空格子 | 有出售时：加金币、背包变化事件、刷新回购列表、金币飘字；没有可售物品时显示提示 |
| 存入 | 堆叠合并或放入第一个空格、清空背包格子（与 M7 预研第 5.1 节的单件转移相同） | 有存入时：仓库变化通知（触发事件、置待保存标记、音效） |

- 三个方法都会触发游戏自己的变化事件与待保存处理，执行器不需要像 M7 那样自己置待保存标记。
- 飘字、音效与刷新会涉及 Unity 场景对象，**必须在主线程调用**。

### 2.4 接收对象的只读取得

`state_probe --receivers` 在在线角色、位于城镇、没有打开任何批量面板时的结果：

| 对象 | 用途 | 结果 |
| --- | --- | --- |
| `Inventory` | 三个方法读取的背包 | 存在，原生对象存活 |
| `Storage` | 存入的接收对象 | 存在，原生对象存活 |
| `CombatAutomationSystem` | 存入时排除消耗品 | 存在，原生对象存活 |
| `SaveSystem` | “忙”标志 | 存在，原生对象存活 |
| `PlayerData` | 出售加金币 | 存在，原生对象存活 |
| `MerchantUI` | 出售的接收对象与开关 | 存在，原生对象存活；五个开关可读 |
| `SalvagePanelUI`、`StorageUI` | 面板本身（执行器不调用，用于诊断） | 存在，原生对象存活 |

- 都是“类型为自身的静态字段”单例，按 M3b 的方法经类型信息引用槽定位。进程内则用 `il2cpp_class_get_field_from_name` 与 `il2cpp_field_static_get_value` 读取同一个静态字段（第 3.4 节）。
- 静态分解类型没有接收对象，但它有一个静态事件字段，由分解面板在 `Start` 中订阅。Unity 只在对象第一次激活时执行 `Start`，所以面板对象从未激活过时可能还没有订阅者；这时方法只是跳过事件调用（事件为空时不调用），分解本身不受影响。

### 2.5 不打开面板时调用是否安全

| 动作 | 结论 | 理由 |
| --- | --- | --- |
| 分解 | 安全 | 静态方法，只读背包单例；对面板只通过事件间接刷新 |
| 存入 | 安全，前提是执行器先检查“忙”标志 | 只用 `Storage`、`Inventory`、`CombatAutomationSystem` 单例；面板只负责提示 |
| 出售 | 安全，但范围取决于开关 | 方法读取面板对象的开关与两个界面位置（飘字锚点），面板关闭时这些对象仍在；**不依赖当前商人**，售价按物品计算 |

- 不打开面板还有一个好处：在线角色只在没有打开面板时自动保存（M7 预研第 4.3 节），执行器不打开面板，不会推迟保存。
- 风险：玩家正在拖拽物品（界面持有临时堆叠）时执行批量操作，可能与拖拽冲突。执行器应要求界面没有持有临时堆叠；这需要在第 2 阶段核对一个可读的托管信号，见第 7 节。

## 3. 问题二：主线程执行机制

### 3.1 要求

- 动作必须在 Unity 主线程、在没有托管代码正在执行的位置调用（第 2.3 节）。
- 组件是 MIT/Apache Rust；`unsafe` 只在 `sys.rs` 模块；没有隐藏开关；源码构建与发布构建行为相同。
- 平时不运行任何代码，只在收到命令时执行一次；可以完整卸载，不留下补丁。

### 3.2 候选机制

| 机制 | 安装与移除 | 主线程 | 崩溃风险 | 可检测性 | 随游戏更新 |
| --- | --- | --- | --- | --- | --- |
| **(A) `WH_GETMESSAGE` 线程钩子** | 外部进程 `SetWindowsHookExW` 指定游戏窗口线程，Windows 在下一条消息时把 DLL 映射进游戏；`UnhookWindowsHookEx` 后由系统卸载 | 回调在游戏窗口线程的 `PeekMessage` 中执行 | 低：只在收到自己的消息时运行；不改代码与数据 | 进程中多一个模块；没有远程线程、没有写内存 | 与游戏代码无关，只依赖窗口线程 = 主线程 |
| (B) 远程线程加载 + 主线程挂接 | `CreateRemoteThread` 调用 `LoadLibraryW`；还要另选 (A)/(C)/(D) 才能到主线程；`FreeLibrary` 卸载 | 本身不在主线程 | 中：需要 `PROCESS_CREATE_THREAD`、`PROCESS_VM_WRITE` | 远程线程与写内存是最典型的注入特征 | 同所选挂接点 |
| (C) PlayerLoop 插入 | 先到主线程（需要 (A) 或 (B)），调用 `GetCurrentPlayerLoop`、构造新的托管数组与结构、`SetPlayerLoop`；卸载前必须恢复原循环 | 每帧固定阶段 | 中：托管结构与数组要按 IL2CPP 规则分配；原生回调指针的语义没有公开文档；忘记恢复就卸载会在下一帧崩溃 | 改变了引擎状态 | 依赖 Unity API，较稳定 |
| (D) 替换某个 `Update` 的方法指针 | 写游戏数据（方法指针或虚表） | 每帧 | 中高：需要原子替换，与主线程竞争 | 改了游戏数据，容易被检测 | 每个版本都要重新找挂接点 |
| (E) 代理 DLL | 在游戏目录放一个被加载的系统 DLL 同名文件，删除文件即移除 | 仍需 (A)/(C)/(D) | 中：随游戏启动常驻 | 游戏目录多出文件，Steam 校验会发现 | 游戏更新可能覆盖或失效 |
| (F) 向主线程排队 APC | `QueueUserAPC` | 只在主线程进入可警报等待时执行，时机不可控 | 高：可能在任意原生调用中执行 | 中 | 不适用 |

结论：

- (B) 与 (E) 只解决“加载”，不解决“到主线程”，并且各有明显代价：(B) 需要最敏感的进程权限，(E) 修改游戏目录（M8 预研第 4.2 节已指出）。
- (C) 是 Unity 意义上最规范的每帧挂接点，但安装本身需要先在主线程执行代码；托管结构与数组的构造、恢复要求都会增加崩溃面。执行器只需偶尔执行一次命令，不需要每帧回调。
- (D) 修改游戏数据，与“只调用游戏自己的方法”的原则不符。
- **推荐 (A)**：
  - 加载、执行、卸载都使用公开的 Windows API，系统负责把模块映射进游戏、在钩子移除后卸载；
  - 不需要 `PROCESS_CREATE_THREAD` 或 `PROCESS_VM_WRITE`，也不写游戏内存，`deskrawl_auto` 对游戏进程仍然只有 M7 的读写权限；
  - 回调只在主线程的消息泵中运行，没有自己的线程；
  - 不修改游戏代码、数据或文件，游戏更新不影响机制本身。

### 3.3 方案 (A) 的细节

1. **安装**：`deskrawl_auto` 在自己的进程中加载组件 DLL，取得回调地址；按游戏进程编号枚举顶层窗口取得游戏主窗口，用 `GetWindowThreadProcessId` 取得窗口线程；调用 `SetWindowsHookExW(WH_GETMESSAGE, 回调, 模块, 窗口线程)`。两个进程同为当前用户、同一完整性级别，满足 UIPI 要求。
2. **触发**：`deskrawl_auto` 用 `RegisterWindowMessageW` 注册一个带版本号的消息，执行命令时向游戏窗口 `PostMessageW`。回调只在 `wParam == PM_REMOVE` 且消息为该注册消息时处理，处理后把消息改为 `WM_NULL`，再调用 `CallNextHookEx`；其他消息原样交给下一个钩子。
3. **线程核对**：组件在第一次处理时记录线程编号，之后每次核对；同时要求 `il2cpp_is_vm_thread` 为真、`il2cpp_thread_current` 非空。任一不符就拒绝执行，并在响应中报告。
4. **重入保护**：组件用一个原子标志防止在执行过程中被嵌套的消息泵再次进入；收到命令时若窗口处于模态拖动或缩放（组件记录 `WM_ENTERSIZEMOVE` 与 `WM_EXITSIZEMOVE`，这需要同时安装一个同线程的 `WH_CALLWNDPROC` 钩子，或改为等待下一条消息），则推迟到下一次。
5. **卸载**：
   - 正常：`deskrawl_auto` 发送“卸载”命令，组件释放共享内存映射并清空缓存，随后 `deskrawl_auto` 调用 `UnhookWindowsHookEx`，系统在回调不再执行时卸载模块。
   - `deskrawl_auto` 退出或崩溃：系统在钩子所有者线程结束时自动移除钩子并卸载模块。
   - 组件不创建线程、不注册任何其他回调、不修改游戏状态，所以卸载后游戏回到原状。

### 3.4 IL2CPP 调用

`write_probe entries` 确认以下导出全部存在：

| 用途 | 导出 |
| --- | --- |
| 定位程序集与类 | `il2cpp_domain_get`、`il2cpp_domain_get_assemblies`、`il2cpp_assembly_get_image`、`il2cpp_image_get_name`、`il2cpp_class_from_name` |
| 按 token 解析方法并核对 | `il2cpp_class_get_methods`、`il2cpp_method_get_token`、`il2cpp_method_get_param_count` |
| 读单例 | `il2cpp_class_get_field_from_name`、`il2cpp_field_static_get_value` |
| 调用与结果 | `il2cpp_runtime_invoke`、`il2cpp_object_unbox` |
| 线程 | `il2cpp_thread_attach`、`il2cpp_thread_detach`、`il2cpp_thread_current`、`il2cpp_is_vm_thread` |
| GC 句柄 | `il2cpp_gchandle_new`、`il2cpp_gchandle_free` |

- **解析**：在主线程第一次处理命令时，按适配包给出的声明类型（命名空间与名称）调用 `il2cpp_class_from_name`，遍历方法，取 token 等于适配包记录的那一个，并核对参数个数与静态/实例属性。混淆名会随版本变化，但它们只作为本机生成、按哈希锁定的数据使用，不出现在代码中。
- **调用**：`il2cpp_runtime_invoke(方法, 接收对象或空, 参数数组, &异常)`。
  - 分解：参数数组含一个指向 `int` 品质值的指针，返回装箱的 `int`，用 `il2cpp_object_unbox` 取值；
  - 出售：无参数，返回空；
  - 存入：无参数，返回装箱的 `ValueTuple<int, int>`，拆箱后读两个整数。
- **异常**：`il2cpp_runtime_invoke` 捕获托管异常并经第四个参数返回。游戏代码对空引用抛出的是托管空引用异常（反汇编中所有空检查都调用运行时的抛异常函数），所以接收对象为空不会导致访问违例。原生错误（访问违例）不能捕获，会终止游戏，见第 4.5 节的预防措施。异常文本用异常对象的消息字段生成，只写入响应，不写入游戏日志。
- **线程附加**：主线程本来就附加在 IL2CPP 运行时上，组件不调用 `il2cpp_thread_attach`。组件不创建线程，所以也没有需要附加的其他线程。
- **GC 句柄**：一次命令在一次回调内完成，接收对象与返回值都只在栈上使用，Boehm GC 会扫描主线程栈，不需要 GC 句柄。组件跨回调只缓存类与方法信息指针（运行时元数据，不会被回收），**从不跨回调缓存托管对象指针**；每次都重新读取单例。

### 3.5 与 `deskrawl_auto` 的通信

- **共享内存**：`deskrawl_auto` 创建命名文件映射 `Local\deskrawl_auto.executor.<deskrawl_auto 进程编号>`，安全描述符只允许当前用户访问。注册消息的 `lParam` 携带 `deskrawl_auto` 的进程编号，组件据此打开映射。
- **布局**：固定大小的 `repr(C)` 结构，含魔数、协议版本、请求序号、状态（空闲、已请求、执行中、完成）、命令种类与参数、适配包标识摘要、截止时间；响应部分含状态码、返回值、异常文本（定长 UTF-16）、执行前后的背包摘要、主线程编号与执行耗时。
- **为什么不用命名管道**：组件只能在回调中运行，不能阻塞等待管道 I/O，也不应创建线程；共享内存配合“投递消息 + 轮询状态”最简单，组件一侧没有任何阻塞操作。
- **一问一答**：同一时刻最多一个未完成请求。`deskrawl_auto` 写入请求并递增序号后投递消息，然后轮询状态直到完成或超时（第 4.4 节）。组件只处理序号大于上次处理的请求，重复投递的消息不会重复执行。

## 4. 问题三：安全设计

### 4.1 命令白名单

| 命令 | 参数 | 游戏调用 |
| --- | --- | --- |
| `Probe` | 无 | 不调用游戏方法：返回组件版本、主线程核对、三个方法的解析与核对结果 |
| `SalvageAll { rarity }` | `rarity` ∈ 分解面板的四个品质值 | 分解方法 |
| `SellAll` | 无 | 出售方法，接收对象 `MerchantUI` 单例 |
| `DepositAll` | 无 | 存入方法，接收对象 `Storage` 单例 |
| `Unload` | 无 | 不调用游戏方法：释放映射、清空缓存 |

- 协议中**没有方法名、token、地址或任意参数**。方法身份只来自组件启用时（`Arm`，见 4.3）由适配包传入、并在进程内逐项核对过的三个条目；之后命令只能按种类引用它们。
- `rarity` 由 `deskrawl_auto` 用枚举目录把常量名解析为数值，组件再核对它在适配包记录的四个按钮值之内。

### 4.2 威胁模型

- 防的是**程序错误与版本错配**：错误的地址、错误的方法、错误的参数、错误的时机。同一用户的其他程序本来就能对游戏做任何事，执行器不试图防御它们，但共享内存只对当前用户开放，组件只接受白名单命令。
- 组件中不包含任何开关或调试入口；源码与发布构建的行为完全相同。

### 4.3 版本锁定（GAP）

`data/actions.json`（`gap-spec.md` 第 8 节已预留，本预研给出结构草案）：

```text
{
  "schema": 1,
  "executor": [
    { "key": "salvage_all_by_rarity" | "merchant_sell_all" | "storage_deposit_all",
      "class": { "image": "Assembly-CSharp.dll", "namespace": String, "name": String },
      "method": { "token": u32, "static": bool, "params": [类型全名], "returns": 类型全名 },
      "rva": u32,
      "code_sha256_16": String,         // 入口代码摘要（write_probe entries 的算法）
      "receiver": null | { "class": …, "static_field": String },
      "args": [u32]                     // 只用于分解：四个按钮的品质值
    }
  ]
}
```

- **生成**：`deskrawl-adapt generate` 用 `write_probe entries` 的结构规则（届时移入 `deskrawl-game` 库）从用户本机文件生成；任一规则的候选不是恰好一个，就不生成 `actions.json`，执行器不可用（只读与锁定功能不受影响）。签名包中的 `actions.json` 按 `gap-spec.md` 第 6 节同样校验。
- **启用前的核对**（任一失败即禁用，原因写入状态与回执，没有降级）：
  1. 适配包第 6 节第 1–7 步全部通过，`game.files` 中的 `GameAssembly.dll` 哈希与本机文件一致；
  2. 游戏进程中加载的 `GameAssembly.dll` 路径、大小与修改时间与被哈希的文件一致；
  3. `Arm` 命令把三个条目交给组件；组件在主线程用类名与 token 解析方法，核对静态/实例属性、参数个数与类型名、返回类型名；
  4. 组件核对方法信息中的代码指针等于模块基址加 `rva`，并计算该地址处代码的摘要，与 `code_sha256_16` 一致；
  5. 接收对象的静态字段存在且类型为声明类型自身。
- 游戏更新后，第 1 步的哈希就会不符，执行器在调用任何方法之前就被禁用；即使有人手工改了适配包，第 3、4 步也会因 token、签名或代码不符而拒绝。

### 4.4 前置条件与超时

每个命令执行前，`deskrawl_auto` 用只读连接检查一遍，组件在主线程调用前再检查一遍（两次检查之间可能有帧更新）：

| 检查 | `deskrawl_auto`（外部只读） | 组件（主线程） |
| --- | --- | --- |
| 自动执行开关与在线角色开关（4.6） | 是 | — |
| 游戏状态为游玩中、区域为城镇、不在一局中、完成界面未显示 | 是 | 是（读同一组托管字段） |
| 存档系统“忙”标志为假 | 是 | **是**（分解、存入自己不检查） |
| 接收对象非空且原生对象存活 | 是 | 是 |
| 背包摘要与计划时一致 | 是 | 是（组件计算同算法的摘要并返回） |
| 托管锁定的物品仍锁定 | 是 | — |

- **超时**：
  - 投递后 2 秒内状态未从“已请求”变为“执行中”：可能是窗口线程没有处理消息（游戏卡住、最小化后暂停泵消息等）。`deskrawl_auto` 把请求改回“已撤销”，组件看到撤销状态就不执行；结果为 `not_started`。
  - 进入“执行中”后 10 秒内未完成：批量方法是同步的，正常只需几毫秒。超时只能说明游戏卡住或崩溃，执行器不能也不应打断主线程。结果记为 `unknown`，托管停止，回执要求用户检查游戏。
- **频率**：每轮最多一次批量调用；两次调用之间至少间隔一个完整的托管轮次，与人工点击的节奏相当。

### 4.5 防止原生崩溃

- 只在第 4.3 节核对全部通过后调用；
- 接收对象为空时不调用（即使调用，也只会得到托管异常）；
- 组件自己的代码不解引用任何游戏对象的字段，只通过 IL2CPP 导出访问；
- 回调中的 Rust 代码用 `catch_unwind` 包住，任何 panic 都转为“组件内部错误”响应，不跨越 FFI 边界展开；工作区发布配置的 `panic = "abort"` 对这个 cdylib 改为 `unwind`，只在组件 crate 中设置，并在架构文档登记。

### 4.6 开关与模式

- `settings.writes.allow_online`（M7，默认 `false`）：在线角色是否允许任何写入，包括执行器。
- `settings.managed.auto_execute`（新增，默认 `false`）：是否由执行器自动执行批量动作。打开时显示风险说明并二次确认，说明包括：会把组件加载进游戏进程；游戏服务条款与账号风险由用户自行承担（D-022）；崩溃时未保存的进度会丢失。
- 两个开关都是公开、可见的普通设置。关闭 `auto_execute` 时托管模式保持 M8 的人工步骤。
- 模式：
  - `dry_run`：完整计划与前置检查，组件只执行 `Probe`，不调用游戏方法；
  - `test`：只用于存入，且只在背包恰好有一件未锁定物品、其余全部锁定或为空时允许，执行一次后读回；用于首次验证组件与适配包。分解与出售不可逆，不提供 `test`；
  - `apply`：完整流程。同一数据目录第一次 `apply` 只允许存入，成功后才允许分解与出售。

### 4.7 中途退出

| 情况 | 处理 |
| --- | --- |
| 游戏在命令前退出 | 投递失败或超时，结果 `not_started` |
| 游戏在命令执行中退出 | 结果 `unknown`；托管停止；下次连接时读回背包，回执补记实际状态 |
| `deskrawl_auto` 在命令前退出 | 钩子随线程结束被系统移除，组件被卸载，不执行任何操作 |
| `deskrawl_auto` 在命令执行中退出 | 组件完成当前调用（无法也不应中断），写入响应后不再处理新请求；钩子随后被系统移除。下次启动时托管状态恢复为 `Paused`（`managed-spec.md` 第 2 节），读回背包后补记回执 |
| 组件报告异常 | 结果 `failed`，附异常文本；托管停止 |

### 4.8 卸载策略

- 托管模式停止、暂停超过 1 分钟、`auto_execute` 被关闭、游戏版本或适配包变化、任一 `failed`/`unknown` 结果：都立即发送 `Unload` 并移除钩子。
- 组件只在托管运行且 `auto_execute` 打开时加载，不随 `deskrawl_auto` 启动常驻。
- 不向游戏目录写入任何文件，不修改注册表或 PlayerPrefs。

## 5. 问题四：接入状态机、回执与测试

### 5.1 状态机

M8 的提交点之后是 `AwaitingUser`（等待用户按按钮）。启用自动执行时，提交点之后改为新的 `ExecutingBulk` 状态：

| 状态 | 含义 | 可转换到 |
| --- | --- | --- |
| `ExecutingBulk` | 前置检查后调用一次 `ManagedBackend::perform` | `Verifying`（`ok`）、`Paused`（`not_started`，可重试）、`Stopped`（`failed`、`unknown`） |

- 是否进入 `ExecutingBulk` 由 `auto_execute`、`allow_online`（在线角色）与执行器是否可用共同决定；任一不满足时走原来的 `AwaitingUser`，界面显示原因。
- 提交点之前的锁定与回滚不变。`ExecutingBulk` 之后与人工步骤一样不可逆，只能停止。
- `Verifying` 沿用 M8 的核验：托管锁定的物品必须全部仍在原位且仍锁定，否则 `Critical`。另外对照执行器的返回值：分解件数、存入件数应等于读回中消失的格子数；不等时记为警告（例如玩家同时操作），不改变结论。
- 后端扩展（M8 预研第 5.6 节已预留）：

  ```text
  trait ManagedBackend {
      …
      fn executor_status(&mut self) -> ExecutorStatus;              // 可用、不可用（原因）
      fn perform(&mut self, request: &BulkRequest) -> Result<BulkResult, ManagedError>;
  }
  BulkRequest { round_id, action: BulkAction, rarity: Option<String>, mode, expected_signature }
  BulkResult  { outcome: ok | not_started | failed | unknown, returned: Option<(i32, i32)>,
                before_signature, after_signature, exception: Option<String>, receipt: String }
  ```

### 5.2 回执

每次 `perform` 写一份 `ExecReceipt`，与 M7 的 `WriteReceipt` 同目录、同约定（不含地址与偏移，uid 只有摘要）：

```text
ExecReceipt {
  schema: 1, id, round_id, mode: "dry_run" | "test" | "apply",
  action: { kind: "salvage_all" | "sell_all" | "deposit_all", rarity: Option<String> },
  game: { pid, build, adapter_id, character_mode },
  executor: { component_version, arm_checks: [{ check, ok, detail }] },
  preconditions: [{ check, ok, detail }],
  backup: Option<{ id, path, files }>,              // 每个 apply 前备份存档目录（D-016）
  before: { signature, locked_kept: u32, expected_affected: u32 },
  call: { started_at, finished_at, main_thread: bool, returned: Option<…>, exception: Option<String> },
  after: { signature, processed: u32, kept_missing: Vec<ItemRef> },
  persistence: "pending" | "saved" | "unknown",
  outcome: "ok" | "no_op" | "not_started" | "failed" | "unknown",
}
```

轮次回执 `managed-<轮 id>.json` 增加对应的 `ExecReceipt` 编号。

### 5.3 测试策略

- **只靠模拟即可验证**：
  - 协议：请求与响应的编码、版本与魔数、序号去重、撤销、超时（纯函数，用内存中的结构模拟共享内存）；
  - 白名单：任何未知命令、越界品质、未 `Arm` 时的命令都被拒绝；
  - `actions.json`：结构校验、篡改与不一致（token、签名、RVA、摘要逐项）都被拒绝；
  - 组件逻辑：把 IL2CPP 导出抽象为 trait，用假运行时覆盖解析失败、签名不符、接收对象为空、托管异常、线程不符、重入；
  - 状态机：模拟后端实现 `perform`，按第 2.2 节的规则建模三个批量方法（跳过锁定、受保护、开关范围、战斗自动化、仓库容量），并对“每一步 × 每类失败”（`not_started`、`failed`、`unknown`、返回值不符、核验发现锁定物品丢失）运行，断言状态机进入正确状态、回执与模拟游戏一致。
- **必须实机**（维护者的在线角色，在城镇中；D-021、D-022 允许；每次 `apply` 前完整备份存档目录）：
  1. 主线程假设：`Probe` 报告钩子回调线程、游戏窗口线程与 IL2CPP 主线程一致；
  2. 安装与卸载：加载、`Probe`、`Unload`、移除钩子后模块从进程中消失，游戏继续正常运行；
  3. `test` 存入：背包只留一件未锁定的物品，执行后读回该物品在仓库、其余不变；
  4. `apply` 存入一轮、分解一轮（选择最低品质）、出售一轮（先读开关并确认范围），每轮核验锁定物品全部保留，并观察到待保存标记由游戏置位后被保存清零；
  5. 失败路径：执行中关闭 `deskrawl_auto`；游戏在城镇外时的拒绝；“忙”标志为真时的拒绝（等待一次自动保存）。

## 6. 问题五：分阶段计划

每个阶段都必须通过 `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo build --release --workspace` 与 `cargo deny check licenses bans sources`。

| 阶段 | 内容 | 新依赖 | 验收 |
| --- | --- | --- | --- |
| M8c-1 | `deskrawl-exec-proto`（lib）：命令、响应、状态、共享内存布局、`actions.json` 模型与校验；纯计算，无 `unsafe`。`gap-spec.md` 补 `actions.json`，`architecture.md` 登记新 crate | 无 | 协议与篡改测试 |
| M8c-2 | `deskrawl-executor`（cdylib）：钩子回调、共享内存、`Arm`/`Probe`/`Unload`、IL2CPP 解析与调用；`unsafe` 只在 `sys.rs`；IL2CPP 访问经 trait，便于假运行时测试 | `windows-sys` | 假运行时测试全部通过；实机只做 `Probe` 与安装卸载（第 5.3 节第 1、2 项） |
| M8c-3 | `deskrawl-game`：把 `write_probe entries` 的识别规则移入库，生成 `actions.json`；单例与开关读取进入只读状态接口。`deskrawl-adapt generate` 输出 `actions.json` | 无 | 本机生成通过；`entries` 规则的单元测试使用虚构的反汇编片段 |
| M8c-4 | `deskrawl-app`：钩子安装与移除、共享内存客户端、启用前核对、`ExecReceipt`、`perform` 的真实实现；`deskrawl-store` 新增回执类型 | 无 | 接口集成测试（假执行器）；实机 `test` 存入（第 5.3 节第 3 项） |
| M8c-5 | `deskrawl-managed`：`ExecutingBulk` 状态、`auto_execute` 设置、模拟 `perform` 与穷举失败注入 | 无 | 第 5.3 节模拟测试全部通过 |
| M8c-6 | `deskrawl-http` 与前端：设置开关、风险说明、执行器状态与回执展示（与正在修改前端的工作协调） | 无 | 接口与前端测试；实机完整三轮（第 5.3 节第 4、5 项） |

- 依赖方向：`deskrawl-exec-proto` 只依赖 `serde`；`deskrawl-executor` 依赖 proto 与 `windows-sys`，不依赖其他内部 crate；`deskrawl-app` 依赖 proto 并负责安装。
- `deskrawl-executor` 的 crate 级 lint 与 `deskrawl-game` 相同（`unsafe_code = "deny"`，只在 `sys.rs` 放开，`undocumented_unsafe_blocks = "deny"`）。
- 发布包附带组件 DLL，纳入 `SHA256SUMS` 与签名；`deskrawl_auto` 加载前核对其哈希等于随包清单。

## 7. 风险与待定事项

- **主线程假设**：窗口线程 = IL2CPP 主线程未在实机验证（第 0 节）。若不成立，(A) 不可用，改为 (A) 仅作加载、在主线程第一次执行时用 (C) 安装 PlayerLoop 回调；这会增加第 3.2 节表中 (C) 的风险，需要重新评估。
- **消息泵时机**：回调运行在 `PeekMessage` 中。若游戏在托管代码中调用了会泵消息的原生函数（模态对话框、Steam 覆盖层等），回调可能在托管调用中途被嵌套调用。组件的重入标志只能防自身重入；第 2 阶段要在实机上记录回调时的调用栈来源（只记录模块与是否在托管帧中），确认只在顶层消息循环中执行命令，否则改为只在顶层循环中处理（例如在 `WM_ENTERSIZEMOVE` 等模态期间一律推迟）。
- **出售范围**：出售按游戏面板上的开关筛选，规则锁定只能保护物品，不能扩大或缩小开关范围。计划必须按开关值计算“将被出售”的物品并展示；开关被用户在游戏中改动后，下一轮重新读取。
- **拖拽中的物品**：需要一个可靠的托管信号判断界面是否持有临时堆叠（第 2.5 节）。找到之前，执行器只在游戏窗口不在前台时执行，或要求用户确认。
- **在线校验与节奏**：调用的是游戏自己的方法，经济日志与人工操作一致；但无人值守、长期运行的节奏能否被服务器识别，客户端无法判断。限额（每轮一次、轮间最小间隔、`max_cycles`、`time_budget_minutes`）应保守设置。
- **崩溃**：原生崩溃会丢失未保存进度，在线角色的本局掉落可能无法提交。执行只在城镇、不在一局中进行，可以降低损失。
- **服务条款**：维护者已在 D-022 中确认了解并自行承担。界面中的风险说明应原样转述这一点。
- **检测**：组件以普通模块形式出现在游戏进程中。场景中没有 ACTk 的 `InjectionDetector`（M7 预研第 3.5 节），服务器端的判断方式未知。

### 7.1 待维护者事项

- **P-011**：确认采用机制 (A)（系统加载的消息钩子），而不是 (B) 远程线程或 (E) 代理 DLL。(A) 不需要额外的进程权限、不改游戏文件，但组件会在钩子存在期间出现在游戏的模块列表中。
- **P-012**：确认执行器只在游戏窗口不在前台、或用户在界面中确认“没有在拖拽物品”时执行（直到找到可读的拖拽状态信号）。
- **P-013**：确认第一次实机 `apply` 的顺序为：存入（可逆，从仓库取回即可）→ 最低品质分解 → 出售（只开一个品质开关）；每一步之前完整备份存档目录。

## 8. 参考资料

只参考了公开文档，所有代码均为独立编写：

- Microsoft Learn：`SetWindowsHookExW`、`UnhookWindowsHookEx`、`CallNextHookEx`、`GetMsgProc`（`WH_GETMESSAGE`）、`CallWndProc`、`RegisterWindowMessageW`、`PostMessageW`、`GetWindowThreadProcessId`、UIPI、`CreateFileMappingW` 与 `MapViewOfFile`、`CreateRemoteThread`、`QueueUserAPC`、DLL 搜索顺序与 `DllMain` 的加载器锁限制。
- Unity 官方文档：`PlayerLoop`（`GetCurrentPlayerLoop`、`SetPlayerLoop`、`PlayerLoopSystem`）、脚本 API 的线程限制、`GameObject.activeInHierarchy`、`UI.Toggle`、增量垃圾回收。
- IL2CPP 公开 API 说明：`il2cpp_runtime_invoke` 的异常参数、`il2cpp_thread_attach`、`il2cpp_is_vm_thread`、GC 句柄、`il2cpp_class_from_name` 与方法遍历。
- Rust 参考：`std::panic::catch_unwind` 与 FFI 边界上的展开。
- `iced-x86` crate 文档。
- 本仓库 `docs/managed-spike.md`、`docs/write-spike.md`、`docs/gap-spec.md`、`docs/core-spec.md` 与 `deskrawl-managed` 的现有实现。
