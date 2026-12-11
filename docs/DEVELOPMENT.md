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

   # 运行 @sharlayan/lan-client 密码学与状态机测试 + Biome 只读检查（check 脚本带 --write 自动格式化）
   pnpm -r test
   pnpm --filter lan-auth exec biome ci .
   pnpm --filter lan-auth check

   # 构建静态资源至 web/lan-auth/dist
   pnpm --filter lan-auth build
   ```

---

## 2. 掌机原生 UI 手工微调指南 (`crates/sharlayan-app/src/ui/`)

完整的 Bento 模块化规范、Mica 光学配方与手柄交互约定请同步参阅 [docs/UI_CONVENTIONS.md](UI_CONVENTIONS.md)。UI 代码按职责拆分为互不耦合的小文件：

| 文件路径 | 修改场景 | 注意事项 |
| :--- | :--- | :--- |
| `ui/theme.rs` | 修改色板（`PaletteTokens::light` / `dark`）、圆角、字号阶梯、底栏宽高（`START_BTN_WIDTH = 174.0`）与 `with_focus_outline` 描边 | 逻辑画布基准为 `960 × 540`；`with_focus_outline` 恒定占用 `4px` 外扩边距，外层间距需同步扣除 `FOCUS_OUTLINE_BLEED` |
| `ui/mica.rs` | 调整 Bento 卡片与悬浮底栏的高斯模糊半径、鲜艳度提亮、`@2x` SDF 圆角或 `DashboardMicaSet` 各卡片空间裁切坐标 | 统一复用 `mica_bento_card` / `mica_carousel_card` / `mica_bento_card_with_overhang` / `mica_dock_backdrop`，切勿在视图层手写裸 `rgba` 半透明背景；新增主面板时需在 `bake_dashboard_set` 中同步登记空间矩形 |
| `ui/focus.rs` | 调整十字键 / 左摇杆在新闻页 Bento（含 `Progress bento`）、偏好设置双栏（含 `4×2` 壁纸网格）及底栏 `LT / RT` 间的漫游路径 | 全文件均为无副作用纯函数（`next_login_focus`、`next_dashboard_focus`、`bottom_bar_trigger_jump`），修改偏好设置条目数时需保持与 `preferences::pref_item_count_for_category` 一致 |
| `ui/gamepad.rs` | 调整 `/dev/input/event*` 左/右摇杆死区迟滞带、右摇杆连发间隔（`320ms / 125ms`）、`ConfirmReleased` 释放事件或模拟扳机阈值 | 打开设备时务必用 `EVIOCGABS` 播种静态初始值；`BTN_SOUTH` 释放（`value == 0`）用于打断底栏长按退出计时 |
| `ui/qr_render.rs` | 调整二维码像素倍率、轮播横幅 `680 × 266`（`@2x`）顶角 SDF 圆角裁切或壁纸缩略图 `306 × 172`（`@2x`）居中裁切 | `iced::widget::Image` 在 `0.13.4` 无内置 `border_radius`，圆角图片需在此处预烘焙 SDF Alpha；偏好设置 `153 × 86` 壁纸贴图为直角以贴合 `13 × 13` 选中三角角标 |
| `ui/views/mod.rs` | 新增 `SvgIcon`（含 Steam Deck / Xbox 双品牌图标映射 `ControllerGlyphSet`，全集登记于 `SvgIcon::ALL` 共 81 枚）、`ProgressBentoState` 或 `UiMessage` | 新增 SVG 资产必须去除外框背板 `<rect>`，并同步加入 `SvgIcon::ALL`（由 `tests::supersampled_svg_rasterizer_renders_all_embedded_icons_cleanly` 自动遍历断言） |
| `ui/views/login.rs` | 调整《使用前须知》及三模登录页（叨鱼扫码、手机浏览器 4 位 SAS 配对、虚拟键盘向导与底部动态品牌手柄提示栏） | 仅接收只读 Props 并返回 `Element<UiMessage>`，底部按键图标统一从 `ControllerGlyphSet::for_style` 解析 |
| `ui/views/dashboard.rs` | 调整新闻页（轮播、九宫格快捷链接、双态 `News list` 可滚动列表与八态 `Progress bento`）及 Surge 风格四大区 `110.5 × 57` `World tile` 状态矩阵 | 固定高度卡片内避免过多 `spacing` 挤压末端文本至 `< 15.6px`（会触发 `cosmic-text` 整行剔除）；单行版本号与进度摘要需加 `.wrapping(Wrapping::None)` |
| `ui/views/preferences.rs` | 调整四分类双栏偏好设置（`游戏与环境`、`网络与更新`、`个性化`、`关于`）、浮动 `Context menu`、5 键随机序列重装弹窗及自定义路径弹窗 | 右侧滚动面板内容宽度固定为 `628px`（左右预留 `FOCUS_OUTLINE_BLEED`）；增删可交互行时同步更新 `pref_item_count_for_category` 与 `app.rs` 中的 `activate_focused_pref_item` |
| `ui/views/bottom_bar.rs` | 调整悬浮底栏（左侧长按退出电源按钮 + `Important ops tooltip`、中间 `L1/LB`/`R1/RB` 三栏切换、右侧统一 `174 × 60` 主按钮与窄体进度槽） | 新增 `Noto Serif SC Bold` 衬线字形（如 `启动游戏`、`前往登录`、`安装游戏`、`更新可用`、`还没开门`）时，必须同步重生成 `assets/fonts/NotoSerifSC-Bold-Subset.ttf` 静态 `glyf` 子集；`crates/sharlayan-app/tests/font_subsets.rs` 会以 `cmap` 覆盖断言拦截遗漏 |
| `ui/app.rs` | 编排自适应视口缩放、长按退出 `0.9s` 计时、壁纸切换实时 Mica 重烘焙、存储位置切换/迁移与异步状态机 | **所有同步网络/磁盘调用必须经由 `perform_blocking` 在独立 OS 线程执行**，切勿直接放进 `Task::perform(async move { ... })` 阻塞 `futures-executor` |

---

## 3. CLI 子命令速查（排障与自动化验证）

`sharlayan` 默认无参启动原生掌机 GUI 守护进程，同时保留完整 CLI 子命令便于 SSH 远程排障：

```bash
# 默认启动掌机 GUI（含 ~6.4MB 零开销父进程守护，游戏启动时 GUI 完全退出释放显存）
sharlayan

# 探测本机客户端版本、存储介质类型（NVMe / MicroSD）与 Proton 运行时路径
sharlayan inspect <path/to/FF14>

# 拉取国服四大区实时路由与开放状态
sharlayan servers

# 执行增量更新（默认读取偏好设置「整理方案」；支持 --merge-pref better|faster 与 --check-only）
sharlayan update --game-dir <path/to/FF14>
sharlayan update --game-dir <path/to/FF14> --merge-pref faster

# 完整性校验：2 秒快速元数据校验（默认）、Phase 1 近期更新定向回溯修复 (--recent --repair) 或 全盘 MD5 深度修复 (--deep --repair)
sharlayan verify --game-dir <path/to/FF14>
sharlayan verify --game-dir <path/to/FF14> --recent --repair
sharlayan verify --game-dir <path/to/FF14> --deep --repair

# 初始化独立 Proton Prefix 兼容层（只读提取官方 SdoLoginComServer.exe 修复版 .tlb 并编译 SdoComBridge.exe）
sharlayan prepare-compat --game-dir <path/to/FF14> --compat-data <path/to/compatdata>

# 命令行直接认证并启动游戏（支持 --auth qr|lan|otp|auto 及 --area <大区名或ID>）
sharlayan launch --game-dir <path/to/FF14> --compat-data <path/to/compatdata> --auth lan

# 注销并安全擦除本机 0600 会话缓存
sharlayan logout

# 一键将 Sharlayan 及全套封面写入本地 Steam 游戏库（可选 --restart-steam）
sharlayan add-to-steam

# 检查并原子更新 Sharlayan 启动器自身（支持 .tar.gz 与 .AppImage）
sharlayan self-update --check-only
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
6. **加入 Steam 自定义游戏后画面异常放大或丢失本地版本号**：
   - `gamescope` Xwayland 暴露 `160×100mm` 物理尺寸会导致 `winit` 默认取 `3.0x` DPI，现已由父进程注入 `WINIT_X11_SCALE_FACTOR=1` + `compute_canvas_window_scale` 动态视口反解消除。
   - Steam 启动非官方快捷方式时会注入指向空目录的 `STEAM_COMPAT_DATA_PATH`，务必使用 `sharlayan-cn::updater::discover_cn_client_root` 校验客户端特征文件后再采信或写盘，切勿直接拿未校验的 `STEAM_COMPAT_DATA_PATH` 覆盖 `config.json`。

---

## 6. 安全与纯净度红线（Code Review 必查）

- **凭据零落盘泄漏**：严禁在日志、`println!`、`eprintln!`、`dbg!` 或错误消息中打印明文密码、`ticket`、`CASTGC`、`tgt`、`codeKey`、`sndaID` 或 `v3ctrl.xml` 派生出的 `cdn_key`（UI 消息传递票据必须使用已实现脱敏 `Debug` 的 `SensitiveTicket` / `SavedAuthSession` 包装类型）。
- **临时交接即用即毁**：所有跨进程凭据文件（GUI -> Supervisor、Host -> `SdoComBridge.exe`）及本地持久化会话文件均须在创建时指定 `0600` 权限，且临时交接文件在读取后立即 `unlink`，内存敏感结构实现 `Zeroize`。注销持久化会话时同样须先以零字节覆写原文件内容再 `unlink`（`SavedAuthSession::clear_private`），避免仅删除目录项后 TGT 仍可被取证恢复。静态密码 / 叨鱼动态码登录的 `staticLogin.json` / `dynamicLogin.json` 查询串含明文凭据，构造出的 URL 必须用 `Zeroizing<String>` 持有并随作用域擦除；扫码二维码 PNG 与位图 `QrBitmap` 仅承载公开的扫码挑战（不含 ticket / 会话密钥），为命令行与 GUI 渲染保留，明确豁免 `Zeroize`。
- **凭据文件读取 fail-closed**：读取交接文件与本地持久化会话（`~/.local/share/sharlayan/session-cn.json`）前须先校验权限，`mode & 0o077 != 0`（如 `0644`、`0640`、`0604`）一律拒绝，禁止先读后校验；持久会话被拒时按「无本地会话」处理并回落交互式登录，不得静默沿用明文缓冲。会话反序列化的原始 JSON 串必须用 `Zeroizing<String>` 持有，解析完成即覆写。
- **仓库零版权资产**：任何官方启动器皮肤背景（如 `m_def.jpg`）、Logo 或类型库均须在玩家本机运行时只读加载或派生，**严禁提交进 Git 仓库**。
- **自更新发布签名密钥（GitHub Actions Release，Fail-Closed）**：官方发版通过 `openssl genpkey -algorithm Ed25519 -out release-ed25519.pem` 生成离线签名密钥，将 32 字节原始公钥的 64 位十六进制（`openssl pkey -in release-ed25519.pem -pubout -outform DER | tail -c 32 | xxd -p -c 64`）配置为仓库变量 `SHARLAYAN_RELEASE_ED25519_PUBKEY`，并将 PEM 私钥配置为仓库机密 `SHARLAYAN_RELEASE_ED25519_PRIVKEY_PEM`（`release.yml` 在构建前强制断言公钥/私钥非空并在签名后执行 `openssl pkeyutl -verify` 交叉验签，缺失或不匹配直接中断发版）。编译嵌入公钥的正式版客户端只向 `https://api.github.com/repos/Astrian/sharlayan/releases/latest` 查询版本，并要求发布清单中的下载 URL 均落在 `https://github.com/Astrian/sharlayan/releases/download/<tag>/` 前缀内（本地 loopback 测试端点除外）；HTTP 客户端按 ureq 默认策略最多跟随 5 跳重定向（跨域重定向不携带认证头，默认也不拒绝 `https → http` 降级），因此下载内容的可信性由内嵌公钥对 `SHA256SUMS.txt.sig` 的 Ed25519 验签与 `SHA256SUMS.txt` 的 SHA-256 校验兜底，而非重定向后的最终域名；同时强制执行 `SHA256SUMS.txt.sig` Ed25519 验签、`--help` 冒烟启动及 `<exe>.old` 回滚备份；**未嵌入 `SHARLAYAN_RELEASE_ED25519_PUBKEY` 的本地自编译构建默认禁用自动原地替换（Fail-Closed）**，GUI「关于」页会显式提示前往 GitHub Releases 手动更新，CLI 仅在开发者显式传入 `--allow-unsigned-self-update` 时给出强告警放行。
