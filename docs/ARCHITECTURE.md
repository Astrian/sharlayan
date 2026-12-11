# Sharlayan 系统架构设计

## 1. 设计目标与约束

1. **掌机优先（Handheld-First）**：针对 Bazzite（Fedora Atomic）与 Steam Gaming Mode (`gamescope`) 优化，适配 7 吋 1080p 高 PPI 屏幕与标准 Xbox/Steam 手柄输入。
2. **纯粹合规倾向（Clean Room & Zero Injection）**：无插件加载器、无进程内存注入、绝不施加任何非官方补丁或覆盖劫持 `sdologinentry64.dll`；游戏目录内的官方可执行文件与 `sqpack` 数据包（`.dat`/`.index`）仅严格依据盛趣官方版本清单与签名差分包执行原版更新与修复（`OriginMD5 -> ResultMD5` 双重校验 + `VCD_ADLER32` + 同盘原子替换），绝不写入未经官方清单校验的字节。
3. **跨区服可扩展（CN Primary, Global Ready）**：通过核心 Trait 隔离区服差异，首期完整落地国服盛趣 V3 体系，预埋国际服接口。
4. **极致 I/O 性能**：解决官方启动器在 140GB+ `sqpack` 资产校验与差分合并时的严重读写放大与半双工闪存（MicroSD）掉速问题。

---

## 2. 模块分层架构

```text
┌───────────────────────────────────────────────────────────────────┐
│                手机浏览器 (web/ pnpm workspace)                   │
│  - web/lan-auth            : WebJSX + UnoCSS 纯展示多阶段 UI 壳   │
│  - @sharlayan/lan-client   : X25519 + HKDF + ChaCha20-Poly1305 包 │
└───────────────┬───────────────────────────────────────────────────┘
                │ 局域网临时 HTTP + 双向 ECDH + AEAD (即用即毁)
                ▼
┌───────────────────────────────┐ ┌─────────────────────────────────┐
│      sharlayan-lan-auth       │ │      sharlayan-app (掌机端)     │
│  - 按需绑定随机高端口         │ │  - 零开销 Supervisor 守护父进程 │
│  - 一次性 Token + #spk 锚定   │◄┤  - iced 0.13 (wgpu) 掌机原生 UI │
│  - 单客户端握手锁 (409 拦截)  │ │  - 纯 Rust evdev 手柄焦点图导航 │
│  - 多轮 AEAD 加密会话路由     │ │  - CLI / 原生 GUI 统一状态驱动  │
└───────────────┬───────────────┘ └─────────────────┬───────────────┘
                │                 ┌─────────────────▼───────────────┐
                │                 │         sharlayan-core          │
                │                 │  - RegionProvider / Auth / Patch│
                │                 │  - 存储介质探测 (NVMe / MicroSD)│
                │                 │  - Proton 环境与显示会话自愈    │
                │                 │  - Steam Overlay / OSK 路由     │
                │                 └─────────────────┬───────────────┘
                └─────────────────┬─────────────────┘
                                  ▼
┌───────────────────────────────────────────────────────────────────┐
│                    sharlayan-cn (国服盛趣实现)                    │
│  - 区服与全服状态：融合 server.json 与 getServerStatus 维护态对齐 │
│  - 官方资讯流：解析 LauncherSkin3.0 横幅、公告、活动与可选壁纸    │
│  - 版本规划：解析 LocalVersion3.xml / ffxivgame.ver / ver2.dat    │
│              使用最短路径算法规划跳版本更新链                     │
│  - 流式更新引擎：HTTP 分片 + CDN 鉴权 -> 内存流式一读三算管道     │
│                  (Old MD5 + XDelta3 RingBuf + New MD5 同步完成)   │
│  - 快速校验索引：维护 (inode, size, mtime, ctime, md5) 秒级排障   │
│  - CAS 认证与 LAN 桥接：扫码、叨鱼一键推送、动态码、额外验证拦截  │
│  - 登录与 COM 交接：管理独立 .tlb 注册 + Proton Prefix 瞬态桥接器 │
└───────────────────────────────────────────────────────────────────┘
```

---

## 3. 高性能更新与校验引擎设计细节

### 3.1 流式“一读三算”零回读与并行 MD5 流水线（Streaming Tee & Pipelined MD5）

官方传统更新器处理单个 `.dat` 文件通常产生约 `3× 读 + 1× 写` 的磁盘流量（合并前/后独立 MD5 + 整文件重建），且单线程串行执行。Sharlayan 将其压缩为极限的 `1× 顺序读 + 1× 顺序写`，并在大文件上进一步把双 MD5 卸载至独立流水线线程：

1. 打开旧文件顺序读取流（可移动介质 / 机械盘 `8 MiB`、内置 SSD 每 worker `4 MiB` Buffer，Linux 下调用 `posix_fadvise(..., POSIX_FADV_SEQUENTIAL)` 提示内核预读）。
2. 读取块在内存中分流（Tee）：
   - 一路进入 `OldFileMd5Hasher`；
   - 一路作为 Source Window 喂给流式 `XDelta3` 解码器（内部滑动目标字典采用预分配容量的 `VecDeque<u8>` 环形缓冲，搭配 Zip 内 `256 KiB BufReader`，彻底消除数万至数十万个 `16 KiB` VCDIFF 窗口合并大体积 `.dat` 文件时的 `Vec::drain` 线性搬移开销）。
3. 解码器产出的新文件数据块在写入临时文件 `.sharlayan.tmp` 前，同步喂给 `NewFileMd5Hasher`。
4. **大文件三路并行 MD5 流水线（`>= 16 MiB` 自动启用，`AsyncMd5Hasher`）**：
   - 当源文件体积 `>= 16 MiB` 时，`OriginMD5` 与 `ResultMD5` 自动卸载至两条独立后台线程，通过有界复用缓冲池（`4 × 1 MiB`，零额外堆分配，小窗口合批后派发）与主线程的 `读盘 + VCDIFF 解码 + Adler-32 + 写盘` 三路并行重叠；小于 `16 MiB` 的小文件保留内联串行计算以规避线程开销。
   - 真实国服 `7.57 → 7.58` NVMe 实测下，单文件合并吞吐由 `~210 MiB/s` 提升至 **`~520 MiB/s`**（触及单流 MD5 硬件极限，提速 **`2.5×`**，`12.53 GiB` 的 `040000.win32.dat0` 由 `61.4s` 降至 `24.8s`），零安全性妥协。
5. 流结束时立即比对 `OldFileMd5` 与 `NewFileMd5`：
   - 校验全部通过 -> `fsync` 临时文件 -> 原子 `rename` 替换目标文件 -> 同步写入本地快速校验元数据缓存；
   - 任一校验不匹配 -> 立即删除 `.sharlayan.tmp`，保留原文件完好无损，并将该文件标记为需单独全量重拉修复。

### 3.2 「整理方案」（内置高速盘：`注重质量 / 注重速度`；MicroSD：`注重质量 / 注重效率`）：试探性原地合并、`O(1)` 早停路由与两阶段优先回溯修复

针对掌机 MicroSD 半双工闪存整文件写回耗时长（`50 GiB` `.dat` 整包写回约 `~24 分钟`）以及内置 SSD / SD 卡剩余空间不足 `14 GiB` 的痛点，Sharlayan 提供面向全介质可用的二选一「整理方案」（`AssetMergePreference`，默认「注重质量」，第二档在内置高速存储显示为「注重速度」、在 MicroSD / 可移动闪存显示为「注重效率」，向后兼容旧版 `config.json` 中的 `sdcard_direct_write`）：

1. **「注重质量」（`Better`，默认 · 稳妥安全）**：
   - 全程执行 §3.1 流式“一读三算” + `>= 16 MiB` 三路并行 MD5 流水线 + `.sharlayan.tmp` 原子替换（`100%` `OriginMD5` / `VCD_ADLER32` / `ResultMD5` 全校验）；MicroSD 场景默认借用内置 SSD `~/.cache/sharlayan/staging` 暂存 `.zip`，并对合并产物执行单向 SSD 中转——阶段 A：SD 纯顺序读旧 `.dat`（零写入），双 MD5 校验通过后落盘 `staging/*.merged`；阶段 B：SSD 纯顺序回写 SD 侧 `.sharlayan.tmp`（零读取）+ `fsync` + 同盘原子 `rename` 后立即删除暂存，两阶段 SD 卡读写零重叠；合并前 `ssd_free < 单文件体积 + 2 GiB`（如 64 GB Steam Deck）或暂存与目标同盘时无感回退现有同盘 `.sharlayan.tmp` 流程，消除半双工读写抢占。
2. **「注重速度」（内置高速存储）/「注重效率」（MicroSD / 可移动闪存）（`Faster`）**：
   - **小文件保护**：源文件 `< 16 MiB`（含 `.exe`、`.index`、`ffxivgame.ver`）在打开补丁流前自动分流至「注重质量」方案的原子替换与全量 MD5 校验。
   - **单遍试探性 Phase 1 解码、`16 KiB` 脏区间合并与 `O(1)` 实时早停路由**：
     - 流式单遍解析 `.delta`（免二次解压 `.zip`）：未改动的恒等 `COPY` 窗口零源盘读取跳过；变更窗口利用 `256 KiB` `pread64` 缓存解码、强验窗口级 `VCD_ADLER32` 并按上限 `4 MiB` 合并相邻脏区间（Extent Coalescing）。
     - **尾部纯追加豁免（`win_start >= orig_size`）**：零旧字节备份开销，不计入覆写离散度与擦除块比例惩罚。
     - **原区间覆写 `O(1)` 路由（`win_start < orig_size` 及文件收缩截断尾段）**：仅用 4 个栈变量实时合并相邻窗口并去重统计命中的 `8 MiB` 闪存擦除块；一旦触发 `overwrite_extents > 512`（防 MicroSD FTL 随机写 RMW 悬崖）、脏擦除块覆盖比 `> 25%`（`RemovableFlash`）/ `> 30%`（`NvmeSsd` / `StandardSsd`）或超出全局共享内存配额（`InPlaceMemoryBudget`，多 worker 共享 `512 MiB` 硬上限），立即释放内存槽并平滑回退至恒定低内存的一读三算原子替换；遇到 `Adler-32` 或 `DeltaMD5` 损坏则严格 Fail-Closed 报错不静默回退。
   - **三条正确性与崩溃自愈铁律**：
     1. **防 `COPY` 先写后读**：Phase 1 将全部变更窗口解码进内存并显式关闭只读源句柄后，Phase 2 才可打开目标文件写入；`WIN_VCD_TARGET` 通过源盘只读基线叠加二分定位内存脏区间精确还原。
     2. **Undo Journal 先落盘**：Phase 2 先将原区间旧字节（含文件收缩时的截断尾段）流式写入 `<target>.sharlayan-journal.tmp`（含逐记录与整文件双层 CRC32 及 `SHARLAYAN_JNLEND` 尾标），完成 `fsync(journal) + fsync(parent_dir)` 后才执行 `pwrite64` 覆写与 `set_len`，目标文件 `fsync` 完成后才删除 journal；目标盘空间预检同步由 `~14 GiB` 降至 `~1.5 GiB`（`512 MiB` Journal 上限 + `1 GiB` 余量，适用于完整客户端；小体积客户端的小补丁余量见 §3.3「双盘空间预检余量分级」）。
     3. **恢复顺序写死**：版本检查、更新执行与校验入口**一律先递归执行残留 `.sharlayan-journal.tmp` 幂等回滚自愈（未写完尾标的不完整 journal 直接清理，完整 journal 逐字节还原至 V1 原文件与原长度）→ 再执行 `game/.sharlayan-step-tx.json` 跳级事务对账**。
3. **`VerifyIndex` 单表原子合并、私有双表封装互斥与两阶段优先回溯修复**：
   - 近期原地合并未校验记录收拢于同一个 `VerifyIndex`（`~/.cache/sharlayan/verify-cn-<hash>.json`，单次 `.tmp` + `fsync` + `rename` 原子落盘，彻底消除双表不一致与旧版 JSON 缓存丢失）：`entries`（已校验 `stat + MD5` 指纹）与 `recent_unverified`（`{ rel_path, patched_at, to_v3 }`）作为私有字段由模块封装锁死互斥（加载时亦自动执行互斥自愈）。
   - 凡经原地合并且跳过整文件 `ResultMD5` 的文件，调用 `VerifyIndex::record_inplace_skip_md5` 自动剔除 `entries` 旧指纹并写入 `recent_unverified`（`O(K)` 按近 `30` 天与最近 `5` 次 `to_v3` 版本自动裁剪；经校验通过、单文件修复或全量替换后自动晋升至 `entries` 并清除 `recent_unverified`）；`Fast` 校验绝不可能凭借 `stat` 元数据将未校验文件误判为干净。
   - 用户打开「游戏资源修复」时，若 `VerifyIndex` 中存在 `recent_unverified` 记录，菜单首位默认推荐 **Phase 1「近期更新定向修复」**（`O(K)` 过滤清单，仅对近期修改文件做全量 MD5 校验与 CDN `apppc` 单文件修复，秒级排查更新异常），全部通过后再按需引导执行 **Phase 2「完整资源修复」（全盘深度校验）**。

### 3.3 存储介质自适应调度器（Storage-Aware Scheduler）

通过解析 `/proc/mounts`（支持 `\040` 空格等八进制转义）并沿 `/sys/class/block/<dev>/slaves/*` 穿透 LUKS / LVM（`dm-*`）识别底层物理块设备特征，并与「整理方案」（内置高速盘 `注重质量 / 注重速度`、MicroSD `注重质量 / 注重效率`）联动：

| 介质类型与整理方案 | 识别特征 | 下载暂存目录 | 文件并发度 | I/O 与空间预检策略 |
| :--- | :--- | :--- | :--- | :--- |
| **MicroSD / USB 闪存 · 注重质量（默认）** | `mmcblk*`（`device/type != MMC`）或可移动 USB 闪存（`sd*`），方案为 `Better` | 内置 SSD 持久化缓存目录 `~/.cache/sharlayan/staging` | **严格单文件串行 (`concurrency = 1`)** | 8 MiB 顺序流式一读三算 + 并行 MD5；双盘同时预检：内置盘按待下载总体积 `peak` 校验（`ssd_free - peak <= 1 GiB` 阻断并提示切换至「注重效率」，`1 ~ 5 GiB` 提示偏紧），目标 SD 卡预检 `净增量 + max(最大 .dat, 13 GiB) + 1 GiB` |
| **MicroSD / USB 闪存 · 注重效率** | 同上，方案为 `Faster` | 目标 SD 卡同分区 `.sharlayan-staging` | **严格单文件串行 (`concurrency = 1`)** | 免占内置 SSD 空间与磨损，对 `>= 16 MiB` 文件执行单遍试探性原地合并 + Undo Journal（超离散度/比例阈值自动回退一读三算），目标盘空间预检降至 `暂存 + 净增量 + 512 MiB + 1 GiB` |
| **NVMe / 内置 SSD / 焊接 eMMC · 注重质量 / 注重速度** | `nvme*`、内置 `sd*`（`rotational == 0 && !removable`）或内置 eMMC（`mmcblk*` 且 `device/type == MMC`） | 游戏目录同分区 `.sharlayan-staging`（支持同盘原子 `rename` + 父目录 `fsync`） | **校验 `min(CPU, 8)` / 补丁水合 `min(CPU, 4)`** | 「注重质量」执行多核分桶三路并行一读三算（`~520 MiB/s`）；「注重速度」共享 `512 MiB` 全局内存配额执行试探性原地合并，适用于内置盘剩余空间不足 `14 GiB` 的低空间快速更新场景 |

- **双盘空间预检余量分级**：本地游戏树 `>= 512 MiB` 或本次补丁计划 `>= 128 MiB` 时视为完整客户端，按上表保留 `1 GiB` 安全余量；两者均低于阈值（小体积客户端 / 小补丁）时，暂存盘与目标盘余量放宽至 `64 MiB`，「注重效率 / 注重速度」的 Undo Journal 估算同步改为 `max(最大 .dat / 4, 4 MiB)`。该放宽仅适用于数百 MiB 级增量更新，不改变完整客户端 `1 GiB` 硬下限。
- **全局下载速率限制（`download_speed_limit_kbps`）**：
  - `LauncherConfig::download_speed_limit_kbps` 以 `kB/s` 为单位持久化（`0` 表示不限速）；流式下载器在读取网络分块时通过共享令牌桶（Token Bucket）平滑节流，在掌机边玩其他联机游戏或使用手机热点下载补丁时避免占满上/下行带宽。

---

## 4. 局域网手机辅助登录（LAN Companion Auth v2）架构与安全模型

针对掌机无物理键盘输入通行证账号、复杂静态密码与叨鱼动态密码的痛点，Sharlayan 设计了类 YouTube TV 体验的端到端加密多轮交互协议（`sharlayan-lan-auth` v2 + `web/` 前端工作区）：

### 4.1 最小暴露面、单设备锁与即用即毁

1. **按需开启与特定内网地址绑定**：默认不监听任何网络端口；仅在用户进入局域网辅助登录流程时优先绑定本机活动内网网卡地址 `<lan-ip>:0`（内核分配随机高端口），并对每条连接施加 `16` 并发槽上限（超出返 `503`）、`5s` 请求读取硬超时（超时返 `408 Request Timeout`，阻断 Slowloris 半开挂死）以及 `Host` / `Origin` / `Sec-Fetch-Site` 纵深校验。
2. **单客户端独占锁与防重放**：首个完成 `POST /pair/<token>/api/handshake` 的手机公钥将锁定当前会话；局域网内任何后续竞争设备尝试握手均直接返回 `409 Conflict`。加密通道在会话级维护 `12B` AEAD Nonce 已见集合拒绝重放帧，并通过互斥动作门禁保证终态凭据提交单次串行执行。
3. **即用即毁与内存擦除**：一旦认证完成、掌机端主动取消或达到 `180` 秒 TTL 倒计时，立即销毁 TCP Listener，并通过 `Zeroize` / `zeroizeBytes` 擦除双端内存中的私钥、会话密钥及明文密码缓冲。

### 4.2 光学指纹锚定、非安全上下文加密与威胁模型边界

1. **光学服务端公钥固定与静态资源完整性锚定（`#spk` + `#bh`）**：
   - 启动时 `sharlayan-lan-auth` 校验前端构建目录的 `sha256sums.txt` 清单（发布构建额外校验编译期嵌入的 `SHARLAYAN_LAN_DIST_SHA256` 总指纹，拒绝任何符号链接文件）并固化不可变内存快照，同时在 `index.html` 中注入构建期 SHA-384 子资源完整性（SRI `integrity`）属性。
   - 掌机屏幕二维码编码 `http://<lan-ip>:<port>/pair/<pair_token>#spk=<base64url(server_pk)>&bh=<base64url(bundle_sha256)>`（`128-bit` CSPRNG `pair_token` + 临时 `X25519` 服务端公钥 + 前端产物包 SHA-256 指纹）。
   - `#spk` 与 `#bh` 位于 URL Fragment，不会随 HTTP 请求行明文发送；前端在握手响应中同时比对服务端公钥指纹与 `bundleHash`，任一不一致立即中止并报致命安全错误。
2. **为什么不依赖浏览器 `window.crypto.subtle`**：
   - 手机扫码访问局域网私有 IP（如 `http://192.168.x.x:<port>`）在 iOS Safari 与 Android Chrome 中属于**非安全上下文（`window.isSecureContext === false`）**，`crypto.subtle` 会直接为 `undefined`（仅 CSPRNG `crypto.getRandomValues` 可用）。
   - 前端统一在独立包 `@sharlayan/lan-client` 中采用经审计的 `@noble/curves`、`@noble/hashes` 与 `@noble/ciphers` 完成密码学运算（内置兜底单页的手写 X25519/HKDF/ChaCha20-Poly1305 实现通过自动化测试与 `@noble` 共享 KAT 向量逐字节互证，并强制拒绝全零低阶共享密钥）。
3. **双向密钥与 4 位确认码（SAS）派生**：
   - 双端基于 `X25519` 共享密钥与完整转录 `(pair_token || client_pk || server_pk)` 通过 `HKDF-SHA256` 独立派生 `32B` 对称密钥 `K_enc` 与 **4 位数字确认码（SAS）**。
   - 在手机端发送加密 `confirm_sas` 之前，掌机服务端拒绝处理任何账号或密码动作（`403 Forbidden`）。
   - 后续所有 `/pair/<token>/api/action` 请求与响应均使用 `ChaCha20-Poly1305`（随机 `12B` Nonce + `16B` Poly1305 Tag）双向加密封装。
4. **威胁模型与残余风险明示**：
   - **已覆盖威胁**：完全防御同一 Wi-Fi 下的**被动流量窃听**（账号、密码、动态码全程经 `X25519 + ChaCha20-Poly1305` 加密且前向保密），并通过 `#spk` + 4 位 SAS 拦截针对密钥协商接口的中间人替换，通过 `sha256sums.txt` / `SHARLAYAN_LAN_DIST_SHA256` + `#bh` + SRI 拦截本机静态目录被篡改或子资源局部污染。
   - **已知残余风险（明文 HTTP 引导限制）**：由于局域网私有 IP 无法签发公共受信 TLS 证书，首屏 `GET /pair/<token>` HTML 引导文档本身经明文 HTTP 传输，且 `pair_token` 出现在首条 HTTP 请求行中：
     1. 具备局域网 ARP/DNS/网关劫持能力的**主动中间人**可在首包响应中直接替换整份 HTML/JS（剥离 SRI 与 `#bh` 校验逻辑后注入恶意采集脚本，同时在后台诚实代理握手使 SAS 照常一致）；
     2. 局域网嗅探者可在看到首条明文请求中的 `pair_token` 后抢跑发起 `/api/handshake`，利用单设备锁造成当前会话 `409 Conflict` 拒绝服务（需掌机重新生成二维码，无法窃取凭据）。
   - **使用建议**：局域网辅助输入适用于家庭/个人热点等受控网络；在机场、酒店等不可信开放公共 Wi-Fi 下，应优先使用**官方叨鱼 App 扫码登录**。

### 4.3 前端工作区分层、多阶段状态机与错误分级

前端采用 `pnpm workspace`（`web/`）将**协议密码学逻辑**与**视觉壳组件**彻底解耦，便于独立维护与手动微调 UI：

- **`@sharlayan/lan-client`（`web/packages/lan-client`）**：零 DOM 依赖的纯 TypeScript 包，封装 `X25519/HKDF/ChaCha20-Poly1305`、HTTP 传输与 `/api/meta` 断连探活、`LanAuthSession` 倒计时/防重入轮询状态机，以及同样走完整内存 AEAD 加解密的本地联调模拟器 `MockLanTransport`。
- **`lan-auth`（`web/lan-auth`）**：基于 `Web Components + WebJSX + UnoCSS`（无 Shadow DOM）的纯展示组件壳，由顶层 `main.tsx` 驱动 6 个正向阶段与两级错误处理：
  - **Stage `0`（确认验证码）**：完成握手后展示 4 位 SAS 确认码，用户核对掌机屏幕一致后放行。
  - **Stage `1`（账号输入）**：输入手机号/邮箱/盛趣通行证；后端自动预检 `getPushMessageStatus` 并尝试触发叨鱼一键推送，未开通推送则直达 Stage `3`。
  - **Stage `2`（叨鱼一键登录）**：展示推送确认码 `serialNum` 并自动轮询确认结果；支持随时取消推送或超时平滑回落至 Stage `3`。
  - **Stage `3`（密码 / 动态码输入）**：自动识别 6 位字母数字叨鱼动态密码与静态密码，配合隐藏 `username` 字段唤醒手机系统密码管理器自动填充。
  - **Stage `4`（额外验证无法直接登录提示）**：当静态密码触发盛趣额外安全验证或异地/设备风控（`need_secondary_otp`）时，不再跟进短信 OTP 输入，直接展示与掌机端一致的「无法登录」说明页，引导玩家改用叨鱼 App 扫码或 6 位动态密码登录。
  - **Stage `5`（登录完成）**：提示安全关闭网页，掌机端同步销毁临时端口并交接游戏启动。
  - **两级错误分流**：表单校验、密码/动态码输错（`retry_error`）与瞬时抖动归为 `recoverable` 页内错误，在当前表单内联提示且保留输入上下文；二维码过期/端口已关闭（`403`/`410`）、单设备锁冲突（`409`）、公钥指纹异常与倒计时归零归为 `fatal` 会话级错误，切入 Stage `-1` 错误页并隐藏返回按钮引导重新扫码。
  - **关键前端实现约束**：
    - **Light-DOM 双层 Diff 隔离（`src/render.ts`）**：无 Shadow DOM 的自定义元素若直接在 `this` 节点上调用 `applyDiff(this, ...)`，当父容器 `main.tsx` 再次执行 `applyDiff(stageHost, <x-stage-... prop={updated} />)` 时，WebJSX 会将外层标签的空 `children` 与内部 `__webjsx_props` 缓存冲突比对并清空整个 `innerHTML`（导致首次属性到达时白屏）。所有页面组件必须通过 `renderLightDom` 挂载到组件内部独立的 `display: contents` 容器节点。
    - **标签页临时密钥续持**：手机浏览器偶发下拉刷新时，若重新生成临时密钥对会触发服务端单设备锁 `409 Conflict`；`LanAuthSession` 将客户端临时私钥仅在当前标签页生命周期内暂存于 `sessionStorage`（键名绑定 `pair_token`），登录完成或标签页关闭即刻擦除。
- **静态产物挂载**：`sharlayan-lan-auth` 按 `SHARLAYAN_LAN_WEB_DIST` -> `<可执行文件同级>/lan-auth-dist` -> `<可执行文件同级>/web/lan-auth/dist` -> `$XDG_DATA_HOME/sharlayan/lan-auth` -> （仅 `debug_assertions` 开发构建）`./web/lan-auth/dist` -> `/usr/share/sharlayan/lan-auth` 顺序探测并校验 `sha256sums.txt` 后预读进不可变内存快照（支持 RemixIcon `.woff2`/`.woff`/`.ttf` 字体 MIME，拒绝任何符号链接与路径穿越），缺省时回退至内置单文件兜底页。

---

## 5. 7 吋掌机原生 GUI、手柄焦点图与零开销守护架构

### 5.1 零开销父子进程交接（Zero-Overhead Process Supervisor）

在掌机上运行《最终幻想 XIV》期间，如果启动器 GUI 窗口驻留在后台，其 `wgpu` Vulkan 交换链与纹理缓存不仅白占 `80~150 MB` 显存/内存，还可能在 `gamescope` 下引发多窗口焦点抢占。Sharlayan 采用双阶段进程模型（`crates/sharlayan-app/src/main.rs`）：

1. **轻量守护父进程（`sharlayan [gui]`）**：仅持有标准库栈内存（游戏运行期间实测常驻内存 **`~6.4 MB` RSS**、`0.0%` CPU），以 `--internal-gui-once <0600-handoff-path>` 拉起 GUI 子进程并阻塞等待。该参数是父子进程内部契约而非公开写文件入口：交接路径必须位于当前 euid 拥有的 `0700` 运行时目录（`$XDG_RUNTIME_DIR` 或 `$TMPDIR/sharlayan-runtime-<euid>`）内、文件名匹配 `sharlayan-handoff-*.json` 且不是符号链接，否则子进程直接拒绝启动。
2. **GUI 子进程（`iced 0.13` + `wgpu`）**：负责登录、资讯浏览、大区选择与补丁更新。当玩家按下 `[A] 启动游戏` 时，先用本地持久化会话向盛趣 CAS 换取**全新单次登录 `ticket`**，将启动参数写入 `0600` 权限临时交接文件后**进程 100% 退出**，彻底释放 GPU/Wayland/evdev 资源。
3. **交接与闭环回收**：父进程读取交接文件后**第一时间 `unlink` 删除磁盘文件**并擦除内存敏感凭据，拉起 Proton 内的瞬态 `SdoComBridge.exe` 与 `ffxiv_dx11.exe`；当玩家退出游戏后，父进程自动重新拉起 GUI 子进程（若玩家主动关闭启动器窗口则父进程直接退出）。

### 5.2 面向手工微调的模块化 UI 分层、静态字体子集与异步铁律

为适应 Bazzite 不可变系统（宿主机默认无 `systemd-devel`/`libudev.h` 及 GTK `.pc` 开发头文件）并保持极低耦合的可手改体验，GUI 选用纯 Rust 可离线编译的 `iced 0.13`：

- **职责切分（`crates/sharlayan-app/src/ui/`，交互与设计约定详见 [UI_CONVENTIONS.md](UI_CONVENTIONS.md)）**：
  - `theme.rs`：集中管理语义化 `PaletteTokens`（浅色默认态及底层保留的深色色板）、`960 × 540` 逻辑画布常量、统一 `174 × 60` 底栏右侧宽度（`START_BTN_WIDTH`）、字号阶梯、悬浮底栏阴影层，以及零布局位移 `outline-2 outline-offset-2 outline-accent` 包装器（`with_focus_outline`，恒定预留 `4px` 外扩边距防止焦点切换抖动）；
  - `mica.rs`：独立的 Windows 11 Mica / 磨砂亚克力材质与容器封装模块。启动加载、实时切换壁纸或窗口视口尺寸变化时，均经 `perform_blocking` 在后台线程按当前逻辑视口执行 `O(W × H)` 三趟分离滑动窗口高斯模糊、Rec.709 鲜艳度提亮、主题明度合成与防色带微噪点抖动，按画布空间坐标烘焙全部卡片表面（含 `news_list_compact`、`progress_bento`、`status_panel`、`pref_categories`、`pref_body` 与 `bottom_bar`），内部像素 `alpha = 255`（零锐利线条透底）并附带 `@2x` SDF 抗锯齿圆角与 `1px` 高光内描边；
  - `focus.rs`：纯函数实现的 2D 十字键/左摇杆焦点状态转移图（首次运行须知页、三模登录左栏与向导表单、新闻页 Bento 模块/`3×2` 快捷链接格/`Progress bento`、偏好设置双栏分类/`4×2` 壁纸网格/设置条目，以及底栏长按退出按钮与 `LT / RT` 扳机快捷跳转）；
  - `qr_render.rs`：高清无白边整数倍 RGBA 二维码渲染、活动轮播图 `680 × 266`（`@2x`）居中裁切与顶角 SDF 圆角遮罩，以及偏好设置 `306 × 172`（`@2x`）壁纸缩略图预降采样裁切（避免在显存内驻留 8 张 1080p 原图纹理）；
  - `views/mod.rs`：共享消息与状态枚举定义（含 `ControllerGlyphSet` Steam Deck / Xbox 双品牌单色线框及实心填充共 81 枚内嵌 SVG 图标，`SvgIcon::ALL`），以及 **`4x`（16 倍子像素）`resvg` 超采样图标光栅化缓存管线**（倍率按 `0.05x` 步进量化、锁外光栅化、上限 `512` 条有界缓存，绕开 `iced_wgpu` 内置 `svg` 硬编码 `FilterMode::Nearest` 导致的分数缩放锯齿断层）；
  - `views/{login,dashboard,preferences,bottom_bar}.rs`：零网络/磁盘副作用的纯视图渲染函数，分别承载首次运行《使用前须知》与三模登录页、双态新闻页（可滚动 `400×328` 列表 + 八态 `Progress bento`）与 Surge 风格四大区 `110.5×57` `World tile` 全服状态矩阵、四分类双栏偏好设置与浮动模态层（`Context menu`、5 键随机序列防误触重装弹窗、`gamescope` 路径输入弹窗），以及统一 `174×60` 右侧状态与左下角 `0.9s` 长按退出气泡（`Important ops tooltip`）的悬浮底栏；
  - `app.rs`：默认无边框全屏（`F11` 切换窗口模式）、自适应视口缩放、DMI 掌机品牌按键风格自动识别、客户端路径防污染自愈、壁纸实时重烘焙、长按退出计时器、下载暂停/恢复编排及进程退出交接。
- **内嵌静态 TrueType（`glyf`）字体子集**：
  - Bazzite / Fedora 系统自带的 `NotoSerifCJK-VF.ttc` 采用 OpenType `CFF2` 可变轮廓，`iced 0.13` 底层 `swash 0.1` 尚不支持光栅化 `CFF2`（会回退成豆腐块）；同时 Linux 中文字体普遍缺失独立斜体字重。
  - 项目内嵌两份轻量静态 `glyf` 字体子集：`NotoSerifSC-Bold-Subset.ttf`（SIL OFL 1.1，用于标题与底栏主按钮衬线粗体）与 `SharlayanSans-Italic-Subset.ttf`（Apache 2.0，由 `DroidSansFallbackFull.ttf` 经 14° 几何斜切生成，用于中文斜体排版）。
- **阻塞 I/O 线程隔离铁律（`perform_blocking`）**：未启用 `tokio` 时 `iced` 默认使用 `futures-executor` 线程池；若在 `Task::perform(async move { ... })` 内直接执行 `ureq` 同步 HTTP 请求或大文件校验，会占满执行器工作线程并饿死并发任务（例如首屏 Bootstrap 阻塞叨鱼二维码拉取）。所有同步网络/磁盘操作必须通过 `std::thread::spawn` + `oneshot::channel` 桥接，确保 UI 帧率与并发请求零阻塞。

### 5.3 纯 Rust Linux `evdev` 手柄导航、扳机防抖与输入框解耦

掌机环境（如搭载 `InputPlumber` 的 ROG Ally X）同时暴露物理 MCU、虚拟 Xbox 360 手柄、键鼠模拟（Lizard Mode）与陀螺仪等多个 `/dev/input/event*` 节点。`ui/gamepad.rs` 与 `ui/app.rs` 实施五重保障：

1. **精准设备指纹过滤**：仅挂载同时具备 `BTN_SOUTH`、`BTN_EAST`、有效 `ABS_X`/`ABS_Y` 量程且**不含键盘按键 `KEY_Q`** 的真实/虚拟手柄节点，排除键鼠复合模拟设备干扰。
2. **双摇杆与模拟扳机初始位置播种（`EVIOCGABS`）**：打开设备时立即读取左摇杆（`ABS_X/Y`，用于 Bento 模块间导航）、右摇杆（`ABS_RX/RY`，用于轮播图左右切换与新闻列表上下选行，支持 `320ms` 首延 + `125ms` 连发）及左右模拟扳机（`ABS_Z/ABS_BRAKE`、`ABS_RZ/ABS_GAS`，兼容数字 `BTN_TL2/TR2`）当前静态值并施加重入迟滞带，防止静态微偏误触发动作。
3. **按动作维度的跨节点 `45ms` 去重窗**：当物理设备与 `InputPlumber` 虚拟设备（`dev_fd` 不同）对**同一手柄动作**在 `45ms` 窗口内先后上报事件时自动合并，同时放行同一物理设备上的合法快速连按与交错按键，避免按一次十字键跳两格或吞键。
4. **`0ms` 即时切栏与端口即刻回收**：登录左栏上下切换零延迟即时生效，一旦离开「手机浏览器登录」或「虚拟键盘登录」的一键推送阶段，立即销毁 `LanAuthServer` 监听端口或取消远端推送。
5. **网格焦点与文本编辑态（`input_editing`）解耦**：虚拟键盘表单及偏好设置输入框中，方向键漫游到输入框仅高亮外部 `outline` 而不锁定内部文本光标（退出编辑态时通过 `iced::advanced::widget::operate` 执行全局 `UnfocusAllOperation` 清除整棵组件树内所有 `Focusable` 控件焦点，无需依赖特定页面的隐藏哨兵控件），直至按下 `A` 键或触屏点按输入框才进入编辑态，彻底避免桌面模式 Lizard Mode 映射的左方向键被空输入框吞掉导致无法退回左栏。

### 5.4 自适应视口缩放与非 `16:9` 适配状态

- **跨 DPI / 跨容器自适应缩放**：通过 `WINIT_X11_SCALE_FACTOR=1`（仅 `gamescope` 下）配合 `app_scale = min(os_logical_w / 960, os_logical_h / 540)`，消除 `gamescope` Xwayland 物理尺寸 EDID 引发的 `3.0x` 过缩放及 Steam 非全屏容器（如 `1280 × 800`）裁切；当视口比例偏离 `16:9`（例如 `16:10` 下逻辑视口为 `960 × 600`）时，`mica.rs`、`dashboard.rs`（`systemstat`）与 `preferences.rs`（`pref` 双栏）共享 `compute_upper_panel_dimensions`（`16:9` 为 `944 × 456`，`16:10` 为 `944 × 516`）按实际逻辑宽高 1:1 烘焙并布局卡片，零纵向纹理压缩。
- **已知待办**：登录页与首次运行须知页的部分安全区固定边距仍围绕标准 `16:9`（`960 × 540`）设定，在 `16:10` 掌机屏幕上纵向留白略有偏移。

---

## 6. Proton / SteamLinuxRuntime 容器挂载与路径环境自愈

在 Bazzite 掌机真机运行、Steam 自定义游戏模式与远程 SSH / `systemd --user` 调测场景下，`sharlayan-core` 与 `sharlayan-cn` 自动处理四类宿主环境差异：

1. **外置 MicroSD 卡容器挂载（`STEAM_COMPAT_MOUNTS`）**：当 `sharlayan` 安装于内置 SSD（如 `~/.local/opt/sharlayan`）而客户端与 Prefix 位于外置存储（`/run/media/<user>/<uuid>/...` 或 `/var/mnt/...`）时，自动向 `SteamLinuxRuntime_4`（`pressure-vessel`）注入外置挂载根路径，防止容器内找不到游戏目录。
2. **图形会话环境变量自愈**：当通过无头终端或用户级服务启动且缺失 `DISPLAY`、`WAYLAND_DISPLAY` 或 KDE Wayland 动态生成的 `XAUTHORITY`（`/run/user/1000/xauth_*`）时，自动从活跃的 `gamescope` / `plasmashell` / `steam` 进程环境中补齐，避免 Wine X11/Wayland 静默建窗失败。
3. **Steam Gaming Mode 与桌面模式双态外链路由**：自动检测 `SteamDeck=1` / `SteamTenfoot=1` / `GAMESCOPE_WAYLAND_DISPLAY`；在大屏幕游戏模式下通过 `steam steam://openurl/<url>` 唤起内嵌 Steam WebView、通过 `steam steam://open/keyboard` 弹出掌机屏幕键盘；在桌面模式下则自动回退至 `xdg-open`。
4. **Steam 自定义游戏空 `STEAM_COMPAT_DATA_PATH` 防污染与自愈（`discover_cn_client_root`）**：将 `sharlayan` 添加为非 Steam 自定义游戏启动时，Steam 会注入指向空白 `compatdata/<shortcut_appid>` 的环境变量。启动器在采信环境变量或持久化 `config.json` 前严格校验客户端特征文件（`game/ffxiv_dx11.exe`、`LocalVersion3.xml`、`ffxivgame.ver`），优先识别顶层 `game/` 与 `sdo/` 目录（避免被盛趣根目录壳版本 `LocalVersion3.xml` 误剥离父路径），并自动扫描已配置 `compat_data_path` 下的 `FF14` 与 `Program Files/上海数龙科技有限公司/最终幻想XIV` 自愈历史路径。

### 6.1 无官方客户端独立运行目录、逻辑分区探测与兼容层管理架构

为彻底摆脱对盛趣官方安装器的依赖，同时无侵入兼容 XIVLauncher CN 等外部已有客户端，配置文件与登录会话继续遵循 XDG 规范（`~/.config/sharlayan/config.json`、`~/.local/share/sharlayan/session-cn.json`），而运行时环境与游戏二进制统一收敛至 `~/.sharlayan/`：

```text
~/.sharlayan/
├── prefix/                     # Sharlayan 自管 Proton Prefix（自动初始化，独立于 Steam 随机 AppID）
│   └── pfx/drive_c/
│       ├── FF14Compat/         # 自动生成的兼容 SdoLoginComServer.tlb 与 SdoComBridge.exe
│       └── FF14/               # Wine 视角固定纯英文根 C:\FF14
│           ├── sdo  -> ~/.sharlayan/sdo
│           └── game -> ~/.sharlayan/game_bin
├── sdo/                        # 从盛趣 791000814/8821 清单免签独立拉取的原版 sdologin 组件 (~15 MB)
└── game_bin                    # 纯 game 目录粒度（含 ffxiv_dx11.exe、sqpack/、ffxivgame.ver）
```

1. **两条安装/接入路径与安全边界**：
   - **从零全量安装**：默认直接下载至实体目录 `~/.sharlayan/game_bin`；若用户选择安装至独立逻辑分区（`<mount>/.sharlayan/game_bin`）或自定义目录，则将 `~/.sharlayan/game_bin` 建为指向目标目录的软链接。
   - **关联已有客户端（`discover_external_cn_game_dirs`）**：自动扫描 `~/.xlcore_cn/ffxiv`、Flatpak 版 XIVLauncher CN 与本地 Wine 前缀，支持在「偏好设置 -> 存储位置」中一键关联；由于 `sdo/` 由 `~/.sharlayan/sdo` 独立提供并在 Prefix 内拼装为 `C:\FF14\{game,sdo}`，无需向外部客户端目录写入任何盛趣壳文件。
   - **迁移与重装防误删保护**：当已安装客户端切换至新空目录时，启动器询问「迁移现有游戏文件（同分区 `rename` / 跨分区流式拷贝）」或「仅切换路径并重新下载」；触发 5 键防误触「重新安装游戏」时，仅清理受管 `.sharlayan/game_bin` 目录——若当前关联的是外部启动器目录，仅解除软链切回用户目录，**绝不删除外部客户端原文件**。
2. **逻辑分区去重与文件系统过滤（`discover_partition_volumes`）**：
   - 解析 `/proc/mounts` 中位于 `/run/media/*`、`/var/mnt/*`、`/mnt/*`、`/media/*` 的真实块设备挂载点，通过 POSIX `statvfs` 的 `f_fsid` 与底层 `/dev/*` 块设备号双重去重（防止 Bazzite Btrfs 多子卷重复列出同一存储池，且自动排除与 `$HOME` 共池的子卷）；
   - 强制过滤只读挂载与 `vfat` / `msdos`（FAT32 单文件 `4 GiB - 1` 上限会导致 `sqpack` `.dat` 写入失败），并在目标介质为 `RemovableFlash`（MicroSD）时开放 `SD 卡直接写入` 回退开关。
3. **轻量级 Proton 版本发现与无损兼容层修复（`sharlayan-core::proton`）**：
   - `discover_all_installed_protons` 自动扫描各 Steam 根目录下的官方 `steamapps/common/Proton*` 与社区 `compatibilitytools.d/*`（`GE-Proton*`、`Proton-CachyOS` 等），支持「自动」与显式锁定版本；
   - 「兼容层修复」在目标 Prefix 内调用 `wineboot -u` 修复注册表与系统 DLL 软链，完整保留 `pfx/drive_c/users/steamuser/Documents/My Games/FINAL FANTASY XIV` 下的角色本地宏、热键栏与界面布局配置。
4. **DMI 掌机品牌识别（`ControllerPromptStyle::detect_default_for_host`）**：
   - 首次启动只读解析 `/sys/devices/virtual/dmi/id/{product_name,board_name,product_family,sys_vendor}`：ROG Ally / Ally X（`RC71L`/`RC72L`）、Legion Go、MSI Claw、AYANEO、OneXPlayer、GPD 默认启用 `Xbox Controller` 线框按键图标，Steam Deck（`Jupiter`/`Galileo`）及通用桌面默认启用 `Steam Deck / Steam Controller` 图标，玩家可随时在「偏好设置 -> 个性化」中手动覆盖。
