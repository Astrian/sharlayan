# Sharlayan 系统架构设计

## 1. 设计目标与约束

1. **掌机优先（Handheld-First）**：针对 Bazzite（Fedora Atomic）与 Steam Gaming Mode (`gamescope`) 优化，适配 7 吋 1080p 高 PPI 屏幕与标准 Xbox/Steam 手柄输入。
2. **纯粹合规倾向（Clean Room & Zero Injection）**：无插件加载器、无内存读写、不篡改游戏目录内任何官方二进制文件。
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
│  - 按需绑定随机高端口         │ │  - 7" 1080p 高缩放比手柄交互    │
│  - 一次性 Token + #spk 锚定   │◄┤  - 双二维码登录与 4 位 SAS 核对 │
│  - 单客户端握手锁 (409 拦截)  │ │  - CLI / 原生 GUI 统一状态驱动  │
│  - 多轮 AEAD 加密会话路由     │ └─────────────────┬───────────────┘
└───────────────┬───────────────┘                   │
                │                 ┌─────────────────▼───────────────┐
                │                 │         sharlayan-core          │
                │                 │  - RegionProvider / Auth / Patch│
                │                 │  - 存储介质探测 (NVMe / MicroSD)│
                │                 │  - Proton & Runtime 自动探测器  │
                │                 └─────────────────┬───────────────┘
                └─────────────────┬─────────────────┘
                                  ▼
┌───────────────────────────────────────────────────────────────────┐
│                    sharlayan-cn (国服盛趣实现)                    │
│  - 区服获取：解析 server.json，实时展示四大区状态并生成启动参数   │
│  - 版本规划：解析 LocalVersion3.xml / ffxivgame.ver / ver2.dat    │
│              使用最短路径算法规划跳版本更新链                     │
│  - 流式更新引擎：HTTP 分片断点续传 -> 内存流式一读三算管道        │
│                  (Old MD5 + XDelta3 Decode + New MD5 同步完成)    │
│  - 快速校验索引：维护 (inode, size, mtime_nsec, md5) 秒级排障     │
│  - CAS 认证与 LAN 桥接：扫码、叨鱼一键推送、动态码、二次验证保护  │
│  - 登录与 COM 交接：管理独立 .tlb 注册 + Proton Prefix 内桥接工具 │
└───────────────────────────────────────────────────────────────────┘
```

---

## 3. 高性能更新与校验引擎设计细节

### 3.1 流式“一读三算”零回读管道（Streaming Tee Pipeline）

官方更新器处理单个 2GB `.dat` 文件通常产生约 `6GB 读 + 2GB 写` 的磁盘流量。Sharlayan 将其压缩为极限的 `2GB 读 + 2GB 写`：

1. 打开旧文件顺序读取流（配置 8MB Buffer，Linux 下调用 `posix_fadvise(..., POSIX_FADV_SEQUENTIAL)` 提示内核预读）。
2. 读取块在内存中分流（Tee）：
   - 一路进入 `OldFileMd5Hasher`；
   - 一路作为 Source Window 喂给流式 `XDelta3` 解码器。
3. 解码器产出的新文件数据块在写入临时文件 `.sharlayan.tmp` 前，同步喂给 `NewFileMd5Hasher`。
4. 流结束时立即比对 `OldFileMd5` 与 `NewFileMd5`：
   - 校验全部通过 -> `fsync` 临时文件 -> 原子 `rename` 替换目标文件 -> 同步写入本地快速校验元数据缓存；
   - 任一校验不匹配 -> 立即删除 `.sharlayan.tmp`，保留原文件完好无损，并将该文件标记为需单独全量重拉修复。

### 3.2 存储介质自适应调度器（Storage-Aware Scheduler）

通过解析文件所在挂载点对应的块设备 `/sys/block/<dev>/` 特征识别介质：

| 介质类型 | 识别特征 | 下载暂存目录 | 文件并发度 | I/O 策略 |
| :--- | :--- | :--- | :--- | :--- |
| **MicroSD / USB 闪存** | `mmcblk*` 或外置 USB 存储 | 内存 `/tmp/sharlayan-dl`（避免卡上读写打架） | **严格单文件串行 (`concurrency = 1`)** | 8MB 顺序流式读写，网络预拉取下一分包驻留内存（上限受控于可用 RAM） |
| **NVMe / 内置 SSD** | `nvme*` 且 `rotational == 0` | 游戏目录同分区暂存（支持原子移动） | **多核并发 (`concurrency = min(CPU核数, 8)`)** | 多文件并行计算 MD5 与并行应用补丁，充分跑满 PCIe 带宽与多核 SIMD |
| **Btrfs 分区（可选增强）** | `statfs` 识别 `BTRFS_SUPER_MAGIC` | 同子卷暂存 | 同底座介质 | 支持 `FICLONE` reflink 快照备份与秒级无损回滚 |

---

## 4. 局域网手机辅助登录（LAN Companion Auth v2）架构与安全模型

针对掌机无物理键盘输入通行证账号、复杂静态密码与叨鱼动态密码的痛点，Sharlayan 设计了类 YouTube TV 体验的端到端加密多轮交互协议（`sharlayan-lan-auth` v2 + `web/` 前端工作区）：

### 4.1 最小暴露面、单设备锁与即用即毁

1. **按需开启**：默认不监听任何网络端口；仅在用户进入局域网辅助登录流程时绑定 `0.0.0.0:0`（内核分配随机高端口）。
2. **单客户端独占锁**：首个完成 `POST /pair/<token>/api/handshake` 的手机公钥将锁定当前会话；局域网内任何后续竞争设备尝试握手均直接返回 `409 Conflict`。
3. **即用即毁与内存擦除**：一旦认证完成、掌机端主动取消或达到 `180` 秒 TTL 倒计时，立即销毁 TCP Listener，并通过 `Zeroize` / `zeroizeBytes` 擦除双端内存中的私钥、会话密钥及明文密码缓冲。

### 4.2 光学公钥固定与非安全上下文端到端加密

1. **光学公钥固定（Optical Key Pinning）**：
   - 掌机屏幕二维码编码 `http://<lan-ip>:<port>/pair/<pair_token>#spk=<base64url(server_pk)>`（`128-bit` CSPRNG `pair_token` + 临时 `X25519` 服务端公钥）。
   - `#spk` 位于 URL Fragment，不会随 HTTP 请求行明文发送；前端在握手响应中比对服务端公钥指纹，若不一致立即中止并报致命安全错误。
2. **为什么不依赖浏览器 `window.crypto.subtle`**：
   - 手机扫码访问局域网私有 IP（如 `http://192.168.x.x:<port>`）在 iOS Safari 与 Android Chrome 中属于**非安全上下文（`window.isSecureContext === false`）**，`crypto.subtle` 会直接为 `undefined`（仅 CSPRNG `crypto.getRandomValues` 可用）。
   - 前端统一在独立包 `@sharlayan/lan-client` 中采用经审计的 `@noble/curves`、`@noble/hashes` 与 `@noble/ciphers` 完成密码学运算。
3. **双向密钥与 4 位确认码（SAS）派生**：
   - 双端基于 `X25519` 共享密钥与完整转录 `(pair_token || client_pk || server_pk)` 通过 `HKDF-SHA256` 独立派生 `32B` 对称密钥 `K_enc` 与 **4 位数字确认码（SAS）**。
   - 在手机端发送加密 `confirm_sas` 之前，掌机服务端拒绝处理任何账号或密码动作（`403 Forbidden`）。
   - 后续所有 `/pair/<token>/api/action` 请求与响应均使用 `ChaCha20-Poly1305`（随机 `12B` Nonce + `16B` Poly1305 Tag）双向加密封装。

### 4.3 前端工作区分层、多阶段状态机与错误分级

前端采用 `pnpm workspace`（`web/`）将**协议密码学逻辑**与**视觉壳组件**彻底解耦，便于独立维护与手动微调 UI：

- **`@sharlayan/lan-client`（`web/packages/lan-client`）**：零 DOM 依赖的纯 TypeScript 包，封装 `X25519/HKDF/ChaCha20-Poly1305`、HTTP 传输与 `/api/meta` 断连探活、`LanAuthSession` 倒计时/防重入轮询状态机，以及同样走完整内存 AEAD 加解密的本地联调模拟器 `MockLanTransport`。
- **`lan-auth`（`web/lan-auth`）**：基于 `Web Components + WebJSX + UnoCSS`（无 Shadow DOM）的纯展示组件壳，由顶层 `main.tsx` 驱动 6 个正向阶段与两级错误处理：
  - **Stage `0`（确认验证码）**：完成握手后展示 4 位 SAS 确认码，用户核对掌机屏幕一致后放行。
  - **Stage `1`（账号输入）**：输入手机号/邮箱/盛趣通行证；后端自动预检 `getPushMessageStatus` 并尝试触发叨鱼一键推送，未开通推送则直达 Stage `3`。
  - **Stage `2`（叨鱼一键登录）**：展示推送确认码 `serialNum` 并自动轮询确认结果；支持随时取消推送或超时平滑回落至 Stage `3`。
  - **Stage `3`（密码 / 动态码输入）**：自动识别 6 位字母数字叨鱼动态密码与静态密码，配合隐藏 `username` 字段唤醒手机系统密码管理器自动填充。
  - **Stage `4`（异地/新设备保护二次验证）**：当静态密码触发盛趣安全保护（`need_secondary_otp`）时，收集 6 位叨鱼动态密码完成二阶段校验。
  - **Stage `5`（登录完成）**：提示安全关闭网页，掌机端同步销毁临时端口并交接游戏启动。
  - **两级错误分流**：表单校验、密码/动态码输错（`retry_error`）与瞬时抖动归为 `recoverable` 页内错误，在当前表单内联提示且保留输入上下文；二维码过期/端口已关闭（`403`/`410`）、单设备锁冲突（`409`）、公钥指纹异常与倒计时归零归为 `fatal` 会话级错误，切入 Stage `-1` 错误页并隐藏返回按钮引导重新扫码。
- **静态产物挂载**：`sharlayan-lan-auth` 按 `SHARLAYAN_LAN_WEB_DIST` -> `web/lan-auth/dist` -> `/usr/share/sharlayan/lan-auth` 顺序加载静态资源（含严格路径穿越拦截与大小限制），缺省时回退至内置单文件兜底页。
