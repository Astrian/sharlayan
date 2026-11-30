# `@sharlayan/lan-client`

与掌机端 `crates/sharlayan-lan-auth` v2 协议严格对齐的纯 TypeScript 交互与加密工具包（零 DOM 依赖，支持非 HTTPS 局域网 `http://<lan-ip>:<port>` 环境）。

## 模块结构

- `src/crypto.ts`：基于 `@noble/curves`、`@noble/hashes`、`@noble/ciphers` 的 `X25519 + HKDF-SHA256 + ChaCha20-Poly1305` 实现、4 位 SAS 安全确认码派生、Base64URL 编解码与内存擦除（`zeroizeBytes`）。
- `src/transport.ts`：解析二维码 `/pair/<token>#spk=<pubkey>`，封装 `/api/meta`、`/api/handshake`、`/api/action` 请求及 HTTP 错误分级。
- `src/session.ts`：面向 UI 壳的高层状态控制器（`LanAuthSession`），内置公钥指纹校验、倒计时订阅、防重入一键推送轮询与凭据提交。
- `src/mock.ts`：走完整内存 AEAD 加解密的本地调试模拟器，方便 `vite dev` 免后端调试所有 UI 分支。
- `src/types.ts`：协议载荷联合类型与错误分层（`recoverable` 页内可重试 vs `fatal` 会话级致命错误）。

## 本地 UI 联调参数（`pnpm dev`）

在未携带 `/pair/<token>` 的开发地址下，`createAutoLanSession({ allowDevMock: true })` 会自动启用内存加密模拟：

- 默认 / `?mock=push-ok`：提交任意普通账号进入叨鱼一键推送，约 6 秒后自动确认完成（中途可点「改为使用密码」或返回）。
- `?mock=push-wait`：停留在叨鱼一键推送等待态，不自动完成。
- `?mock=push-fallback`：进入叨鱼推送约 4 秒后模拟推送超时，自动回落至密码输入页。
- `?mock=nopush`（或账号含 `nopush`）：模拟未开通叨鱼推送，跳过一键登录直达密码输入页。
- `?mock=2fa`（或账号含 `2fa`，或密码输入 `2fa` / `need2fa`）：模拟静态密码触发盛趣异地登录保护，进入二次动态密码验证 Stage。
- 密码输入 `wrong` / 二次动态码输入 `000000`：触发 `recoverable` 页内重试报错。
- `?mock=locked` / `?mock=expired`：模拟 `409` 被其他设备抢占或 `403` 二维码过期等 `fatal` 会话级错误页。
