# `lan-auth` — 手机端局域网辅助登录 Web UI

Sharlayan 掌机端「局域网手机网页辅助登录（LAN Companion Auth v2）」的移动端前端界面壳。

## 技术栈与职责划分

- **UI 壳（本目录 `web/lan-auth`）**：`Vite` + `TypeScript` + `Web Components` + `WebJSX`（无 Shadow DOM）+ `UnoCSS` + `RemixIcon` + `Biome`（Tab 缩进、无分号）。
- **Host 交互与密码学包（`../packages/lan-client`）**：`@sharlayan/lan-client` 负责 URL `#spk` 解析、双向 `X25519 + HKDF-SHA256 + ChaCha20-Poly1305` 加解密、4 位 SAS 派生、防重入轮询与 TTL 倒计时。
- **解耦约定**：`src/pages/*.tsx` 与 `src/components/*.tsx` 全部保持**纯展示组件**（零协议包依赖），仅通过自定义属性接收展示状态、通过 `CustomEvent` 向上抛出用户操作；只有顶层 `src/main.tsx` 调用 `@sharlayan/lan-client` 驱动 Stage 流转，方便随时手动调整页面排版、样式或拆分合并阶段。
- **渲染注意（无 Shadow DOM）**：自定义元素内部统一通过 `src/render.ts` 的 `renderLightDom(this, ...)` 渲染到独立子容器，切勿直接调用 `applyDiff(this, ...)`，否则父级更新属性时会与 WebJSX 内部缓存冲突并清空节点。

## 登录阶段（Stage）一览

| `stage` | 组件文件 | 说明 |
| :--- | :--- | :--- |
| `0` | `src/pages/stageInitialConn.tsx` | 握手完成后展示 4 位数字安全确认码（SAS），用户核对与掌机一致后确认 |
| `1` | `src/pages/stageUsernameInput.tsx` | 输入手机号 / 邮箱 / 盛趣通行证；若账号开通叨鱼推送进入 Stage `2`，否则直达 Stage `3` |
| `2` | `src/pages/stageDaoyuOneClick.tsx` | 展示叨鱼一键登录确认码 `serialNum` 并自动轮询，支持随时切换为密码输入或超时回落 |
| `3` | `src/pages/stagePasswordInput.tsx` | 输入 6 位叨鱼动态密码或静态密码（含隐藏 `username` 字段辅助系统密码管理器自动填充） |
| `4` | `src/pages/stageSecondaryOtp.tsx` | 当静态密码触发盛趣额外安全验证或异地/新设备风控（`need_secondary_otp`）时，展示「无法登录」说明页并引导返回改用 6 位叨鱼动态密码 |
| `5` | `src/pages/stageComplete.tsx` | 登录完成提示页（此时掌机端临时端口已自动销毁） |
| `-1` | `src/pages/stageErrorIndicate.tsx` | 会话级/致命错误提示页 |

## 安全边界与构建完整性

- `vite build` 会自动为 `dist/index.html` 内的 JS/CSS 注入 `integrity="sha384-..."`（Subresource Integrity）并输出 `dist/sha256sums.txt`；掌机端在启动临时端口前会将静态包校验读入只读内存快照，并将包摘要 `#bh=<sha256>` 与 `#spk=<server_pk>` 一并锚定在二维码 Fragment 中。
- **威胁模型提示**：由于手机浏览器访问局域网临时私有 IP 采用明文 HTTP 分发入口 HTML，该通道专为**可信家庭/私人 Wi-Fi 防被动窃听**设计；处于不可信公共 Wi-Fi（存在主动 ARP 欺骗 / 恶意热点投毒前端脚本风险）时，请直接在掌机端使用官方「叨鱼 App 扫码登录」。

## 两级错误分层

1. **Tier 1 — 页内可重试错误（`recoverable`）**：账号为空、密码错误、动态密码过期（`retry_error`）或局域网偶发抖动时，停留在当前表单 Stage 内展示红色提示条，保留用户已输入上下文。
2. **Tier 2 — 会话级致命错误（`fatal` → Stage `-1`）**：缺少配对参数、公钥指纹不一致、二维码已被另一台设备锁定（`409`）、会话已过期/掌机窗口关闭（`403`/`410`）或底栏 TTL 倒计时归零时，跳转至 Stage `-1` 并隐藏返回按钮，提示回到掌机重新打开二维码。

## 开发与构建命令

在 `web/` 工作区根目录或本目录（`web/lan-auth`）下均可执行：

```bash
# 本地开发预览（未带 /pair/<token> 参数时自动启用内存 AEAD 加密模拟器）
# 可选调试参数：?mock=default | ?mock=push-wait | ?mock=push-fallback | ?mock=nopush | ?mock=2fa | ?mock=locked | ?mock=expired
pnpm dev

# 代码检查与格式化
pnpm check

# 构建静态产物至 web/lan-auth/dist（sharlayan-lan-auth 会自动探测并挂载该目录）
pnpm build
```
