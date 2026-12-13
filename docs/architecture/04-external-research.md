# 04 外部调研

调研目的：不预设模式，看同类项目在**相同问题**上怎么做、付出了什么代价，从而判断哪些做法适合 YesChoy 这种体量的项目（一位主要维护者加自动化代理，13 个工具，每月新增 0 到 2 个）。

标注规则：「已核实」表示链接打开过，或者在源码树里确认过路径；「报告」表示内容来自调研子代理的汇总，链接可以打开，但具体细节没有逐条复核。

## 4.1 同类项目

### cc-switch（YesChoy 的上游）

- 来源：<https://github.com/farion1231/cc-switch>（已核实，最新 release 是 v4.0.52）。
- **4.x 的做法**（已核实源码树中的路径）：
  - `src-tauri/src/live/floor.rs`：以数据声明「哪些键归我们」，即所有权声明。
  - `src-tauri/src/live/project/{claude,codex,gemini,grok,agy}.rs`：纯投影函数，把内部状态投影成各工具的配置。
  - `src-tauri/src/live/patch/{json,toml,dotenv}.rs`：按文件格式打补丁。
  - `src-tauri/src/live/engine.rs`：先生成计划，再暂存、提交。
  - `src-tauri/src/mode/operation.rs`：意图日志，支持崩溃后继续向前完成。
  - `src-tauri/src/live/residue.rs`：冻结的旧格式残留清单。
- **报告补充。** 工具类型是封闭枚举 `AppType`，用 `const fn spec() -> AppSpec` 取描述，代码规范明确「不要写 `_ =>`」。前端有 golden JSON 一致性测试。
- **动机。** 用户配置被覆盖、丢失。
  - [#6902](https://github.com/farion1231/cc-switch/issues/6902)（已核实）：部分应用 Claude 配置时，即使关闭了接管，也会破坏性地覆盖 `~/.claude/settings.json`。
  - [#2871](https://github.com/farion1231/cc-switch/issues/2871)（已核实）：用户被迫写 PostToolUse 钩子，自动恢复 `settings.json` 里的 statusLine、permissions、hooks 字段。
- **代价。** 报告称 4.x 是一次约 14 万行的大改写。
- **对 YesChoy 的启示。**
  - 取：①封闭枚举加常量描述表；②所有权用数据声明，让还原规则和适配器放在一起；③golden 一致性测试。
  - 不取：整体重写。YesChoy 已经有 `FileTransaction`、三方合并和加密日志，cc-switch 改写要解决的核心问题，YesChoy 已经用另一种方式解决了。
  - 另外要注意：vendored 的 `proxy/` 自 `06082e18`（2026-09-15）以来没有同步过。

### claude-code-router 与 llms

- 来源：<https://github.com/musistudio/claude-code-router>。
- **做法。** 用户可以组合的 transformer 链和注册表，支持运行时加载自定义 transformer。
- **踩过的坑**（已核实标题）：
  - [#1397](https://github.com/musistudio/claude-code-router/issues/1397)：流式 reasoning transformer 破坏了 tool-call 参数的增量。
  - [#1131](https://github.com/musistudio/claude-code-router/issues/1131)：自定义 transformer 加载失败时没有任何提示。
  - [#1852](https://github.com/musistudio/claude-code-router/issues/1852)：虚拟模型加流式客户端加 Anthropic 协议的组合，返回空响应，但用量照样计费。
- **启示。** 不做用户可组合的协议转换，也不做运行时插件。组合的数量会爆炸，失败会变成静默的，而且会直接造成计费损失。YesChoy 的「不重发」原则说明计费正确性优先级最高。

### clash-verge-rev

- 来源：<https://github.com/clash-verge-rev/clash-verge-rev>。
- **做法**（报告）：配置渲染是纯函数；权威字段最后才写入，强制覆盖。
- **踩过的坑。** [#7831](https://github.com/clash-verge-rev/clash-verge-rev/issues/7831)（已核实标题）：通过扩展覆写和扩展脚本，配置不了顶层的 TUN 设置。用户不知道自己的修改被丢弃了。
- **启示。** 「我们拥有哪些键」要显式声明，并且能报告出来，比如还原时告诉用户哪些键因为被用户改过而保留了。这和 cc-switch 的 floor 是同一个思路。

### LiteLLM

- 来源：<https://github.com/BerriAI/litellm>。描述文件 [`litellm/llms/openai_like/providers.json`](https://github.com/BerriAI/litellm/blob/main/litellm/llms/openai_like/providers.json) 已核实存在。
- **做法。** 两层：OpenAI 兼容的厂商只写 JSON 描述，特殊厂商写代码类，代码优先。
- **代价**（报告）：`utils.py` 巨大，基类有 36 个钩子。
- **启示。** YesChoy 的 `provider_presets` 已经是第一层。工具适配器不适合纯 JSON 化，见 05 的候选 E。基类不要长成 36 个钩子。

### new-api

- 来源：<https://github.com/QuantumNous/new-api>（已核实）。
- **做法**（报告）：每个渠道实现一个 16 个方法的 `Adaptor` 接口，结果大量方法只是空桩。
- **启示。** trait 只放所有实现都需要的少数方法，可选能力用数据字段或独立的小 trait 表达。这是 06 里适配器 trait 只有 3 个必需方法的直接依据。

### chezmoi

- 来源：<https://www.chezmoi.io/reference/concepts/>（已核实）。
- **做法。** 区分三种状态：目标状态、上次写入的状态、实际状态，用哈希比较。预览（dry-run）和真正应用走的是同一条代码路径。
- **启示。** YesChoy 的三方合并（原始值、我们写的值、当前值）是同一个模型，说明方向正确。可以借鉴「预览就是不提交的应用」：接入计划在提交前可以被完整地描述出来，也可以被测试。

## 4.2 Rust 与 Tauri 工程实践

| 来源 | 要点 | 对 YesChoy 的结论 |
|---|---|---|
| [GitButler](https://github.com/gitbutlerapp/gitbutler)（已核实仓库；结构细节为报告） | 约 63 个 crate，`but-api` 统一 API 层，`tauri` 是可选 feature，用 schemars 生成 TS 类型 | 团队大、代码量大才值得拆这么细。可以借鉴「核心不依赖 Tauri」，但 YesChoy 只有 27/90 个 Rust 文件碰到 tauri，现在拆 crate 收益有限 |
| [Spacedrive](https://github.com/spacedriveapp/spacedrive)（已核实仓库；细节为报告） | core 不依赖 tauri；v2 重写的教训是：过早的通用抽象很昂贵 | 不做通用框架 |
| [Yaak](https://github.com/mountain-loop/yaak)（已核实仓库；细节为报告） | 分成 `crates/` 和 `crates-tauri/`，用 ts-rs 生成类型 | 等将来真要拆 crate 时可以参考这个布局 |
| matklad：[ARCHITECTURE.md](https://matklad.github.io/2021/02/06/ARCHITECTURE.md.html)（已核实） | 根目录放一份简短的架构说明，写清代码地图和不变量，只写不常变的内容 | P0 加一份根目录 `ARCHITECTURE.md`，指向本目录 |
| matklad：[Large Rust Workspaces](https://matklad.github.io/2021/08/22/large-rust-workspaces.html)（已核实） | 只有依赖图宽、需要强制边界时才拆 crate；扁平布局；crate 之间少用 feature | 支持「单 crate + 测试守边界」，只把真正独立的 vendored 代码拆出去 |
| [rust-analyzer 架构文档](https://rust-analyzer.github.io/book/contributing/architecture.html)（已核实） | 每个层写明不变量，例如「这一层不做 I/O」 | 06 的每个模块都写明不变量和禁止的依赖 |
| 分派方式（报告） | 优先用 `enum` 加 `const` 描述表；`inventory`、`linkme` 这类链接期注册不透明，也不利于离线构建 | 用封闭枚举，不用链接期注册 |
| [tauri-specta](https://github.com/specta-rs/tauri-specta)（已核实仓库；版本状态为报告：仍是 rc） | 能自动生成命令的类型 | 暂不采用；rc 版本和 `=` 锁版本的策略冲突 |
| [ts-rs](https://github.com/Aleph-Alpha/ts-rs)（已核实仓库） | 从 Rust 类型生成 TS 类型 | 可选的后续步骤，只生成类型，运行时解码器保留（见 ADR-0004） |
| Unix 原子写（通用知识） | rename 之后要 fsync 父目录才能保证持久化 | D8 |
| [bulletproof-react](https://github.com/alan2207/bulletproof-react)（已核实仓库） | 按功能分文件夹，禁止跨功能 import，单向依赖 | 部分采纳：保留现有的领域文件夹，加 `src/ipc/`，不全面改名。不采用 FSD 那样的分层命名 |
| 状态管理（报告） | 状态机复杂度不高时，`useReducer` 就够了 | KaifanApp 用 `useReducer`，不引入 XState 或 Redux |
| [MADR](https://adr.github.io/madr/)（已核实） | 轻量 ADR 模板 | 用于 `adr/` |
| cargo-deny、dependency-cruiser、扩充 CODEOWNERS | 治理工具 | 暂缓：先用一个约 100 行的导入扫描测试守边界，等确有需要再上工具 |

## 4.3 调研结论汇总

1. **同类项目在 YesChoy 的核心风险点上，都收敛到了同样的做法：**
   - 所有权用数据声明。
   - 投影和写入使用纯函数。
   - 提交前有显式计划。
   - 工具集合是封闭的。

   YesChoy 已经做对了一半：事务写入和三方合并。缺的是另一半：工具描述表和规则下沉。
2. **反面教训同样一致：**
   - 可组合的插件和 transformer 链会让组合爆炸、失败静默。
   - 胖接口（16 个方法、36 个钩子）会退化成空桩和巨型基类。
   - 整体重写代价极高。
3. **工程层面：** 对一个 7.6 万行、主要由一人维护的项目，单 crate 加明确的模块边界加守护测试，是维护成本最低的组合。只有完全独立、而且需要强制隔离的代码（vendored proxy）值得单独成为一个 crate。
