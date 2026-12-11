# 国服《最终幻想 XIV》盛趣 V3 启动与更新协议规范

> 本文档基于真机（Bazzite 桌面端与 ROG Ally X 掌机端）已安装的盛趣官方 V3 客户端（`7.57` -> `7.58` 实测升级验证）公开配置与前端脚本（`LauncherSkin3.0/js/`、`Launcher3Configs/`）只读勘探整理，不含任何用户私有凭据。

---

## 1. 核心应用与分支标识

盛趣 V3 启动器将**启动器前置壳更新**与**游戏本体更新**拆分为两个独立分支：

| 角色 | Launcher ID | App / Game ID | Branch ID | Zone Code (`LocalVersion3.xml`) |
| :--- | :--- | :--- | :--- | :--- |
| 前置启动器壳 (`FFXIVBootV3`) | `20` | `791000814` | `8821` | `zone791000814_8821_v3` |
| 游戏本体 (`ffxiv_dx11.exe`) | `20` | `100001900` | `8847` | `zone100001900_8847_v3` |

- `sdoLoginConfig.json` 核心字段：
  ```json
  {
      "app_id": 791000814,
      "app_name": "LauncherV3",
      "app_ver": "0.0.0.1",
      "area_id": 1,
      "group_id": 1,
      "css_id": "ff",
      "callback_url": "http://www.sdo.com",
      "game_id": 100001900,
      "support": 1
  }
  ```
- **注意（Wine 代码页兼容）**：官方组件存在用窄字符 ANSI 路径读取配置文件的逻辑，独立 Proton Prefix 内建议统一将客户端目录挂载或软链至纯英文路径（如 `C:\FF14`），避免 ANSI 1252 代码页下中文路径解析失败。

---

## 2. 大区列表与游戏启动参数组装

### 2.1 大区与服务器路由接口 (`server.json`)

- **主 CDN 地址**：
  `https://v3launcher.jijiagames.com/v3launcher/server/100001900/8847/server.json`
- **备用流量域名规则**（见 `NewVersionCenter.ini`，仅对 URL Host 段精确替换，主域名连接、读取或解析失败时自动回退）：
  - `v3launcher.jijiagames.com` -> `v3launchertraffic1.jijiagames.com`
  - `ff.autopatch.sdo.com` -> `fftraffic1.jijiagames.com`
  - `ff14.jijiagames.com` -> `ff14traffic1.jijiagames.com`

返回 JSON 结构中 `data.areaInfos[].subArea[]` 包含国服四大区实时开放状态（`id` 兼容字符串与整数类型，开放态优先读取 `open`，缺失时兼容 `state` 字段，`1` 表示开放）与启动参数字典 `meta`（序列化 JSON 字符串，值兼容字符串与数字/布尔标量）：

| 大区名称 | `subArea.id` / `AreaID` | `Dev.LobbyHost01` | `Dev.LobbyPort01` | `Dev.GMServerHost` | `Dev.SaveDataBankHost` |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **豆豆柴** | `8` | `ffxivlobby08.ff14.sdo.com` | `54994` | `ffxivgm08.ff14.sdo.com` | `ffxivsdb08.ff14.sdo.com` |
| **莫古力** | `6` | `ffxivlobby05.ff14.sdo.com` | `54994` | `ffxivgm05.ff14.sdo.com` | `ffxivsdb05.ff14.sdo.com` |
| **猫小胖** | `7` | `ffxivlobby07.ff14.sdo.com` | `54994` | `ffxivgm07.ff14.sdo.com` | `ffxivsdb07.ff14.sdo.com` |
| **陆行鸟** | `1` | `ffxivlobby01.ff14.sdo.com` | `54994` | `ffxivgm01.ff14.sdo.com` | `ffxivsdb01.ff14.sdo.com` |

> 注：莫古力大区 `AreaID` 为 `6`，而 Lobby/GM/SDB 域名编号为 `05`，必须以 `server.json` 动态下发的 `meta` 字段为准，不可硬编码拼接。
>
> **国服 `7.58`（2026-12-03 维护后）统一大区入口现象与合规约定**：自该次更新起，无论启动参数传入哪个大区的 Lobby，进入游戏后服务器列表均直接展示全部 28 个服务器（客户端 `sqpack` 内 `WorldDCGroupType` 表被统一设为 `101`），因此不再强制要求在启动器主界面前置切换大区才能跨区游玩（仅保留大区作为底层 Lobby 路由与维护态探测依据）。尽管社区存在通过锁死或修补内部 CSV 恢复游戏内大区折叠的做法，**Sharlayan 严格恪守不干涉红线，绝不提供任何修改 `sqpack`（`.dat`/`.index`）内部文件的补丁工具**。

### 2.2 `ffxiv_dx11.exe` 命令行参数拼接规则

对照 `Launcher_V3_Custom_Handle.js`（`startGame` 函数）：
将所选大区的 `meta` JSON 解析为键值对，按 `key=value` 以空格连接（若值为空字符串则仅保留 `key`），直接作为参数传递给 `game\ffxiv_dx11.exe`：

```text
AppID=100001900 AreaID=8 AreaOrder=1 AreaPatch=ffxivpatch08.ff14.sdo.com DEV.MaxEntitledExpansionID=1 DXver=9 Dev.GMServerHost=ffxivgm08.ff14.sdo.com Dev.LobbyHost01=ffxivlobby08.ff14.sdo.com Dev.LobbyPort01=54994 Dev.SaveDataBankHost=ffxivsdb08.ff14.sdo.com attribute_bit_map=4 resetConfig=0
```

---

## 3. 盛趣 V3 新版本中心 (`NewVersionCenter`) 更新与校验体系

国服 V3 客户端已迁移至盛趣统一版本中心，不再使用早期国际服单纯的 `ZiPatch` 流程。

### 3.1 本地版本记录文件

1. **SE 原生版本号**：`game/ffxivgame.ver`（纯文本，例如 `2026.10.06.0000.0000`）。
2. **V3 版本记录**：`game/LocalVersion3.xml`：
   ```xml
   <?xmlversion="1.0"encoding="utf-8"?><Root><zone100001900_8847_v3>{"product_name":"zone100001900_8847_v3","version":{"v":"0.0.0.30","view":"2026.10.06.0000.0000_7.57"}}</zone100001900_8847_v3></Root>
   ```
   *(注：官方生成的 XML 头无空格 `<?xmlversion="1.0"encoding="utf-8"?>`，解析器需兼容该非标头部！)*
3. **V2/SE 版本到 V3 版本号映射表**：
   `https://ff.autopatch.sdo.com/v3launcher/mapping/v2v3Check.json`
   当本地 `ffxivgame.ver` 与 `LocalVersion3.xml` 不一致时，用于对齐映射 V3 内部递增版本号（如 `0.0.0.30`）。

### 3.2 远程增量补丁清单 (`ver2.dat`)

- **请求 URL**：
  `https://v3launcher.jijiagames.com/v3launcher/build/ver2data/100001900/8847/-1/ver2.dat`
- **格式**：UTF-8 明文 JSON：
  - `baseUrl` / `backupBaseUrl`：`https://ff14.jijiagames.com/v3client/build/100001900/8847/diff`
  - `areas[0]`：定义当前允许的最低可增量更新版本 `min`（如 `0.0.0.19`）、当前必须达到的正式版本 `must`（如 `0.0.0.30`）、最大版本 `max`、后台预下载目标版本 `back`。Sharlayan 仅解析 `min` / `must` 驱动更新决策；`max` 与 `back` 由 serde 容忍但**不解析、不保留**（不执行后台静默预下载，更新目标严格对齐 `must`）。
  - `packages[]`：有向图形式的补丁包边列表（支持跳版本合并包，如 `0.0.0.9 -> 0.0.0.11`）：
    - `from`：起始版本
    - `to`：目标版本
    - `versionView`：展示版本号（如 `2026.10.06.0000.0000_7.57`）
    - `fileListUrl`：该补丁包的子文件清单相对路径（拼接 `baseUrl + fileListUrl`），如 `/0.0.0.29-0.0.0.30-.../100001900_0.0.0.29-0.0.0.30_FileList.dat`
    - `md5`：`FileList.dat` 的大写十六进制 MD5 校验值
- **差分算法配置**（见 `game/Launcher3Configs/LauncherConfig.xml`）：
  - 执行模块：`UpdaterPList.dll`
  - 差分合并算法：`XDelta3WrapFactory.dll`（标准 VCDIFF / `xdelta3`）

### 3.3 全量文件校验与首次下载清单

- **全文件清单 URL**：
  `https://v3launcher.jijiagames.com/v3launcher/build/100001900/8847/client-all-files-list/client_all_files_list.dat`（前置壳分支对应 `https://ff.autopatch.sdo.com/v3launcher/build/791000814/8821/client-all-files-list/client_all_files_list.dat`）
  - 首行头部：`<apppc_base_url>/<build_num>|<app_id>|<v3_ver>`
  - 文件条目：`<rel_win_path>|<size_bytes>|<UPPER_HEX_MD5>`（例如 `game\ffxiv_dx11.exe|51961600|...` 或 `Launcher3Update\LauncherSkin3.0\images\m_def.jpg|119260|...`）
  - **`apppc` 单文件 CDN 地址映射规则**（对照 `ClientAllFilesCheck.dll`）：将 `"{app_id}_{v3_ver}_{rel_win_path}"`（保留反斜杠 `\`）编码为 **UTF-16LE** 字节流并计算 **32 位大写十六进制 MD5** 作为远端文件名，拼接为 `<apppc_base_url>/<parent_dir_slash><UPPER_MD5_UTF16LE>`（其中 `791000814` 分支运行于 `No Auth` 直连模式，`100001900` 分支叠加下方 `v3ctrl.xml` 防盗链签名）。
- **最新 `LocalVersion3.xml` 模板 URL**：
  `https://v3launcher.jijiagames.com/v3launcher/build/100001900/8847/client-all-files-list/LocalVersion3.xml`
- **零官方启动器从零全量安装流程约定（规划落地中）**：
  由于 `791000814/8821` 与 `100001900/8847` 两份 `client_all_files_list.dat` 已完整覆盖运行时所需的 `sdo/sdologin/*` 组件与全部 `game/*` 客户端文件（约 `110 GiB`），Sharlayan 可在不安装官方盛趣启动器的纯净系统（如 `bazzite-deck`）中直接完成从零安装：
  1. 预检目标分区剩余可用空间（`statvfs >= 115 GiB`）；
  2. 从 `791000814/8821` 清单免签拉取 `sdo/sdologin/` 登录组件文件；
  3. 从 `100001900/8847` 清单走 `v3ctrl.xml` Type 2 签名 + HTTP `Range` 断点续传流式拉取全部 `game/*` 文件并同步校验写入 `VerifyIndex`；
  4. 所有数据文件校验落盘后，最后原子写入 `game/ffxivgame.ver` 与 `game/LocalVersion3.xml`，随后由 `prepare_prefix_compat` 自动生成独立 `.tlb` 与 `SdoComBridge.exe`。

### 3.4 CDN 防盗链鉴权签名 (`v3ctrl.xml` / `CDNAuth`)

直接裸连 `ff14.jijiagames.com/v3client/...` 下载 `FileList.dat`、增量 `.zip` 或单文件修复资源会返回 `HTTP 403`。`NewVersionCenter.dll` 的鉴权流程如下：

1. 拉取控制配置：`https://downloader.dorado.sdo.com/v3launcher/100001900/v3ctrl.xml`（GBK XML 声明，正文为十六进制密文；前置壳鉴权配置对应 `CN_LAUNCHER_SHELL_AUTH_ID = 791000827`）。
2. 使用 `NewVersionCenter.dll` 内置的 1024-bit RSA 公钥（`e = 65537`，PKCS#1 v1.5 Type-1 公钥解封）还原精确属性匹配 `<game gameid="100001900">`（或 `791000827`）块下的 `<client><md5key>`、`<server-let><md5key>` 与 `<referer><value2>`：
   - 校验两段 `md5key` 均为纯 ASCII 且长度 `>= 16` 后按字节拼接鉴权盐值：`cdn_key = client_md5key[..16] + server_let_md5key[len-16..]`（内存 `Zeroizing` 保护，严禁写入日志或版本库）。
3. 按 `<iplist type="...">` 对目标 `<origin><url_path>` 进行网宿 CDN 时间戳签名并附带 `Referer` 请求头：
   - **Type 2（当前国服启用）**：`hex_ts = lower_hex(unix_epoch_sec)`，`sig = lower_hex(MD5(cdn_key + url_path + hex_ts))`，签名 URL 为 `<origin>/<sig>/<hex_ts><url_path>`。
   - **Type 1（备用格式）**：`ym_ts = UTC+8 "%Y%m%d%H%M"`，`sig = lower_hex(MD5(cdn_key + ym_ts + url_path))`，签名 URL 为 `<origin>/<ym_ts>/<sig><url_path>`。
   - **Fail-Closed**：遇到未识别的 `<iplist type>` 时直接报错拒绝签名，绝不回退为未签名 URL（避免静默绕过 CDN 防盗链）。

### 3.5 增量 `.zip` 包内结构与 `patch_delta_direct.dat`

- `*_FileList.dat` 为 UTF-8 JSON，给出该跳补丁的一个或多个标准 Deflate/Store `.zip` 包路径、字节大小与大写 MD5。
- `.zip` 根目录包含 `patch_delta_direct.dat`（`<XMLROOT>`），内部子表包括：
  - `<DeltaPathInfo>` / `<OriginMD5Info>` / `<ResultMD5Info>`：使用 `xdelta3`（RFC 3284 VCDIFF + `VCD_ADLER32 (0x04)` 窗口校验和）对本地旧文件做差分合并，包内路径形如 `Pkg\game\...\*.delta`。
  - `<NewPathInfo>` / `<NewMD5Info>`：整包新增或替换文件（`Pkg\game\...`）。
  - `<EmptyPathInfo>` / `<DelPathInfo>`：空文件占位与废弃旧文件清理。
- **掉电安全提交顺序与 MD5 fail-closed 约束**：
  - `DeltaPathInfo` 条目必须具备有效的 `OriginMD5Info` 与 `ResultMD5Info`（若存在 `DeltaMD5Info` 则在读取 `.delta` 流时同步校验），`NewPathInfo` 条目必须具备有效的 `NewMD5Info`，缺失或校验失败直接中止，严禁写入未校验文件。
  - 当单跳补丁包含多个 `.zip` 分卷时，**版本标记延迟提交在整个跳（Step）级别生效并通过预写式提交日志保证事务原子性**：必须先完成该跳全部 `.zip` 分卷中所有普通数据文件的流式合并、`.sharlayan.tmp -> fsync -> rename -> fsync(parent_dir)` 原子替换与废弃文件清理，随后先写入预写式事务日志 `game/.sharlayan-step-tx.json`，再依次落盘 `game/ffxivgame.ver` 与 `game/LocalVersion3.xml`，全部成功落盘后才清除 `game/.sharlayan-step-tx.json`。版本规划时绝不用更新的 `ffxivgame.ver` 覆盖较旧的 `LocalVersion3.xml`，且在检测到残留事务日志时自动回退至 `from_v3` 幂等重放，杜绝 `LocalVersion3.xml` 写入失败后误判“已最新”。

---

## 4. 国服账号认证与跨进程 COM 交接机制

### 4.1 运行时调用链

国服 `ffxiv_dx11.exe`（64 位）并非仅靠命令行 `TestSID` 完成认证，而是在启动初期执行以下调用链：

```text
64位 game\ffxiv_dx11.exe
  └─> 加载官方 sdo\sdologin\sdologinentry64.dll
        └─> 跨进程 COM 激活 (CLSCTX_LOCAL_SERVER)
              ├─ CLSID:   {68C8BEE0-C553-4DD2-8E52-FBF43BCF3C27}
              ├─ IID:     {624F0AE9-323D-497F-89FE-43E6B29FC06F} (ISdoLoginServer)
              └─ TypeLib: {D7438F4F-FEA3-444C-967F-7C70F4A2D975} v1.0
                    └─> 32位官方 sdo\sdologin\SdoLoginComServer.exe (或兼容桥接层)
```

在拉起 `ffxiv_dx11.exe` 前，启动器需完成会话准备（对应官方 `LoginGame("100001900", "", "sdo\\sdologin", metaAreaId)`），确保 COM 服务端持有当前账号针对目标 `AreaID` 的有效 `token` 与 `sndaID`。

- **瞬态桥接生命周期与冷启动超时（真机实测约束）**：
  - 宿主确保 `C:\FF14Compat` 目录权限收敛为 `0700`（拒绝符号链接并在启动前自动清扫并覆写残留孤儿 `handoff-*.dat`）。`SdoComBridge.exe` 通过该目录下 `0600` 权限临时文件接收两行凭据载荷 `ticket\nsnda_id`，读取进内存后在 `CoRegisterClassObject` 就绪前**立即全零覆写并 `unlink` 删除交接文件**；待游戏调用 `SDOLGetModule` 取走凭据（宿主据此记录 `LaunchOutcome.handoff_confirmed`）或**自桥接报告 `ready` 起 `60` 秒空闲超时**后自动退出并回收子进程，不在后台常驻；`SdoComBridge.exe` 的 `--timeout-sec` 默认值与宿主传参均为 `60`，宿主侧对交接确认同样设 `60` 秒上限。
  - 在外置 MicroSD 卡首次冷启动 `SteamLinuxRuntime_4`（`pressure-vessel` 容器解压挂载）+ Proton `wineserver` 时，初始化耗时可能超过 30 秒，因此宿主等待 `SdoComBridge.exe` 就绪的超时阈值需设为 **`90` 秒**（自子进程 `spawn` 起算）。
  - Wine Mono `csc.exe` 产出（或复用的）`SdoComBridge.exe` 必须通过与 `qa.yml` 同口径的深度校验：DOS `MZ` 头 + `PE\0\0` 签名 + `i386 (0x014C)` 机器类型 + `PE32 (0x010B)` 可选头 + 非空 `.NET CLR` 运行时目录（RVA > 0 且大小 ≥ `0x48`）。仅匹配前 2 字节 `MZ` 不足以证明其可被加载，校验失败即按编译失败处理并删除产物。

### 4.2 Wine / Proton 跨位数 COM 编组缺陷（5003 错误根因与无侵入修复）

- **缺陷根因**：官方 `SdoLoginComServer.exe` 内嵌的 `MSFT` 类型库中，`ISdoLoginServer` 接口的 4 个输出指针参数方向标记被写成了 `PARAMFLAG_NONE (0)`：
  - vtable slot 7 `Add`：第 3 参数 `bRet` (`LONG*`)
  - vtable slot 8 `SDOLInitialize`：第 3 参数 `bRet` (`LONG*`)
  - vtable slot 9 `SDOLGetModule`：`token` (`BSTR*`)、`sndaID` (`BSTR*`)
  在 Windows 原生环境下可侥幸传回，但 Wine `oleaut32` 严格依据 `PARAMFLAG_FOUT` 决定是否将服务端修改后的指针数据编组回传给 64 位客户端，导致 `HRESULT=0` 却丢弃返回值，游戏报 **5003 认证错误**。
- **干净修复准则**：
  绝不修改官方 `SdoLoginComServer.exe` 或 `sdologinentry64.dll`。启动器在初始化 Prefix 时从本机官方 `SdoLoginComServer.exe` 只读提取 `TYPELIB` 资源，校验 GUID 与方法名断言后将上述 4 个参数标记修正为 `PARAMFLAG_FIN | PARAMFLAG_FOUT (3)`，输出至独立目录 `C:\FF14Compat\SdoLoginComServer.tlb`，并将该独立 Prefix 注册表中的：
  - `HKLM\Software\Classes\TypeLib\{D7438F4F-FEA3-444C-967F-7C70F4A2D975}\1.0\0\win32`
  - `HKLM\Software\Classes\TypeLib\{D7438F4F-FEA3-444C-967F-7C70F4A2D975}\1.0\0\win64`
  指向该独立 `.tlb` 文件。

### 4.3 盛趣 CAS (`https://cas.sdo.com/authen/...`) 多通道认证链路

`sharlayan-cn` 原生对接官方 V3 启动器使用的 HTTPS CAS 接口（`appId=100001900`、`areaId=<所选大区>`、`productId=2`、`frameType=3`），支持四类无键盘友好认证及会话续期：

1. **官方叨鱼扫码登录**：
   - `getCodeKey.json` 获取二维码 PNG 图像与 `codeKey` Cookie；
   - 轮询 `codeKeyLogin.json`：优先提取响应中携带的非空单次登录 `ticket` 或持久化 `CASTGC`/`tgt`（防止终态响应同时附带 `nextAction=210` 时误丢弃不可复用的单次票据）；若尚未下发票据且 `nextAction=210` 或 `isScanned=1` 则标记为已扫码待确认，`return_code=0 && nextAction=0` 完成换票。
2. **叨鱼一键推送登录（Push Login）**：
   - `getPushMessageStatus.json` 预检目标账号是否安装绑定叨鱼且开启一键登录通知（`appInstallStatus`、`pushMessageSwitchStatus`、`blackListStatus`）；
   - `sendPushMessage.json` 触发手机推送并返回 `pushMsgSessionKey` 与登录确认码 `pushMsgSerialNum`；
   - 携带 `Cookie: CAS_PUSHMSG_SESSIONKEY=<key>` 轮询 `pushMessageLogin.json`，若用户手动切换或返回则调用 `cancelPushMessage.json` 取消推送。
3. **6 位叨鱼动态密码登录**：
   - 必须提供非空通行证账号 `inputUserId`（缺失账号直接本地报错拒绝请求）；将手机叨鱼 App 展示的 6 位字母/数字动态密码去空白并转为大写，携带申请到的 `guid` 调用 `staticLogin.json`，若返回 `nextAction != 0`，在同一 `guid` 上自动串联 `dynamicLogin.json` (`loginType=2`) 完成校验。
4. **静态密码登录与额外安全验证报错拦截**：
   - 提交 `(inputUserId, password, guid)` 至 `staticLogin.json`；
   - 当账号开启登录保护、触发异地风控或需短信/滑块额外校验（返回 `return_code=0 && nextAction != 0` 或风控错误码）时，Sharlayan **不跟进短信 OTP 二次验证**，直接返回 `NeedSecondaryOtp` 并在掌机端及手机网页端统一展示「无法登录」引导页，提示玩家改用叨鱼 App 扫码或 6 位动态密码。
5. **长效会话续期与单次票据（Single-Use Ticket）换票规则**：
   - 本机以 `0600` 权限保存 `CASTGC` / `tgt` 会话态，下次启动或每次点击「启动游戏」时，必须通过 `ssoLogin.json` / `autoLogin.json` 按当前目标 `AreaID` **实时换取全新的单次游戏 `ticket`**（已交接给游戏消耗过的 `ticket` 不可二次复用），失败再回落交互式登录。
   - 读取会话文件 fail-closed：先校验权限，`mode & 0o077 != 0`（如 `0644`）即拒绝加载且不读取内容，按「无本地会话」处理并回落交互式登录；反序列化用的原始 JSON 串以 `Zeroizing<String>` 持有，解析后立即覆写。

---

## 5. 局域网辅助登录 v2 传输与加密电文规范 (`sharlayan-lan-auth` <-> `@sharlayan/lan-client`)

### 5.1 配对 URL 与密钥派生

- **配对二维码 URL**：`http://<lan_ipv4>:<ephemeral_port>/pair/<pair_token>#spk=<server_pk_b64url>&bh=<bundle_sha256_b64url>`
  - `pair_token`：`16` 字节 CSPRNG 随机值（`32` 位小写十六进制）。
  - `spk`：服务端临时 `X25519` 公钥（`32` 字节，无填充 `Base64URL`），置于 `#` Fragment 内防止明文出现在 HTTP 请求行。
  - `bh`：掌机启动时校验固化的前端静态资源包总 `SHA-256`（`32` 字节无填充 `Base64URL`，由 `dist/sha256sums.txt` 派生并可与编译期 `SHARLAYAN_LAN_DIST_SHA256` 比对），前端在 `/api/handshake` 响应中核对 `bundleHash` 一致性。
- **密钥与 4 位 SAS 派生（双端一致）**：
  - `shared = X25519(my_sk, peer_pk)`（全零低阶共享密钥在主客户端与内置兜底单页中均必须强制拒绝）。
  - `HKDF-SHA256` 盐值 `salt = UTF8(pair_token)`，输入密钥材料 `ikm = shared`：
    - 会话加密密钥 `K_enc`（`32` 字节）：`info = "sharlayan-lan-v2-enc" || client_pk(32B) || server_pk(32B)`。
    - 安全确认码 `SAS`（`4` 位十进制 `"0000".."9999"`）：`info = "sharlayan-lan-v2-sas" || client_pk(32B) || server_pk(32B)`，取前 `4` 字节大端无符号整数 `u32_be % 10000` 左侧补零。

### 5.2 HTTP 端点与状态码语义

| 方法与路径 | 请求体 | 响应体 | 状态码说明 |
| :--- | :--- | :--- | :--- |
| `GET /pair/<token>` | — | 前端入口 `index.html`（含 SHA-384 SRI，或内置兜底 HTML） | 无效 `token` 返回 `403`；读请求超过 `5s` 总限期返回 `408`；超 `16` 并发返回 `503` |
| `GET /pair/<token>/api/meta` | — | `{"ok":true,"protocol":"v2","ttlSeconds":180,"serverPublicKey":"...","bundleHash":"..."}` | 用于查询剩余有效期、静态包哈希及网络断连探活 |
| `POST /pair/<token>/api/handshake` | `{"clientPublicKey":"<b64url>"}` | `{"ok":true,"serverPublicKey":"<b64url>","bundleHash":"...","ttlSeconds":178}` | 首个客户端锁定会话；其他公钥再次握手返回 `409 Conflict` |
| `POST /pair/<token>/api/action` | `V2CipherFrame` | `V2CipherFrame` | 未握手或未确认 SAS 返回 `403`；已完成返回 `410 Gone`；Tag 校验失败或 Nonce 重放返回 `400` |

- **`V2CipherFrame` 电文结构**：
  ```json
  {
      "nonce": "<12字节随机Nonce的无填充Base64URL>",
      "ciphertext": "<ChaCha20密文拼接16字节Poly1305认证标签的无填充Base64URL>"
  }
  ```

### 5.3 AEAD 加密载荷状态机 (`LanClientAction` / `LanServerResponse`)

- **客户端请求动作 (`LanClientAction`)**：
  - `{"type": "confirm_sas"}`：用户在手机端确认 4 位验证码与掌机一致。
  - `{"type": "submit_account", "account": "..."}`：提交通行证账号，触发后端一键推送预检与下发。
  - `{"type": "poll_push"}`：轮询叨鱼一键推送结果。
  - `{"type": "cancel_push"}`：取消一键推送并主动切换至密码/动态码输入。
  - `{"type": "submit_credential", "channel": "auto" | "daoyu_otp" | "password", "secret": "..."}`：提交静态密码或 6 位叨鱼动态密码。
- **服务端响应状态 (`LanServerResponse`)**：
  - `{"type": "sas_confirmed"}`
  - `{"type": "push_sent", "accountMasked": "...", "serialNum": "..."}`
  - `{"type": "push_pending"}`
  - `{"type": "fallback_password", "accountMasked": "...", "reason": "..."}`
  - `{"type": "need_secondary_otp", "accountMasked": "...", "prompt": "..."}`
  - `{"type": "retry_error", "message": "..."}`（表单级可重试错误）
  - `{"type": "authenticated", "accountMasked": "..."}`（认证完成，响应刷出后服务端立即关闭临时监听端口）

### 5.4 安全威胁模型与残余风险声明

- **受保护边界**：双向 `X25519 + HKDF-SHA256 + ChaCha20-Poly1305` + `#spk` 光学公钥固定 + 4 位 SAS 确认码 + Nonce 防重放可完整抵御局域网**被动无线嗅探**及针对 API 握手信道的密钥替换中间人；`dist/sha256sums.txt` / `SHARLAYAN_LAN_DIST_SHA256` + `#bh` + SRI 可阻止本机静态资源被篡改及子资源局部投毒。
- **明文 HTTP 引导的已知残余风险**：由于内网临时 IP 无法部署公共 CA 签发的 HTTPS 证书，首条 `GET /pair/<pair_token>` 仍走明文 HTTP：
  1. 同一网段具备流量劫持能力的**主动中间人**可在浏览器加载首包时直接篡改整份引导 HTML/JS（移除客户端校验代码后窃取输入，并透明转发真实握手使 4 位 SAS 照常匹配）；
  2. 局域网嗅探者观察到首条请求行中的明文 `pair_token` 后，可抢先发送 `/api/handshake` 触发单设备锁 `409 Conflict` 拒绝服务（仅导致当次配对作废，不泄露账号凭据）。
- **适用环境建议**：仅建议在家庭局域网或个人手机热点下使用局域网辅助输入；在不可信开放公共 Wi-Fi 下请直接使用官方叨鱼 App 扫码登录。

---

## 6. 官方 `LauncherSkin3.0` 资讯、全服实时状态与皮肤资源规范

### 6.1 资讯、活动轮播与可选壁纸接口 (`cqnews.web.sdo.com`)

官方启动器前端（`LauncherSkin3.0/js/swp.js`）统一通过盛趣公开新闻接口拉取内容（支持直接返回 JSON，无需 JSONP 包装）：

`https://cqnews.web.sdo.com/api/news/newsList?gameCode=ff&CategoryCode=<codes>&pageIndex=0&pageSize=<n>`

| 内容模块 | `CategoryCode` | 关键字段与过滤规则 |
| :--- | :--- | :--- |
| **顶部活动轮播横幅** | `8319` | `HomeImagePath` 为横幅图片 URL；跳转链接优先取非空 `OutLink`，否则拼接 `https://ff.web.sdo.com/web7/news/news.html?id=<Id>` |
| **新闻公告 (`NEWS`)** | `8324,8325,8326,8327` | 展示前 `7` 条有效记录。前缀标签由两个正交字段组合决定：`CategoryCode`（`8324`=无分类、`8325`=`[维护]`、`8326`=`[故障]`、`8327`=`[修复]`）与 `TitleClass == "Strong"`（`[重要]`），在 `swp.js` 中独立判定，共可形成 **7 种单/双前缀标签**（`维护`、`故障`、`修复`、`重要`、`维护·重要`、`故障·重要`、`修复·重要`）。发布时间距当前北京时间 `< 24h` 显示 `NEW` 角标，否则显示 `MM-DD`。**必须过滤掉 `Summary == "333"` 的内部隐藏占位条目** |
| **活动话题 (`TOPICS`)** | `5310,5311,5312,5313,5316` | 展示前 `4` 条有效记录（`swp.js` `topscrollFun`）。**不显示任何分类或 `[重要]` 前缀标签**；发布时间距当前北京时间 `< 72h` 显示 `NEW` 角标，否则显示 `MM-DD`。同样**必须过滤掉 `Summary == "333"` 的条目** |
| **启动器可选背景壁纸** | `8322` | `HomeImagePath` 为 `1200×674` 高清背景原图 URL，`OutLink` 为 `128×72` 预览缩略图 URL |

- **官方皮肤背景资源（运行时按需拉取缓存，禁止提交入库）**：
  - 默认 7.0 画师视觉背景：`Launcher3Update/LauncherSkin3.0/images/m_def.jpg`（原生尺寸 `1200 × 674`，`119,260` 字节）。
  - **无官方壳独立自动拉取机制**（`sharlayan-cn/src/news.rs`）：当玩家仅保留裸 `game/` 客户端或尚未运行过官方前置壳时，启动器按 `本地客户端目录 -> Proton Prefix -> $XDG_CACHE_HOME/sharlayan/m_def.jpg` 顺序查找；若均不存在，自动请求 `791000814/8821` 的 `client_all_files_list.dat`，按 3.3 节 `UTF-16LE MD5` 规则拼出 `apppc` 地址拉取原图，校验字节长度与大写 MD5 通过后原子写入用户缓存目录。

### 6.2 全区全服实时状态与全服维护态对齐 (`getServerStatus`)

- **请求 URL**（见 `LauncherSkin3.0/js/rtnav.js`）：
  `https://ff14act.web.sdo.com/api/serverStatus/getServerStatus`
- **返回结构与字段拼写注意**：
  顶层数组按四大区（`AreaName`：`陆行鸟`、`莫古力`、`猫小胖`、`豆豆柴`）分组，子项 `Group[]` 包含各服务器实时状态（对应启动器 `systemstat` 页 `110.5 × 57` `World tile` 矩阵）：
  - `name`：服务器名称（如 `拉诺西亚`、`红玉海`、`旅人栈桥`；需过滤空名或 `"—"` 占位项）；
  - `runing`：**注意官方字段名少一个 `n`（拼写即为 `runing`）**，`true` 表示运行中（`#10B981`），`false` 表示停机维护（`#EF4444`）；
  - `isout`：是否开放角色迁出（`true`=允许迁出，`false`=限制迁出）；
  - `isint`：是否开放角色迁入（`true`=允许迁入，`false`=限制迁入）；
  - `iscreate`：是否允许创建新角色（`true`=可建角，`false`=限制建角）；
  - `isnew` / `isupgrade`：服务器优待等级标识——`isnew == true` 显示为 **`特别优待`**（新服/特别优待服），否则若 `isupgrade == true` 显示为 **`优待`**（优待服），其余为普通服。
- **`server.json` 与 `getServerStatus` 的维护状态偏差对齐（重要）**：
  实测在国服例行全区全服维护期间（如版本更新停机窗口），CDN 上的 `server.json` 仍可能对四大区返回 `state: 1`（`is_open = true`），仅 `getServerStatus` 会将所有小服的 `runing` 置为 `false`。因此启动器拉取到 `getServerStatus` 后**必须与大区路由表做交叉对齐**：当某一 `AreaName` 下全部非占位服务器的 `runing` 均为 `false` 时，强制将该大区状态修正为 `维护中`（`is_open = false`），并禁用「启动游戏」按钮防止玩家误入报错。

### 6.3 常用外链入口与「超域传送」取舍说明

- **主导航与社区入口**：官方网站（`https://ff.web.sdo.com/`）、购卡充值（`https://pay.sdo.com/item/GWPAY-100001900`）、商城中心（`https://qu.sdo.com/game/1`）、活动中心、石之家社区（`https://ff14risingstones.web.sdo.com/`）、萌新招待、后勤补给站与客服中心均通过 `sharlayan-core::browser::open_external_url` 按运行环境分流打开。
- **不内置启动器端「超域传送」**：随着国服 `7.58`（2026 年 12 月维护后）将跨大区旅行（超域传送）原生合入游戏客户端二进制，Sharlayan 有意省去旧版网页端 `datacentertravel.html` 入口，保持启动器界面精简。
