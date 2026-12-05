# Sharlayan 界面设计、Mica 材质与手柄交互约定

本文档汇总 Sharlayan 掌机原生界面（`crates/sharlayan-app/src/ui/`）与 Figma 设计稿（`sharlayan`）共同遵循的视觉规范、Mica 材质光学实现、手柄导航约定及 `iced 0.13` 布局约束。

---

## 1. 画布基准与 Steam `gamescope` 自适应缩放

1. **设计画布基准**：
   - 所有界面围绕 **`960 × 540` 逻辑像素**（`16:9`，`1rem = 16px`）构建；在 7 吋 `1920 × 1080` 掌机屏幕上对应严格的 **`@2x` 整数倍率映射**（`1px` 逻辑 = `2×2` 物理像素）。
2. **`gamescope` 物理尺寸 EDID 缩放根因与抵消方案**：
   - 在 Bazzite / SteamOS 游戏模式下，`gamescope-session-plus` 通过 Xwayland 运行自定义游戏，并向 RandR 暴露掌机真实物理尺寸（如 ROG Ally X 的 **`160mm × 100mm`**，`~289 DPI`）。`winit` 会据此将 X11 缩放倍率量化为 `os_scale = 3.0`（`720p/800p` 下为 `2.0`），若再叠加固定应用缩放会导致画面被放大至 `600%` 且 `WM_NORMAL_HINTS` 最小尺寸溢出。
   - **约定方案**（`main.rs` + `ui/app.rs`）：
     - 守护父进程检测到 `gamescope` 时，为 GUI 子进程默认注入 `WINIT_X11_SCALE_FACTOR=1`（尊重用户显式覆盖）；
     - 窗口不设置 `min_size` 硬约束，并在 `WindowMetricsDetected` 中按 `app_scale = min(os_logical_w / 960.0, os_logical_h / 540.0)` 动态反解缩放因子。代数上 `os_scale * app_scale = min(phys_w / 960.0, phys_h / 540.0)`，`os_scale` 被精确约掉，从而在 `1280×720`、`1280×800`、`1920×1080`、桌面 `175%` 分数缩放及 `4K` 显示器下均保持一致的画布比例；
     - 同时将合成物理倍率同步喂给 `set_svg_raster_scale`，驱动 `resvg` `4x` 超采样缓存生成锐利无锯齿的图标纹理。

---

## 2. Mica 材质引擎与 Figma 组件同步规范

### 2.1 为什么不能只用半透明 `rgba` 填充
`iced_wgpu 0.13` 原生容器不支持实时 `backdrop-filter: blur(...)`。若直接对 Bento 卡片或底栏使用 `rgba(248, 250, 252, 0.72)` 半透明背景，底层壁纸中的高频锐利线条会未经模糊直接透出，视觉上退化为普通 Alpha 透明矩形而非磨砂玻璃 / 云母材质。

### 2.2 Rust 端实现约定（`ui/mica.rs`）
所有透光面板统一通过独立模块 `crates/sharlayan-app/src/ui/mica.rs` 生成与封装，禁止在业务视图中手写裸 `rgba` 半透明卡片样式：

1. **视口对齐与 `O(W × H)` 三趟分离高斯模糊**：
   - 壁纸加载时在后台线程按 `ContentFit::Cover` 对齐当前逻辑视口（默认 `960 × 540`；若在 `16:10` 等非标准比例视口下检测到尺寸变化超过 `2px`，自动从缓存的紧凑 RGB 源重烘焙，耗时 `< 5ms`）。
   - 执行三趟分离滑动窗口均值模糊逼近各向同性高斯核：
     - **Bento 模块（`MicaMaterialKind::BentoCard`）**：逻辑半径 `r = 18`（$\sigma \approx 18.5\text{ px}$，`@2x` 物理等效约 `37px`），对齐 Figma `backdrop-blur-[20px]`；
     - **悬浮底栏（`MicaMaterialKind::DockBar`）**：逻辑半径 `r = 10`（$\sigma \approx 10.5\text{ px}$），保留更紧致的悬浮底栏空间色彩过渡。
2. **鲜艳度提亮、主题明度层与微噪点防色带**：
   - 先按 Rec.709 亮度轴执行彩度提亮（Bento `1.35x`、底栏 `1.30x`），避免模糊后与白色混合发灰；
   - **浅色模式**：Bento 混合 `70% #F8FAFC + 30% 壁纸`，底栏混合 `56% #F8FAFC + 44% 壁纸`；
   - **深色模式**：先压缩高光亮度（`0.52x`）再混合 `80% #18202E`（Bento）/ `76% #161D2A`（底栏），确保浅色文字在纯白壁纸区域上方仍满足高对比度；
   - 叠加纵向微弱光泽梯度与 Interleaved Gradient Noise 微抖动（`±0.6/255`）消除 8-bit 模糊色带。
3. **零透底 `@2x` SDF 圆角与高光内描边**：
   - 卡片内部像素输出 `alpha = 255`（100% 遮挡底层未模糊的锐利原图），仅在圆角边界通过 `@2x` 有向距离场（SDF）做抗锯齿过渡，并在边缘内侧 `1px` 绘制上亮下暗的玻璃高光内描边；
   - 壁纸尚未解码完成的首帧自动回退至三色阶 Oklab 线性渐变（`fallback_mica_gradient_style`）。
4. **容器封装 API**：
   - 普通 Bento 模块：`mica_bento_card`
   - 顶部贴边轮播图模块：`mica_carousel_card`（Banner 就绪时仅对底部 `340 × 27` 栏位贴合下圆角 `carousel_footer`，消除深色图片顶角白边）
   - 右侧带悬挑角标的模块：`mica_bento_card_with_overhang`（保留右侧悬挑空间且不裁剪阴影）
   - 底部悬浮栏底板：`mica_dock_backdrop`

### 2.3 Figma 设计稿同步约定（`components` 页）
Figma 设计稿 `components` 页面（`4:114`）内置了与 `ui/mica.rs` 一一对应的实时材质资产：

- **组件集 `Mica Surface`（`118:722`）**：包含 `Kind = Bento Card / Dock Bar` × `State = Default / Hovered` × `Theme = Light / Dark` 共 **8 个变体**，圆角分别绑定变量 `radius/md`（`8px`）与 `radius/lg`（`12px`）。
- **本地样式（Local Styles）**：
  - Effect Styles：`Mica/Bento/Default (Light|Dark)`、`Mica/Dock/Default (Light|Dark)`、`Mica/Bento/Hovered (Light|Dark)`（含 `BACKGROUND_BLUR` + `MONOTONE NOISE` + `DROP_SHADOW`）；
  - Paint Styles：`Mica Fill/*`（`LUMINOSITY` 提亮层 + 主题半透明底色 + 纵向微光泽线性渐变）与 `Mica Border/Rim *`（`1px INSIDE` 渐变高光描边）。
- **遮罩层级铁律**：若 Bento 组合或底栏内含用于裁切子图的 `isMask = true` 图层，`Mica Surface` 实例**必须置于 `isMask` 图层下方（`index = 0`）**，否则 `6px / 8px / 16px` 外投影会被遮罩一并裁断。

---

## 3. Bento 模块交互与手柄导航约定

主界面上方页面统一采用 **Bento 模块化布局**，交互遵循以下五条核心约定：

1. **Mica 默认态 → 纯色悬浮态（无模块级 Outline）**：
   - 各 Bento 模块默认处于 **Mica 透光态**（轻阴影 `0 2px 6px`）；
   - 当某个 Bento 模块本身或其内部子项被手柄选中 / 鼠标悬停时，整个模块转为 **`100%` 不透明表面**（浅色 `#F8FAFC` / 深色 `#1E293B`），阴影加深且扩散加大（`0 5px 16px`），营造整块卡片悬浮抬起的层次感；
   - **Bento 模块外框不单独叠加绿色 `outline`**（区别于普通按钮）。
2. **十字键 / 左摇杆（`GamepadAction::Move`）永远用于切换 Bento 模块**：
   - 方向键与左摇杆在主界面始终负责在各个 Bento 大模块与悬浮底栏之间快速跳转，绝不陷入多行长列表内部；
   - **唯一例外**：左下角 **`3 × 2` 快捷链接 Bento**（`官方网站`、`游戏充值`、`商城中心`、`玩家服务`、`新人招待`、`后勤补给站`）因按键数量固定且呈九宫格排布，方向键直接在格内漫游，且被选中的单个链接保留零位移 `outline-2 outline-offset-2` 焦点环。
3. **右摇杆（`ABS_RX / ABS_RY`，`GamepadAction::RightStick`）负责模块内上下文切换**：
   - **轮播图 Bento（`Carousel`）被选中时**：右下角页码菱形指示器左侧显现右摇杆左右拨动图标（`stick_r_horizontal`）；左右拨动右摇杆（键鼠回退：滚轮或 `Shift + ←/→`）切换横幅，`A` 键打开当前活动页。
   - **新闻公告 Bento（`News list`）被选中时**：当前选中条目右侧伸出悬挑于卡片右缘之外 `16px` 的绿色右摇杆上下提示角标（`Right sticker hover tag`，`30 × 17`）；上下拨动右摇杆（键鼠回退：滚轮或 `Shift + ↑/↓`）在 `7` 条 `NEWS` 与 `4` 条 `TOPIC` 之间逐行切换，`A` 键打开对应公告链接。
4. **退出启动器与通行证登出位置约定**：
   - **退出启动器**：常驻于悬浮底栏最左侧（红色电源图标 `shut-down-line` `24×24`，`FocusId::BottomQuit`，在底栏按 `LT` 可一键跳达），紧随 `4×4` 分隔圆点与当前脱敏账号（或 `"未登录"`）。
   - **登出当前账号**：收拢至设置面板（`pref` 页，`FocusId::SettingsLogout`），防止掌机握持时在主界面误触清除登录态。
5. **底栏右侧状态与双阶段实时进度**：
   - 常态按钮宽度 `174 × 60`（`启动游戏` / `前往登录` / `还没开门` / `请稍等`）；
   - 下载与差分合并态切换为 `228 × 60` 进度槽，全程展示实时字节数与剩余时间预估（下载阶段如 `92 GB / 140 GB - 1h 05m 29s`，本地 `xdelta3` 一读三算合并阶段如 `合并中 3.2 GB / 8.5 GB - 42s`）。

---

## 4. `iced 0.13` 布局与渲染防坑约定

1. **避免 `cosmic-text` 行高挤压导致文本整行消失**：
   - `iced 0.13` 默认行高为 `1.3 × font_size`（例如 `12px` 字号行高为 `15.6px`）。若固定高度父容器内因过多 `spacing` 叠加导致末端 `Text` 节点的 `limits.max().height < 15.6px`，`cosmic-text` 会直接剔除整行字形（此前快捷链接卡片底部二进制版本号即因此消失）。
   - 固定高度 Bento 卡片内部应优先使用精确 `Fixed` 间距（严格对齐 Figma 纵坐标），并为含下划线的单行版本号显式设置 `.wrapping(text::Wrapping::None)`。
2. **`iced::widget::Stack` 的裁剪特性**：
   - `Stack::draw` 对第 `0` 层（`children[0]`）**不施加裁剪框**，对 `children[1..]` 按 `stack.bounds()` 施加裁剪。
   - 因此所有卡片外阴影必须放在第 `0` 层的透明容器上；若前景层存在超出卡片右缘的悬挑元素（如新闻选中角标），需将外层 `Stack` 宽度扩充对应的悬挑像素（如 `400 + 16 = 416px`）。
3. **新增衬线粗体或斜体中文字符时同步更新静态字体子集**：
   - 若为底栏主按钮（如未来的 `"安装游戏"`）或标题新增 `FONT_SERIF_BOLD` / `FONT_SANS_ITALIC` 汉字，必须同步重生成 `assets/fonts/NotoSerifSC-Bold-Subset.ttf` 或 `SharlayanSans-Italic-Subset.ttf` 静态 `glyf` 子集，避免回退字体缺字。
