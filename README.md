<div>

<p align="center"><img src="./repo_assets/banner.png" alt="Sharlayan repo marketing banner" style="margin-bottom: 1rem;" /></p>

<p align="center"><i>「知识不求人」 (Knowledge seeks no man)</i></p>

<p align="center"><b>Sharlayan</b> 是一款专为 <b>Bazzite</b> 及通用 <b>Linux 掌机</b>（如 ROG Ally X、Steam Deck、Legion Go）从零设计的《最终幻想 XIV》原生第三方启动器。</p>

</div>

## 特性

1. **「不干涉主义」**
   - **不包含任何插件系统**（无 Dalamud / 卫月加载器，无第三方插件市场）。
   - **零进程注入、零非官方修改**：不注入游戏进程、不篡改官方认证组件，绝不施加任何非官方 Mod 或自定义补丁；游戏文件仅严格依据官方清单与差分包更新为原版内容，并进行完整哈希校验与原子替换。

2. **为掌机屏幕与手柄交互而生**
   - 专为掌机 7 吋屏（自适应 720p / 800p / 1080p 与 Steam Gaming Mode）及全手柄操作打造，自动识别 Steam Deck / Xbox 按键提示，无需键鼠即可完成登录、更新与启动。
   - 采用模块化三栏 Bento 布局与云母（Mica）视觉材质，整合活动轮播、官方公告、快捷入口、四大区全服实时状态矩阵与面向掌机优化的偏好设置（支持外置 MicroSD / 外部客户端路径切换与 Proton 版本管理）。

3. **无键盘友好的「双二维码」登录体验**
   - **官方叨鱼 App 扫码登录**：掌机屏幕直接展示高清二维码，手机一扫即登。
   - **局域网手机网页辅助输入**：按需开启本地临时加密配对页面，核对 4 位安全确认码后即可在手机上使用系统密码管理器填充密码、输入 6 位动态码或发起叨鱼一键确认，登录完成或超时自动关闭。*(在不可信公共 Wi-Fi 下建议优先使用官方叨鱼 App 扫码登录。)*

4. **介质感知的高性能更新与资源校验**
   - 原生对接国服客户端更新与全新安装，流式完成校验与差分合并，大幅减少冗余磁盘读写。
   - 自动识别内置 NVMe SSD 与外置 MicroSD 卡，提供「注重质量 / 注重效率（速度）」整理方案、双盘空间预检、断点续传，以及秒级快速元数据校验与全量深度修复双模式。

---

## 快速使用

### 一键安装（SteamOS / Bazzite / Linux 掌机桌面模式）

```bash
curl -fsSL https://sharlayan.astrianzheng.cn/install.sh | bash -s -- --add-to-steam
```

脚本会自动获取并校验签名清单（Ed25519 + SHA-256），将启动器安装到 `~/.local/opt/sharlayan`，注册桌面入口并添加到 Steam 游戏库（省略 `--add-to-steam` 则仅安装启动器；亦可在应用内「偏好设置」随时添加到 Steam）。

### 卸载

```bash
# 仅卸载启动器、桌面入口与 Steam 快捷方式（保留游戏本体与配置）
sharlayan uninstall

# 连同配置、登录会话与 Proton Prefix 一并清理（仍绝不删除游戏本体目录）
sharlayan uninstall --purge
```

- 也可直接下载 AppImage 运行；首次使用可在「设置」中选择游戏存储位置与 Proton 版本。
- 面向开发者与 AI 代理的仓库结构、技术实现说明、构建命令及详细文档入口，请参见 [AGENTS.md](./AGENTS.md)。

## 开源与安全边界

- 本仓库仅包含启动器自身逻辑与协议适配代码，**不包含任何盛趣或 Square Enix 的专有二进制文件、图标资产或密钥**。
- 严禁在日志、配置或测试固件中硬编码或明文输出任何用户账号、密码、Cookie、Session Ticket 或 `sndaID` 凭据。

## 致谢与第三方资产声明

- **Noto Sans SC / Noto Serif SC**：AppImage 发行包默认无衬线字体（静态 TrueType）与引导页标题衬线字体子集基于 Google **Noto Sans SC / Noto Serif SC**（SIL Open Font License 1.1）。
- **Kenney Input Prompts**：手柄按键提示图标基于 Kenney **Input Prompts**（CC0 1.0）。
- **Remix Icon**：界面与局域网辅助登录页图标基于 **Remix Icon**（Apache-2.0）。
- 完整第三方资产声明与开源依赖清单参见 [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md)，亦可在应用内「设置 → 信息 → 致谢」中查看。

## （不）授权

本项目原创源码使用「不授权」（Unlicense）开源协议，这意味着你可以自由修改、重分发和销售本项目的原创源码及其产物（第三方图标、字体与开源依赖仍各自遵循 [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md) 所列原协议）。[了解详情...](./UNLICENSE_CN)
