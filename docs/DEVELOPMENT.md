# Sharlayan 开发、UI 定制与掌机真机联调指南

本文档汇总 Sharlayan 在 **Bazzite（Fedora Atomic 不可变系统）** 与 **Linux 掌机**（如 ROG Ally X、Steam Deck）上的本地构建、界面手工微调、无损并行部署与常见真机排障流程。

---

## 1. 宿主构建环境约定（Bazzite 不可变系统）

Bazzite 根分区只读且默认未安装 `systemd-devel`（无 `libudev.h`）或 `gtk4-devel` / `webkit2gtk` 的 `.pc` 开发头文件：

1. **零 C 系统头文件强依赖**：
   - Rust 工作区（`iced 0.13` + `wgpu` + 纯 `libc` `evdev` + `ureq` + `flate2`）在 `Cargo.lock` 依赖缓存就绪后可**纯离线编译**，请勿引入 `gilrs`、`openssl-sys` 或 `pkg-config` 类原生 C 绑定依赖。
2. **Rust 构建与质量门禁**：
   ```bash
   # 静态检查（零警告门禁）
   cargo clippy --offline --all-targets -- -D warnings

   # 运行全工作区单元测试（含 VCDIFF 流式合并、LAN v2 握手加解密、快速校验索引等）
   cargo test --offline

   # 构建发布版二进制（产出 target/release/sharlayan）
   cargo build --release --offline
   ```
3. **手机端局域网登录前端（`web/` pnpm workspace）**：
   ```bash
   cd web
   # 本地热重载预览（支持 ?mock=default | push-wait | push-fallback | nopush | 2fa | locked | expired）
   pnpm --filter lan-auth dev

   # 运行 @sharlayan/lan-client 密码学与状态机测试 + Biome 格式检查
   pnpm -r test
   pnpm --filter lan-auth check

   # 构建静态资源至 web/lan-auth/dist
   pnpm --filter lan-auth build
   ```

---

## 2. 掌机原生 UI 手工微调指南 (`crates/sharlayan-app/src/ui/`)

为了让界面视觉与交互细节可以随时手工修改而不触碰底层协议，UI 代码严格按职责拆分为互不耦合的小文件：

| 文件路径 | 修改场景 | 注意事项 |
| :--- | :--- | :--- |
| `ui/theme.rs` | 修改色板（`PaletteTokens::light` / `dark`）、圆角、字号阶梯、底栏宽高与 `with_focus_outline` 描边 | 逻辑画布基准为 `960 × 540`（`gamescope` 下按 `@2x` 整数缩放至 `1920 × 1080`）；`with_focus_outline` 恒定占用 `4px` 外扩边距，外层间距需同步扣除 `FOCUS_OUTLINE_BLEED` |
| `ui/focus.rs` | 调整十字键 / 左摇杆在登录页、三栏内容区与悬浮底栏的漫游路径及 `LT / RT` 快捷跳转 | 全文件均为无副作用纯函数（`next_login_focus`、`next_dashboard_focus`、`bottom_bar_trigger_jump`），可直接按网格直觉增删 `FocusId` 分支 |
| `ui/qr_render.rs` | 调整二维码像素倍率或主界面 `944 × 60` 悬浮底栏的壁纸预模糊毛玻璃参数 | 底栏毛玻璃目前按 `1920 × 1080`（`16:9`）坐标预裁切并自带抗锯齿圆角 Alpha，无需运行时 GPU 多通道渲染 |
| `ui/views/login.rs` | 调整《使用前须知》及三模登录页（叨鱼扫码、手机浏览器 4 位 SAS 配对、虚拟键盘向导与底部手柄提示栏） | 仅接收只读 Props 并返回 `Element<UiMessage>`，严禁在视图函数内发起 I/O |
| `ui/views/dashboard.rs` | 调整主界面 `news`（资讯轮播）、`systemstat`（全服状态与进入大区切换）、`pref`（快速/深度校验与外观设置）三栏视图 | 上方内容区控制在 `y < 468` 且左置留白，避免遮挡右侧立绘或穿入底栏毛玻璃区域 |
| `ui/views/bottom_bar.rs` | 调整 `944 × 60` 悬浮圆角底栏（左侧脱敏账号+登出、中间 `L1/R1` 三栏切换与大区绿黄红状态条、右侧主按钮与实时字节下载进度） | 新增 `Noto Serif SC Bold` 衬线字形时，需同步更新 `assets/fonts/NotoSerifSC-Bold-Subset.ttf` 静态 `glyf` 子集 |
| `ui/app.rs` | 编排异步状态机、实时字节进度更新流水线、输入框编辑态解耦与进程退出交接 | **所有同步网络/磁盘调用必须经由 `perform_blocking` 在独立 OS 线程执行**，切勿直接放进 `Task::perform(async move { ... })` 阻塞 `futures-executor` |

---

## 3. CLI 子命令速查（排障与自动化验证）

`sharlayan` 默认无参启动原生掌机 GUI 守护进程，同时保留完整 CLI 子命令便于 SSH 远程排障：

```bash
# 默认启动掌机 GUI（含 ~6.4MB 零开销父进程守护，游戏启动时 GUI 完全退出释放显存）
sharlayan

# 探测本机客户端版本、存储介质类型（NVMe / MicroSD）与 Proton 运行时路径
sharlayan inspect --game-root <path/to/FF14> --compat-data <path/to/compatdata>

# 拉取国服四大区实时路由与开放状态
sharlayan servers

# 执行流式“一读三算”增量更新（支持 --dry-run 仅规划跳版本路径）
sharlayan update --game-root <path/to/FF14>

# 完整性校验：2 秒快速元数据校验 (--fast) 或 多核全量 MD5 校验并自动修复损坏文件 (--deep --repair)
sharlayan verify --game-root <path/to/FF14> --fast
sharlayan verify --game-root <path/to/FF14> --deep --repair

# 初始化独立 Proton Prefix 兼容层（只读提取官方 SdoLoginComServer.exe 修复版 .tlb 并编译 SdoComBridge.exe）
sharlayan prepare-compat --game-root <path/to/FF14> --compat-data <path/to/compatdata>

# 命令行直接认证并启动游戏（支持 --qr 叨鱼扫码 / --lan 手机网页辅助登录 / --area <大区名或ID>）
sharlayan launch --game-root <path/to/FF14> --compat-data <path/to/compatdata> --lan

# 注销并安全擦除本机 0600 会话缓存
sharlayan logout
```

---

## 4. 掌机远程无损部署与真机联调闭环

向掌机（如局域网内的 ROG Ally X）推送测试构建时，遵循**无损隔离**与**原子替换**两项原则：

### 4.1 保护玩家原有启动脚本
- **严禁覆盖或修改**玩家已有的启动脚本（如 `scripts/launch-ff14.sh`）或正在使用的 `.desktop` 快捷方式。
- 统一将测试版二进制部署至独立目录 `~/.local/opt/sharlayan/`，并编写独立的并行包装脚本（如 `scripts/launch-sharlayan.sh`）供 Steam 非 Steam 游戏条目单独挂载。

### 4.2 原子推送二进制与前端静态包
如果掌机上正在运行旧版 `sharlayan`，直接 `scp` 覆盖同名可执行文件会触发 `Text file busy`。应先传临时文件再 `mv` 原子替换：

```bash
# 1. 同步手机端局域网登录静态产物（首次或前端有改动时）
ssh <user>@<handheld-ip> "mkdir -p ~/.local/opt/sharlayan/lan-auth-dist"
scp -r web/lan-auth/dist/* <user>@<handheld-ip>:~/.local/opt/sharlayan/lan-auth-dist/

# 2. 原子替换主程序二进制
scp target/release/sharlayan <user>@<handheld-ip>:~/.local/opt/sharlayan/sharlayan.new
ssh <user>@<handheld-ip> "chmod +x ~/.local/opt/sharlayan/sharlayan.new && mv ~/.local/opt/sharlayan/sharlayan.new ~/.local/opt/sharlayan/sharlayan"
```

### 4.3 通过 `systemd-run --user` 拉起 GUI 与实机截图核验
通过 SSH 远程验证 GUI 渲染与手柄响应时，使用用户级临时服务挂载到掌机当前 Wayland 会话：

```bash
# 停止上一轮测试实例并拉起新实例
ssh <user>@<handheld-ip> "systemctl --user stop sharlayan-gui-test.service 2>/dev/null || true; \
  systemd-run --user --unit=sharlayan-gui-test \
  --setenv=WAYLAND_DISPLAY=wayland-0 \
  --setenv=XDG_RUNTIME_DIR=/run/user/1000 \
  ~/.local/opt/sharlayan/sharlayan --game-root <path/to/FF14> --compat-data <path/to/compatdata>"

# KDE Wayland 桌面模式下截取掌机实机画面并回传检查（核验完毕后及时清理掌机 /tmp 临时截图）
ssh <user>@<handheld-ip> "WAYLAND_DISPLAY=wayland-0 XDG_RUNTIME_DIR=/run/user/1000 spectacle -f -b -n -o /tmp/sharlayan_check.png"
scp <user>@<handheld-ip>:/tmp/sharlayan_check.png ./
ssh <user>@<handheld-ip> "rm -f /tmp/sharlayan_check.png"
```

---

## 5. 真机踩坑与排障备忘录

1. **点击启动后 Proton 退出码为 `0` 但掌机屏幕未弹出游戏窗口**：
   - 多见于从无图形上下文的 SSH 会话拉起且缺失 KDE Wayland 动态生成的 `XAUTHORITY`（`/run/user/1000/xauth_*`），或客户端位于 `/run/media/...` 外置 MicroSD 卡但未向 `SteamLinuxRuntime_4` 传递 `STEAM_COMPAT_MOUNTS`。`sharlayan-core/src/proton.rs` 已内置自动探测补齐逻辑；若手动编写外部包装脚本，请勿将 `XAUTHORITY` 置空覆盖。
2. **外置 MicroSD 卡首次冷启动报 `SdoComBridge` 超时**：
   - MicroSD 卡在冷缓存下首次解压挂载 `pressure-vessel` 运行时并初始化 `wineserver` 可能需要 `35~60` 秒，`com_bridge.rs` 已将就绪等待上限放宽至 `90` 秒。
3. **手机扫码首次打开局域网登录页白屏或刷新后 `409 Conflict`**：
   - 确认可执行文件同级存在 `lan-auth-dist/index.html`（或已设置 `SHARLAYAN_LAN_WEB_DIST`）；自定义元素内部渲染务必使用 `src/render.ts` 的 `renderLightDom` 隔离父子 `applyDiff`。
4. **例行维护期间 `server.json` 仍显示大区开放**：
   - 国服停机维护时 `server.json` 的 `state` 常保持 `1`，需依赖 `getServerStatus` 小服全灭状态自动将大区修正为 `维护中`。
5. **Figma 导出 SVG 渲染成实心灰块、分数缩放锯齿或衬线标题显示豆腐块（`[][]`）**：
   - Figma 组件集导出的 SVG 若带画板/组件框背板 `<rect>`，单色着色时会将整张矩形染成实心色块；入库前务必确认 `assets/icons/*.svg` 仅含纯 `<path>` 轮廓。
   - `iced_wgpu 0.13` 内置 `svg` 组件硬编码使用 `FilterMode::Nearest`，在 KDE 分数缩放（如 `175%`）下会产生抽行/重复行锯齿；界面统一通过 `ui/views/mod.rs` 的 `svg_icon`（`resvg` `4x` 超采样 + `FilterMethod::Linear` 缓存管线）渲染所有 SVG 图标，新增图标请统一接入 `SvgIcon` 枚举而勿直接裸调 `iced::widget::svg`。
   - `iced 0.13`（`swash 0.1`）无法光栅化系统 `NotoSerifCJK-VF.ttc` 的 `CFF2` 轮廓；若界面新增了 `FONT_SERIF_BOLD` 或 `FONT_SANS_ITALIC` 中文字符，必须重新生成对应的静态 `glyf` TrueType 子集字体。
6. **非 `16:9` 屏幕下登录页固定边距（已知待办）**：
   - 主界面底栏已改为左右 `0.5rem` 自适应拉伸 + 亚克力三段取色渐变（无视口比例限制），且启动器默认以无边框全屏模式运行（支持 `F11` 切换窗口化）；登录页固定安全区偏移待主界面三栏定稿后统一改为弹性居中。

---

## 6. 安全与纯净度红线（Code Review 必查）

- **凭据零落盘泄漏**：严禁在日志、`println!`、`eprintln!`、`dbg!` 或错误消息中打印明文密码、`ticket`、`CASTGC`、`tgt`、`codeKey`、`sndaID` 或 `v3ctrl.xml` 派生出的 `cdn_key`（UI 消息传递票据必须使用已实现脱敏 `Debug` 的 `SensitiveTicket` / `SavedAuthSession` 包装类型）。
- **临时交接即用即毁**：所有跨进程凭据文件（GUI -> Supervisor、Host -> `SdoComBridge.exe`）及本地持久化会话文件均须在创建时指定 `0600` 权限，且临时交接文件在读取后立即 `unlink`，内存敏感结构实现 `Zeroize`。
- **仓库零版权资产**：任何官方启动器皮肤背景（如 `m_def.jpg`）、Logo 或类型库均须在玩家本机运行时只读加载或派生，**严禁提交进 Git 仓库**。
