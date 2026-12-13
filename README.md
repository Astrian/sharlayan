<div>

<p align="center"><img src="./repo_assets/banner.png" alt="Sharlayan repo marketing banner" style="margin-bottom: 1rem;" /></p>

<p align="center"><i>「知识不求人」 (Knowledge seeks no man)</i></p>

<p align="center"><b>Sharlayan</b> 是一款专为 <b>Bazzite</b> 及通用 <b>Linux 掌机</b>（如 ROG Ally X、Steam Deck、Legion Go）从零设计的《最终幻想 XIV》原生第三方启动器。</p>

</div>

> [!CAUTION]
> Sharlayan 是一款用于《最终幻想 XIV》中国服务器的第三方启动器。
> 
> 虽然 Sharlayan 尽可能在开发过程中遵循（模拟）官方启动器的行为、保持游戏进程完整，也不会主动注入插件、外挂等额外工具，但使用第三方启动器并非游戏用户协议中允许的行为。
> 
> **这代表使用 Sharlayan 会有潜在的账号封禁风险。** 请你在充分了解上述风险的情况下，酌情考虑是否继续使用。
> 
> *「怕就别开，开就别怕。」*

> [!IMPORTANT]  
> Sharlayan 目前仍属于公开测试（Beta）阶段。虽然我们已尽可能涵盖足够多的功能测试项目，并以完整 QA 流程来自动化部分质量工作，但我们无法确保一些功能完全正常。
> 
> 如果你通过议题（Issue）功能向我们提出问题反馈或功能请求，我们将不胜感激。

## 特性

- **针对 Linux 掌机优化** 优先适配手柄操作、Rust 原生程序架构，用起来轻快又方便。
- **高效下载与更新** 优化过的游戏资源与补丁应用算法，补丁更新不再浪费时间。
- **进程绿色无注入** 仅接管登录与凭证交接流程，不干涉游戏进程。

---

## 快速使用

### 一键安装

以 Steam Deck、Bazzite 掌机分支，或其他默认进入 Steam Gamescope 游戏模式的 Linux 发行版为例：

- 启动 Steam Deck，并等待登录完毕、进入主页
- 点按 STEAM 键弹出左侧菜单，选择「电源」，然后在对话框中选择「切换至桌面」并确认
- 进入桌面后，点击底部任务栏左侧的应用程序列表按钮，在列表中找到 Konsole 程序
- 输入以下指令之一，以执行 Sharlayan 安装脚本：

```bash
# 短链（方便掌机虚拟键盘输入）
curl -fsSL https://astrian.link/sharlayan.sh | bash

# 或直连国内主源（如短链访问较慢）
curl -fsSL https://sharlayan.astrianzheng.cn/install.sh | bash
```

可通过 `bash -s -- --add-to-steam` 或 `--no-steam` 指定同时添加至 Steam 游戏库以便在游戏模式内访问，亦可在应用内「偏好设置」随时添加。

### 卸载

```bash
# 仅卸载启动器、桌面入口与 Steam 快捷方式（保留游戏本体与配置）
sharlayan uninstall

# 连同配置、登录会话与 Proton Prefix 一并清理（仍绝不删除游戏本体目录）
sharlayan uninstall --purge
```

- 也可从[发布版本（Releases）页面](https://github.com/Astrian/sharlayan/releases)直接下载 AppImage 文件运行；首次使用可在「设置」中选择游戏存储位置与 Proton 版本。
- 面向开发者与 AI 代理的仓库结构、技术实现说明、构建命令及详细文档入口，参见 [AGENTS.md](./AGENTS.md)。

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
