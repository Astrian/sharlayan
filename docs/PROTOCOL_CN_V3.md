# 国服《最终幻想 XIV》盛趣 V3 启动与更新协议规范

> 本文档基于真机（Bazzite 桌面端与 ROG Ally X 掌机端）已安装的盛趣官方 V3 客户端（`7.57` / `2026.10.06.0000.0000`）公开配置与前端脚本（`LauncherSkin3.0/js/`、`Launcher3Configs/`）只读勘探整理，不含任何用户私有凭据。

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
- **备用流量域名规则**（见 `NewVersionCenter.ini`）：
  `v3launcher.jijiagames.com` -> `v3launchertraffic1.jijiagames.com`
  `ff.autopatch.sdo.com` -> `fftraffic1.jijiagames.com`

返回 JSON 结构中 `data.areaInfos[].subArea[]` 包含国服四大区实时开放状态与启动参数字典 `meta`（序列化 JSON 字符串）：

| 大区名称 | `subArea.id` / `AreaID` | `Dev.LobbyHost01` | `Dev.LobbyPort01` | `Dev.GMServerHost` | `Dev.SaveDataBankHost` |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **豆豆柴** | `8` | `ffxivlobby08.ff14.sdo.com` | `54994` | `ffxivgm08.ff14.sdo.com` | `ffxivsdb08.ff14.sdo.com` |
| **莫古力** | `6` | `ffxivlobby05.ff14.sdo.com` | `54994` | `ffxivgm05.ff14.sdo.com` | `ffxivsdb05.ff14.sdo.com` |
| **猫小胖** | `7` | `ffxivlobby07.ff14.sdo.com` | `54994` | `ffxivgm07.ff14.sdo.com` | `ffxivsdb07.ff14.sdo.com` |
| **陆行鸟** | `1` | `ffxivlobby01.ff14.sdo.com` | `54994` | `ffxivgm01.ff14.sdo.com` | `ffxivsdb01.ff14.sdo.com` |

> 注：莫古力大区 `AreaID` 为 `6`，而 Lobby/GM/SDB 域名编号为 `05`，必须以 `server.json` 动态下发的 `meta` 字段为准，不可硬编码拼接。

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
  - `areas[0]`：定义当前允许的最低可增量更新版本 `min`（如 `0.0.0.19`）、当前必须达到的正式版本 `must`（如 `0.0.0.30`）、最大版本 `max`、后台预下载目标版本 `back`。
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
  `https://v3launcher.jijiagames.com/v3launcher/build/100001900/8847/client-all-files-list/client_all_files_list.dat`
  - 首行头部：`<apppc_base_url>/<build_num>|100001900|<v3_ver>`
  - 文件条目：`<rel_win_path>|<size_bytes>|<UPPER_HEX_MD5>`（例如 `game\ffxiv_dx11.exe|51961600|...`）
- **最新 `LocalVersion3.xml` 模板 URL**：
  `https://v3launcher.jijiagames.com/v3launcher/build/100001900/8847/client-all-files-list/LocalVersion3.xml`

### 3.4 CDN 防盗链鉴权签名 (`v3ctrl.xml` / `CDNAuth`)

直接裸连 `ff14.jijiagames.com/v3client/...` 下载 `FileList.dat`、增量 `.zip` 或单文件修复资源会返回 `HTTP 403`。`NewVersionCenter.dll` 的鉴权流程如下：

1. 拉取控制配置：`https://downloader.dorado.sdo.com/v3launcher/100001900/v3ctrl.xml`（GBK XML 声明，正文为十六进制密文）。
2. 使用 `NewVersionCenter.dll` 内置的 1024-bit RSA 公钥（`e = 65537`，PKCS#1 v1.5 Type-1 公钥解封）还原 `<game gameid="100001900">` 下的 `<client><md5key>`、`<server-let><md5key>` 与 `<referer><value2>`：
   - 拼接鉴权盐值：`cdn_key = client_md5key[..16] + server_let_md5key[len-16..]`（严禁写入日志或版本库）。
3. 按 `<iplist type="...">` 对目标 `<origin><url_path>` 进行网宿 CDN 时间戳签名并附带 `Referer` 请求头：
   - **Type 2（当前国服启用）**：`hex_ts = lower_hex(unix_epoch_sec)`，`sig = lower_hex(MD5(cdn_key + url_path + hex_ts))`，签名 URL 为 `<origin>/<sig>/<hex_ts><url_path>`。
   - **Type 1（备用格式）**：`ym_ts = UTC+8 "%Y%m%d%H%M"`，`sig = lower_hex(MD5(cdn_key + ym_ts + url_path))`，签名 URL 为 `<origin>/<ym_ts>/<sig><url_path>`。

### 3.5 增量 `.zip` 包内结构与 `patch_delta_direct.dat`

- `*_FileList.dat` 为 UTF-8 JSON，给出该跳补丁的一个或多个标准 Deflate/Store `.zip` 包路径、字节大小与大写 MD5。
- `.zip` 根目录包含 `patch_delta_direct.dat`（`<XMLROOT>`），内部子表包括：
  - `<DeltaPathInfo>` / `<OriginMD5Info>` / `<ResultMD5Info>`：使用 `xdelta3`（RFC 3284 VCDIFF + `VCD_ADLER32 (0x04)` 窗口校验和）对本地旧文件做差分合并，包内路径形如 `Pkg\game\...\*.delta`。
  - `<NewPathInfo>` / `<NewMD5Info>`：整包新增或替换文件（`Pkg\game\...`）。
  - `<EmptyPathInfo>` / `<DelPathInfo>`：空文件占位与废弃旧文件清理。
- **掉电安全提交顺序**：必须先完成所有普通数据文件的“一读三算”流式合并与 `.sharlayan.tmp -> fsync -> rename` 原子替换，**最后**再更新 `game/ffxivgame.ver` 与 `game/LocalVersion3.xml`，并在 `DeltaPathInfo` 合并失败但现有磁盘文件 MD5 已匹配 `ResultMD5` 时支持幂等跳过续传。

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
