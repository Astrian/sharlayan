# Sharlayan (萨雷安)

> *“知识不求人” (Knowledge seeks no man)*

**Sharlayan** 是一款专为 **Bazzite** 及通用 **Linux 掌机**（如 ROG Ally X、Steam Deck、Legion Go）从零设计的《最终幻想 XIV》原生第三方启动器。

---

## 核心理念

1. **萨雷安式“不干涉主义”（纯粹干净、零外挂）**
   - **绝不包含任何插件系统**（无 Dalamud / 卫月加载器，无第三方插件市场）。
   - **绝不注入或篡改游戏进程、官方二进制与数据包文件**（不修改 `ffxiv_dx11.exe`、不覆盖劫持 `sdologinentry64.dll`、绝不修补篡改 `sqpack` 内的 `.dat`/`.index` 文件）。
   - 国服认证通过独立 Proton 前缀内的标准进程外 COM 接口与独立兼容类型库（`.tlb`）完成干净交接。

2. **为 7 吋 1080p 掌机与手柄交互而生**
   - 围绕 `960 × 540` 逻辑画布构建，内置自适应视口缩放（精确抵消 Steam `gamescope` `160×100mm` 物理 EDID 倍率，自适应 `720p`、`800p`、`1080p` 与桌面分数缩放）及独立 **Mica 云母材质引擎**（`ui/mica.rs`）。
   - 主界面采用 **Bento 模块化交互**：默认 Mica 透光、选中时转为不透明浮起卡片；十字键/左摇杆专注在 Bento 模块间快速跳转（九宫格快捷链接除外），右摇杆负责模块内轮播切换与新闻选行，悬浮底栏提供一键退出启动器、`L1 / R1` 切栏、`LT / RT` 扳机跳转及下载/合并双阶段实时进度预估。

3. **无键盘友好的“双二维码”登录体验**
   - **官方叨鱼 App 扫码登录**：掌机屏幕直接展示高清二维码，手机一扫即登。
   - **局域网手机网页辅助输入（LAN Companion Auth v2）**：按需开启带一次性配对 Token 与光学公钥指纹锚定（`#spk`）的临时内网 HTTP 服务；手机浏览器与掌机完成双向 `X25519` 密钥协商并核对 4 位安全确认码（SAS）后，在 `ChaCha20-Poly1305` 端到端加密通道内依次支持**叨鱼一键推送确认**、**手机系统密码管理器填充静态密码**、**6 位字母数字动态码**以及**异地登录保护二次动态码验证**，认证完成或 180 秒超时即刻销毁监听端口。

4. **介质感知的高性能更新与资产校验引擎**
   - 原生对接国服盛趣 V3 `NewVersionCenter`（`ver2.dat` + `XDelta3` 差分合并 + `MD5` 校验），预留国际服 `ZiPatch` 扩展接口。
   - **流式“一读三算”管道**：单次顺序读取旧文件同步完成旧文件哈希校验、差分合并与新文件落盘前内存哈希计算，砍掉官方启动器 66% 的冗余磁盘回读。
   - **NVMe / MicroSD 自动感知调度**：自动识别底层块设备（`nvme*` vs `mmcblk*`），在 MicroSD 半双工闪存上启用内存暂存与大缓冲顺序流式写入防止并发掉速，在内置 NVMe SSD 上启用多核多文件并发流水线吃满带宽。
   - **2 秒快速元数据校验**与**多核全量深度校验**双模式。

---

## 仓库目录规划

```text
sharlayan/
├── crates/
│   ├── sharlayan-core/       # 跨区服抽象 Trait、配置管理、存储介质探测、Proton/Runtime 进程托管
│   ├── sharlayan-cn/         # 国服盛趣 V3 实现（区服路由、扫码协议、ver2.dat + XDelta3 流式更新器）
│   ├── sharlayan-lan-auth/   # 按需启停的局域网端到端加密手机辅助输入 HTTP 服务
│   └── sharlayan-app/        # 7 吋 1080p 掌机原生 GUI 与手柄交互主程序
├── compat/
│   ├── build-auth-typelib.py # 从本机官方 SdoLoginComServer.exe 只读派生参数方向修复版 .tlb
│   └── SdoComBridge.cs       # 运行于 Proton 前缀内的极简官方登录/COM 桥接辅助源码
├── web/                      # 手机端局域网辅助登录前端工作区 (pnpm workspace)
│   ├── packages/lan-client/  # @sharlayan/lan-client 纯 TS 双向密钥协商、AEAD 加密与会话状态包
│   └── lan-auth/             # Web Components + WebJSX + UnoCSS 移动端多阶段登录 UI 壳
└── docs/
    ├── ARCHITECTURE.md       # 整体分层架构、守护进程、手柄导航与性能优化设计
    ├── UI_CONVENTIONS.md     # 960×540 缩放、Mica 材质与 Figma 同步、Bento 与右摇杆交互约定
    ├── PROTOCOL_CN_V3.md     # 国服 V3 更新、CAS 认证、LAN v2、COM 交接与资讯状态接口规范
    └── DEVELOPMENT.md        # Bazzite 离线构建、UI 手改指南、掌机无损部署与真机排障手册
```

## 快速上手与开发文档

- **启动掌机原生界面**：直接运行 `sharlayan`（无子命令）即可进入零开销守护 + 原生手柄 GUI 模式；常用排障命令（`inspect`、`servers`、`update`、`verify`、`prepare-compat`、`launch`、`logout`）及掌机远程部署流程详见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)。
- **界面交互与架构协议细节**：参见 [docs/UI_CONVENTIONS.md](docs/UI_CONVENTIONS.md)、[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) 与 [docs/PROTOCOL_CN_V3.md](docs/PROTOCOL_CN_V3.md)；手机端辅助登录前端说明参见 [web/lan-auth/readme.md](web/lan-auth/readme.md)。

## 开源与安全边界

- 本仓库仅包含启动器自身逻辑与协议适配代码，**不包含任何盛趣或 Square Enix 的专有二进制文件、图标资产或密钥**。
- 严禁在日志、配置或测试固件中硬编码或明文输出任何用户账号、密码、Cookie、Session Ticket 或 `sndaID` 凭据。
