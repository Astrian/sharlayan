# Sharlayan — Agent & Developer Guide

本文件面向 AI 编程代理与项目开发者，提供仓库结构、核心技术实现摘要、构建校验命令与不可违背的安全/合规红线。

---

## 1. 维护者权威文档与任务入口（优先访问）

> **重要约定**：当你确认当前协作对象为 **Sharlayan 项目维护者（Maintainer）**，且当前环境已接入 **Confluence** 与 **Trello** 工具/插件时，**应优先直接访问以下 Confluence 空间与 Trello 看板**，以获取完整、最新的架构规范、协议细节、交互约定、排障手册与实时任务进度（仓库内已不再保留 `docs/` 目录）。

### Confluence（详细开发文档与审核归档）

空间：`sharlayan.atlassian.net` → **Software development (`SD`)**

- **总目录（Sharlayan 开发文档）**：https://sharlayan.atlassian.net/wiki/spaces/SD/pages/327682/Sharlayan
  - **架构设计 (`ARCHITECTURE`)**：https://sharlayan.atlassian.net/wiki/spaces/SD/pages/393218/ARCHITECTURE
  - **国服 V3 协议与认证规范 (`PROTOCOL_CN_V3`)**：https://sharlayan.atlassian.net/wiki/spaces/SD/pages/425985/V3+PROTOCOL_CN_V3
  - **掌机界面与交互规范 (`UI_CONVENTIONS`)**：https://sharlayan.atlassian.net/wiki/spaces/SD/pages/98332/UI_CONVENTIONS
  - **开发、构建与真机排障手册 (`DEVELOPMENT`)**：https://sharlayan.atlassian.net/wiki/spaces/SD/pages/65654/DEVELOPMENT
  - **发版与自更新分发 (`RELEASE_PIPELINE`)**：https://sharlayan.atlassian.net/wiki/spaces/SD/pages/589826/RELEASE_PIPELINE
  - **分支模型与 CI 门禁 (`BRANCHING`)**：https://sharlayan.atlassian.net/wiki/spaces/SD/pages/557061/BRANCHING
  - **待办与演进路线归档 (`ON_HOLD_ISSUES`)**：https://sharlayan.atlassian.net/wiki/spaces/SD/pages/98350/ON_HOLD_ISSUES
  - **代码审核报告 (`2026-12-11`)**：https://sharlayan.atlassian.net/wiki/spaces/SD/pages/98368/2026-12-11

### Trello（实时任务追踪与看板排期）

- **Sharlayan 私密看板**：https://trello.com/b/vciKOtyt/sharlayan

*(若当前环境无维护者权限或未连接上述工具，则以本文件与源码注释作为本地技术基准。)*

---

## 2. 仓库目录结构

```text
sharlayan/
├── crates/
│   ├── sharlayan-core/       # 跨区服抽象 Trait、配置与私密会话管理、存储介质探测、补丁引擎、Proton/Runtime 托管
│   ├── sharlayan-cn/         # 国服盛趣 V3 实现（区服路由、扫码与 CAS 认证、COM 桥接、ver2.dat + XDelta3 流式更新器）
│   ├── sharlayan-lan-auth/   # 按需启停的局域网端到端加密手机辅助输入 HTTP 服务（LAN Companion Auth v2）
│   └── sharlayan-app/        # 掌机原生 GUI（iced）、守护进程、手柄导航与 Fail-Closed 自更新
├── compat/
│   ├── build-auth-typelib.py # 从本机官方 SdoLoginComServer.exe 只读派生参数方向修复版 .tlb
│   └── SdoComBridge.cs       # 运行于 Proton 前缀内的极简官方登录/COM 桥接辅助源码
├── web/                      # 手机端局域网辅助登录前端工作区 (pnpm workspace)
│   ├── packages/lan-client/  # @sharlayan/lan-client 纯 TS 双向密钥协商、AEAD 加密与会话状态包
│   └── lan-auth/             # Web Components + WebJSX + UnoCSS 移动端多阶段登录 UI 壳（见 web/lan-auth/readme.md）
├── packaging/                # AppImage 打包脚本与字体/文档封装（自动打包 Sharlayan UI Sans，Allo + Noto Sans SC 合成）
├── AGENTS.md                 # 本文件（开发者与 Agent 入口）
├── README.md                 # 面向玩家的精简项目介绍
├── THIRD_PARTY_NOTICES.md    # 第三方字体、图标与开源依赖许可声明
└── UNLICENSE                 # 原创源码 Unlicense 协议原文（禁止修改）
```

---

## 3. 核心技术实现摘要

### 3.1 「不干涉主义」与客户端完整性边界
- **零进程注入、零非官方修改**：不包含任何插件系统（无 Dalamud / 卫月加载器），不注入游戏进程、不覆盖劫持 `sdologinentry64.dll`；客户端 `game/`（含 `ffxiv_dx11.exe` 与 `sqpack` `.dat`/`.index`）仅严格依据盛趣官方清单与签名差分包更新为官方原版内容（`OriginMD5 -> ResultMD5` 双校验 + `VCD_ADLER32` + 同盘原子替换），绝不写入未经官方清单校验的字节。
- **国服 COM 认证交接**：通过独立 Proton 前缀内的标准进程外 COM 接口与独立派生兼容类型库（`.tlb`）完成凭据交接；宿主在启动前校验 `SdoComBridge.exe`（i386 PE32 + 非空 `.NET CLR` 目录），交接文件严格 `0600` 权限、读取后立即全零覆写并 `unlink`，桥接空闲 `60s` 自动退出。

### 3.2 掌机原生 GUI 与手柄交互
- **逻辑画布与自适应缩放**：围绕 `960 × 540` 逻辑画布构建，内置自适应视口缩放（精确抵消 Steam `gamescope` `160×100mm` 物理 EDID 倍率，自适应 `720p`、`800p`、`1080p` 与桌面分数缩放；`16:10` 屏幕自动对称居中 Bento 区域并将壁纸 cover-crop 锚定至右下角）。
- **独立 Mica 云母材质引擎**（`ui/mica.rs`）：支持官方主题壁纸切换与视口尺寸变更后台异步重烘焙，避免阻塞 UI 主线程。
- **DMI 识别与模块化交互**：自动识别掌机 DMI（Steam Deck / Xbox 双套 Kenney 按键提示）；主界面采用三栏 Bento 布局（活动轮播、快捷链接、右摇杆可滚动公告流、八态 `Progress bento`）、类 Surge 四大区全服矩阵、四分类双栏偏好设置（含 5 键随机防误触重装确认与可滚动「致谢」弹窗）及 `174 × 60` 窄体悬浮底栏（左下角 900ms 长按防误触退出）。
- **字体渲染约束**：`iced 0.13` / `swash 0.1` 不支持 `CFF2` 可变字体，且 `cosmic-text 0.12.1` 要求字重精确匹配。AppImage 优先内置 `fonts/SharlayanUISans/{Regular,Bold}.ttf`（Allo 拉丁 + Noto Sans SC 中文静态 `glyf` 合成，400 / 700，由 `packaging/build-ui-font.py` 生成），仅在旧目录存在时回落到 `fonts/NotoSansSC/{Regular,Bold}.ttf`。引导页标题与标语使用仓库内静态 `glyf` 子集（`NotoSerifSC-Bold-Subset.ttf` 与由 Noto Sans SC 经 14° 斜切生成的 `SharlayanSans-Italic-Subset.ttf`），由 `crates/sharlayan-app/tests/font_subsets.rs` 断言覆盖；再生成命令见 Confluence `DEVELOPMENT` §2.1。

### 3.3 局域网手机网页辅助登录（LAN Companion Auth v2）
- 按需在指定内网 IP 随机高端口启动临时 HTTP 服务，带一次性 `pair_token`、光学服务端公钥固定（`#spk`）与前端静态产物 SHA-256 锚定（`#bh` Fail-Closed + SRI + `sha256sums.txt` 启动校验）。
- 手机浏览器与掌机完成双向 `X25519` 密钥协商并核对 4 位安全确认码（SAS）后，在带防重放保护的 `ChaCha20-Poly1305` 加密通道内依次支持**叨鱼一键推送确认**、**静态密码**与**6 位字母数字动态码**；认证完成或 `180s` 超时即刻销毁监听端口。
- **安全边界**：防御局域网被动窃听并通过 SAS 拦截密钥协商中间人；因首屏 HTML 经局域网明文 HTTP 分发，不可信公共 Wi-Fi 下的主动中间人仍可能篡改引导页或抢跑 `pair_token` 造成 `409` 拒绝服务，公共开放网络下优先使用官方叨鱼 App 扫码登录。

### 3.4 介质感知更新与资产校验引擎
- **协议对接**：原生对接国服盛趣 V3 `NewVersionCenter`（`ver2.dat` + `XDelta3` 差分合并 + `MD5` 校验），预留国际服 `ZiPatch` 扩展接口。
- **介质自动探测**：解析 `/proc/mounts`（含空格转义）与 `/sys/class/block`（穿透 LUKS `dm-*`，区分外置 MicroSD / USB 闪存与内置 NVMe / eMMC）。
- **合并方案（`AssetMergePreference`）**：
  - **注重质量（`Better`，默认）**：流式「一读三算」+ `>= 16 MiB` 三路并行 MD5 流水线 + `.sharlayan.tmp` 同盘原子替换；在半双工 MicroSD 上自动启用**单向内置 SSD 暂存中转**（阶段 A：SD 纯顺序读 → NVMe 合并 + 双 MD5 落盘 `*.merged`；阶段 B：NVMe 纯顺序回写 SD `.sharlayan.tmp` + `fsync` + 同盘原子 `rename` 并清理暂存，消除读写抢占；NVMe 剩余 `< 单文件体积 + 2 GiB` 时自动无感回退）。
  - **注重速度 / 注重效率（`Faster`）**：`< 16 MiB` 小文件强制走 `Better`；大文件单遍试探性原地合并（含尾部追加豁免、`O(1)` 离散度早停、Undo Journal 先落盘与启动恢复铁律：先回滚 `.sharlayan-journal.tmp` → 再对账 `game/.sharlayan-step-tx.json`）。
- **资产校验**：支持 2 秒快速元数据校验（`(dev, ino, size, mtime, ctime)` + 同句柄 `fstat` 一致性指纹）与两阶段修复（Phase 1 优先回溯 `VerifyIndex` 近期原地修改记录，Phase 2 全量多核深度校验）。

---

## 4. 常用开发与验证命令

```bash
# Rust 静态检查与全量测试
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace

# Web 局域网辅助登录前端测试
cd web && pnpm test

# 编译掌机 Release 二进制
cargo build --release -p sharlayan-app
```

常用排障 CLI 子命令（无子命令直接运行 `sharlayan` 进入守护 + GUI 模式）：
- `sharlayan inspect [<dir>]` — 检测目标目录、存储介质分类、I/O 策略、本地版本与 Proton 状态（唯一接受位置参数的子命令，缺省为当前目录）
- `sharlayan servers` — 查询国服四大区实时服务器状态
- `sharlayan update --game-dir <dir> [--merge-pref better|faster] [--check-only]` — 执行增量更新或从零安装（`--game-dir` 与 `--game-root` 等价）
- `sharlayan verify --game-dir <dir> [--recent|--deep] [--repair]` — 执行资产快速/深度校验与修复
- `sharlayan prepare-compat` / `launch` / `logout` — 兼容层准备、启动游戏与注销会话

### 4.1 分支模型与 CI 门禁

| 分支 | 角色 | 准入方式 |
| --- | --- | --- |
| `main` | **发布分支**，只承载已经发版的代码 | 仅接受从 `dev` 发起的 PR；不得直接提交 |
| `dev` | **集成分支**，日常开发与合并的汇聚点 | 主题分支经 PR 合入 |
| `feat/*`、`fix/*` 等 | 短生命周期主题分支 | 直接推送，PR 目标 `dev` |

- **门禁**：`.github/workflows/qa.yml`（`QA Gate`）在**任意分支推送**与**任意 PR** 上都会运行，包含 `Mobile Portal & LAN Crypto QA`、`Rust Hydration, Mock CDN, COM Bridge & UI QA`、`Portable Linux Bundle Dry Run (ubuntu-22.04 / glibc 2.35)` 三个 job。三者全绿是合入的最低条件，请在 GitHub 仓库设置中把它们设为 `main` / `dev` 的 required status checks。
- **发版**：`dev` → PR → `main` 合并后，在 `main` 上打 `vX.Y.Z` 标签以触发 `.github/workflows/release.yml`。`release.yml` 会强制校验 **标签提交必须可从 `main` 到达** 且 **版本号严格大于现存最大标签**，否则拒绝发布（自更新器不接受非递增版本，这类发布会"成功"但所有设备静默无更新）。
- **版本号**：手工在根 `Cargo.toml` 的 `[workspace.package] version` 单点递增（四个 crate 均为 `version.workspace = true`），不使用自动递增工具；`release.yml` 已断言标签与 Cargo 版本一致。
- 完整规则（含 GitHub 侧 required checks 配置清单与并发去重机制）见 Confluence `BRANCHING`。

---

## 5. 安全、合规与纯净度红线（必查）

1. **凭据零落盘泄漏**：严禁在日志、`println!`、`eprintln!`、`dbg!` 或错误消息中输出明文密码、`ticket`、`CASTGC`、`tgt`、`codeKey`、`sndaID` 或派生 `cdn_key`。
2. **私密文件 Fail-Closed 与覆写销毁**：所有跨进程交接文件与持久会话（`session-cn.json`）须 `0600` 权限，读取前先验权限（拒绝 `mode & 0o077 != 0`），内存敏感缓冲使用 `Zeroize` / `Zeroizing<String>`，注销或交接完成后全零覆写再 `unlink`。
3. **主线程非阻塞**：任何磁盘扫描、网络请求、文件落盘与壁纸烘焙均不得阻塞 GUI 主线程（通过 `perform_blocking` 下沉或做防抖批写）。
4. **仓库零版权资产**：严禁向 Git 提交任何盛趣或 Square Enix 专有二进制、官方壁纸/图标或第三方商用字体二进制。
5. **授权文件边界**：保持根目录 `UNLICENSE` 原文不变（以便 GitHub 自动识别协议），所有第三方字体、图标与开源依赖归属统一维护在 `THIRD_PARTY_NOTICES.md` 与应用内「设置 → 信息 → 致谢」。
