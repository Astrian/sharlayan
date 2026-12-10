<div>

<p align="center"><img src="./repo_assets/banner.png" alt="Sharlayan repo marketing banner" style="margin-bottom: 1rem;" /></p>

<p align="center"><i>「知识不求人」 (Knowledge seeks no man)</i></p>

<p align="center"><b>Sharlayan</b> 是一款专为 <b>Bazzite</b> 及通用 <b>Linux 掌机</b>（如 ROG Ally X、Steam Deck、Legion Go）从零设计的《最终幻想 XIV》原生第三方启动器。</p>

</div>

## 特性

1. **「不干涉主义」**
   - **不包含任何插件系统**（无 Dalamud / 卫月加载器，无第三方插件市场）。
   - **零进程注入、零非官方修改**：不注入游戏进程、不覆盖劫持 `sdologinentry64.dll`、绝不施加任何非官方 Mod 或自定义补丁；客户端 `game/`（含 `ffxiv_dx11.exe` 与 `sqpack` `.dat`/`.index`）仅严格依据盛趣官方清单与签名差分包更新为官方原版内容（`OriginMD5 -> ResultMD5` 双校验 + `Adler32` + 同盘原子替换），绝不写入任何未经官方清单校验的字节。
   - 国服认证通过独立 Proton 前缀内的标准进程外 COM 接口与独立兼容类型库（`.tlb`）完成干净交接。

2. **为 7 吋 1080p 掌机与手柄交互而生**
   - 围绕 `960 × 540` 逻辑画布构建，内置自适应视口缩放（精确抵消 Steam `gamescope` `160×100mm` 物理 EDID 倍率，自适应 `720p`、`800p`、`1080p` 与桌面分数缩放）、DMI 掌机品牌自动识别（Steam Deck / Xbox 双套按键提示）及独立 **Mica 云母材质引擎**（`ui/mica.rs`，支持官方主题壁纸切换与视口尺寸变更后台异步重烘焙）。
   - 主界面采用 **三栏 Bento 模块化布局**：新闻页支持活动轮播、快捷链接、右摇杆可滚动公告流与八态 `Progress bento` 卡片；服务器状态页提供类 Surge 风格的四大区全服实时矩阵（运行态、迁入/迁出/建角权限与优待等级一览）；四分类双栏偏好设置覆盖存储分区/外部客户端软链切换、Proton 版本管理、速度限制与 5 键随机防误触重装确认；悬浮底栏统一采用 `174 × 60` 窄体右侧状态与左下角长按防误触退出。

3. **无键盘友好的「双二维码」登录体验**
   - **官方叨鱼 App 扫码登录**：掌机屏幕直接展示高清二维码，手机一扫即登。
   - **局域网手机网页辅助输入（LAN Companion Auth v2）**：按需在指定内网 IP 随机高端口开启带一次性配对 Token、光学服务端公钥固定（`#spk`）与前端静态产物 SHA-256 锚定（`#bh` + SRI + `sha256sums.txt` 启动校验）的临时 HTTP 服务；手机浏览器与掌机完成双向 `X25519` 密钥协商并核对 4 位安全确认码（SAS）后，在带防重放保护的 `ChaCha20-Poly1305` 加密通道内依次支持**叨鱼一键推送确认**、**手机系统密码管理器填充静态密码**与**6 位字母数字动态码**（遇到需额外安全校验/短信验证的账号直接报错引导改用叨鱼扫码或动态码），认证完成或 180 秒超时即刻销毁监听端口。*(安全边界说明：该协议用于防御局域网被动窃听并通过 SAS 拦截密钥协商中间人；因首屏 HTML 引导页经局域网明文 HTTP 分发，不可信公共 Wi-Fi 下的主动中间人仍可能篡改引导页或抢跑 `pair_token` 造成 `409` 拒绝服务，在公共开放网络下建议优先使用官方叨鱼 App 扫码登录。)*

4. **介质感知的高性能更新与资产校验引擎**
   - 原生对接国服盛趣 V3 `NewVersionCenter`（`ver2.dat` + `XDelta3` 差分合并 + `MD5` 校验），预留国际服 `ZiPatch` 扩展接口。
   - **深度优化的游戏资源更新算法**：单次顺序读取旧文件同步完成旧文件哈希校验、差分合并与新文件落盘前内存哈希计算，砍掉官方启动器 66% 的冗余磁盘回读。
   - **NVMe / MicroSD 自动感知调度**：自动解析 `/proc/mounts`（含空格转义）与 `/sys/class/block`（穿透 LUKS `dm-*`，区分外置 MicroSD / USB 闪存与内置焊接 eMMC），在半双工闪存上默认启用内置 SSD 持久化缓存暂存（`~/.cache/sharlayan/staging`）、双盘空间预检与大缓冲单流顺序写入防止并发掉速，在内置 NVMe SSD 上启用按文件分桶的多核并行水合（`<= 4` 并发）与多核哈希校验（`<= 8` 并发）吃满带宽。
   - **2 秒快速元数据校验（含 `(dev, ino, size, mtime, ctime)` 与同句柄 `fstat` 一致性防篡改指纹）**与**多核全量深度校验**双模式。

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

## 致谢与第三方资产声明

- **Noto Sans SC / Noto Serif SC**：AppImage 发行包默认无衬线字体（静态 TrueType）与引导页标题衬线字体子集基于 Google **Noto Sans SC / Noto Serif SC**（SIL Open Font License 1.1）。
- **Kenney Input Prompts**：手柄按键提示图标基于 Kenney **Input Prompts**（CC0 1.0）。
- **Remix Icon**：界面与局域网辅助登录页图标基于 **Remix Icon**（Apache-2.0）。
- 完整第三方资产声明与开源依赖清单参见 [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md)，亦可在应用内「设置 → 信息 → 致谢」中查看。

## （不）授权
本项目原创源码使用「不授权」（Unlicense）开源协议，这意味着你可以自由修改、重分发和销售本项目的原创源码及其产物（第三方图标、字体与开源依赖仍各自遵循 [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md) 所列原协议）。[了解详情...](./UNLICENSE)
