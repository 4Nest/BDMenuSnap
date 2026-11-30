# BDMenuSnap

<p align="center">
  <img src="assets/icon_256.png" width="96" alt="BDMenuSnap Logo" />
</p>

<p align="center">
  <b>原生 Rust 编写的 Windows 蓝光（HDMV / BD-J / 4K UHD）、DVD 与 ISO 原盘交互播放、实时 HDR 亮度映射、BDInfo 检视与无损截图工作台</b>
</p>

<p align="center">
  <a href="https://github.com/4Nest/BDMenuSnap/releases"><img src="https://img.shields.io/github/v/release/4Nest/BDMenuSnap?style=flat-square" alt="Release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue?style=flat-square" alt="MIT License" /></a>
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20Docker-0078D6?style=flat-square" alt="Platforms" />
  <img src="https://img.shields.io/badge/rust-2021-orange?style=flat-square" alt="Rust" />
</p>

---

## 核心特性

- **全制式原盘与多盘合集支持**
  - **Blu-ray HDMV（1080p / 4K UHD）**：支持原盘菜单交互、流式早停离线全页 IGS 导出、纯透明覆盖层导出及 4K HDR10 自动 BT.709 映射（优先调用 `ffmpeg -vf libplacebo`，不可用时平滑回退 `zscale`）。
  - **Blu-ray BD-J Java 菜单**：通过便携 `runtime\vlc`（VLC 3.0.x + `libbluray 1.3.2`）与 `runtime\jre8` 驱动，附带原创 `patches/bdj_mouse` 补丁，解决 4K BD-J 鼠标 2× 坐标偏移、AWT 点击事件错序、GRIN `Translator` 热区偏移与 Universal Radius / HAVi 商业盘鼠标悬停点击问题，支持自动锁区匹配与离线快败防黑屏。
  - **DVD（`VIDEO_TS` / `DVD_VIDEO`）与 ISO 镜像**：原生菜单点击、标题章节与音轨字幕切换；支持递归扫描多卷合集目录并一键无缝切盘。
- **GPU 实时电影级 HDR → SDR 亮度与色调映射（60fps 免重启）**
  - 进程内零侵入热注入 `libdirect3d11_plugin.dll` 着色器，支持 **BT.2390 / Mobius / ACES Filmic / Reinhard / Hable** 5 种算法，以及目标亮度（`60–350 nits`）与源峰值基准（`400–10000 nits`）滑块 0ms 实时调节。
  - **4K 菜单按钮、章节缩略图与 PGS 字幕层同步映射**：针对 UHD BD-ROM 3.0 商业原盘采用 ST.2084 PQ + BT.2020 编码的 BD-J / IGS / PGS 图形层，实时执行同源 PQ→SDR 与 BT.2020→BT.709 色域还原，彻底告别按钮灰暗、章节缩略图发蒙问题，且在普通 SDR 蓝光 / DVD / HDR 直通下自动零损耗直通。
  - **全端原始分辨率含菜单无损截图 + OptiPNG 自动无损降体积**：Windows 桌面端与 WebUI 通过 D3D11 GPU 离屏渲染直出与片源完全一致的原始分辨率无损 PNG（`1920×1080` / `3840×2160` / DVD 变形宽银幕矫正），彻底摆脱窗口缩放与显示器分辨率限制，同时完整保留 HDMV / BD-J / Pop-up 菜单图层与实时 HDR→SDR 映射；Linux 无头端通过 4K Xvfb 虚拟根屏按片源原始分辨率瞬时抓取。截图落盘后自动在后台调用 [OptiPNG](https://optipng.sourceforge.net/)（未安装时平滑回退内置无损编码）纯无损压缩降体积，画质零损失。
- **截图一键上传图床（桌面端 + WebUI 统一支持）**
  - 内置 **Pixhost（免 API Key）**、**Slow.pics（免 API Key，自动关闭 `Optimize images` 保留原画无损 PNG，批量上传自动打包为单个合集）**、**PicX (`picx.cx`)**、**ImgBB**、**Chevereto (v3/v4)**、**Lsky Pro 兰空图床**及**自定义 HTTP Multipart** 图床支持，支持 HTTP 代理与系统 `HTTPS_PROXY` 继承。
  - 支持单张点击一键上传、画廊一键批量上传、可选截图后自动上传（自动等待 OptiPNG 无损降体积完成后再上传），并自动按 **BBCode 缩略图 / BBCode 原图 / 原图直链 / Markdown** 格式写入剪贴板，直贴 PT 发种简介。
- **HDMV IGS 菜单零切割线修复**
  - 联合拦截 `libvlccore.dll!spu_Render` 与 `ID3D11DeviceContext::RSSetViewports`，在 480p–8K 任意窗口尺寸下彻底消除多块拼接 HDMV IGS 菜单的 1px 镂空横竖缝隙。
- **纯 Rust 零依赖 BDInfo 解析器与专业三栏分析视图**
  - 直接解析 `BDMV/PLAYLIST/*.mpls`、`CLIPINF/*.clpi` 与 `STREAM/*.m2ts` 头部，支持共享片段自动分组（`Group`），提供精炼侧边栏与可一键展开的现代深/浅色三栏联动大窗（播放列表 / M2TS 流文件 / 轨道明细 / 章节分布 / 标准文本预览），支持一键复制 PT 站 **Quick Summary**、完整 BDInfo 报告、OGM 章节及导出 `.txt` 文件。
- **高顺手桌面与远程 WebUI 双形态工作台**
  - 一键静音高速跳过片头直达主菜单（底栏按钮 / 快捷键 `N` / 自动跳过片头选项）。
  - 独立 Win32 DWM 圆角浮层右键菜单与浮层 Tooltip，彻底解决 Win32 子窗口 Airspace 遮挡。
  - **单二进制内嵌 WebUI（`--web`）+ Docker 开箱即用**：在 Linux VPS / NAS / Docker 中通过浏览器直接浏览授权目录树、点击/遥控 4K BD-J / HDMV / DVD 菜单、实时调节 HDR 映射、无损截图预览下载、查看 BDInfo 与离线导出 HDMV IGS；内置 `--root` 目录白名单沙箱与可选 `--password` Cookie 鉴权。

---

## Linux VPS / NAS / Docker WebUI 部署

### 方式一：Docker Compose 一键部署（推荐，内置 VLC + JRE8 + Xvfb + BD-J 鼠标补丁）

```bash
git clone https://github.com/4Nest/BDMenuSnap.git
cd BDMenuSnap
# 编辑 docker-compose.yml，挂载媒体目录 /media:ro 并按需设置 BDMS_PASSWORD
docker compose up -d --build
```

浏览器打开 `http://<服务器IP>:8787` 即可远程操作蓝光菜单与无损截图。

### 方式二：Linux 原生编译单二进制（零桌面 GUI 依赖）

```bash
# 安装运行时依赖（仅跑 --bdinfo / --dump-hdmv 只需 ffmpeg）
sudo apt install -y ffmpeg optipng vlc-bin vlc-plugin-base vlc-plugin-video-output \
  libvlc5 libbluray2 libbluray-bdj openjdk-8-jre xvfb libx11-6 libxtst6

# 编译纯 CLI + 内嵌 WebUI 版本
cargo build --release --locked --no-default-features --features web

# 启动 WebUI（公网监听请务必设置 --password 或环境变量 BDMS_PASSWORD）
./target/release/bdmenu-snap --web \
  --listen 0.0.0.0:8787 \
  --root /data/bluray \
  --shots-dir /data/shots \
  --password "your-strong-password"
```

> Windows 本机也可直接运行 `bdmenu-snap.exe --web --root "D:\BluRay"` 启用同一套 WebUI。

---

## 快速开始（Windows 桌面版）

1. 从 [Releases](https://github.com/4Nest/BDMenuSnap/releases) 下载 `BDMenuSnap-v0.3.0-windows-x64.zip` 并解压。
2. 准备 VLC 与 Java 运行时（二选一）：
   - **便携模式（推荐）**：将 64 位 **VLC 3.0.21** 解压至程序同级 `runtime\vlc\`；如需运行 BD-J Java 菜单，将 64 位 **JRE 8** 解压至 `runtime\jre8\`。
   - **系统安装模式**：直接安装 64 位 VLC 3.0.x 与 JRE 8，或在「设置 → 引擎与解码」中指定自定义 VLC / JRE 路径。
3. **（强烈推荐）安装 BD-J 鼠标增强补丁**：从 Release 下载 `bdj-mouse-patch-libbluray-1.3.2.zip`，将其中两个 `.jar` 覆盖到 `runtime\vlc\plugins\access\`（或系统 VLC 同目录），即可解锁 4K 商业 BD-J 光盘精准鼠标点击与悬停高亮。
4. 双击 `bdmenu-snap.exe`，或将 BDMV / VIDEO_TS / ISO / 多盘合集目录拖入窗口即可开始操作。

---

## 从源码编译

### 环境要求
- Windows 10 / 11 x64
- Rust 工具链（`stable-x86_64-pc-windows-msvc`）
- Windows SDK（`build.rs` 会自动定位 `rc.exe` 嵌入应用图标与 DPI 清单）
- 可选：JDK 8+ 与 Python 3（仅重新编译 `patches/bdj_mouse` 时需要）

### 编译命令

```powershell
# 运行全部单元测试
cargo test --locked

# 编译 Release 版本
cargo build --release --locked

# 产物位于 target\release\bdmenu-snap.exe
```

### 重新编译 BD-J 鼠标补丁（可选）

```powershell
python patches/bdj_mouse/build_patch.py --vlc-dir runtime\vlc --jre-dir runtime\jre8
```

脚本会自动备份原始 `libbluray-j2se-1.3.2.jar` 与 `libbluray-awt-j2se-1.3.2.jar`，并将增强类重新打入运行时目录。

---

## 命令行（CLI）用法

```powershell
# 启动 GUI 并直接打开单盘、多盘合集目录或 ISO
bdmenu-snap.exe "D:\BluRay\DiscFolder"

# 探测原盘 / 多盘合集类型、区域码与轨道规格
bdmenu-snap.exe --inspect "D:\BluRay\DiscFolder"

# 纯 Rust 输出标准 BDInfo 报告（支持 --summary 仅输出 PT 站 Quick Summary）
bdmenu-snap.exe --bdinfo "D:\BluRay\DiscFolder"
bdmenu-snap.exe --bdinfo "D:\BluRay\DiscFolder" --summary

# 离线无损导出全部 HDMV 菜单页（支持 --clip 筛选与 --overlay-only 纯透明覆盖层）
bdmenu-snap.exe --dump-hdmv "D:\BluRay\DiscFolder" -o "D:\Shots\out"
bdmenu-snap.exe --dump-hdmv "D:\BluRay\DiscFolder" -o "D:\Shots\out" --overlay-only
```

---

## 快捷键一览

| 操作 / 快捷键 | 功能 |
|---|---|
| 画面左键 | 原生点击 Blu-ray（HDMV / BD-J）/ DVD 菜单按钮 |
| 画面右键 | 弹出统一风格 DWM 圆角快捷菜单（截图、跳过片头、主菜单、弹窗等） |
| `N` | 一键静音高速跳过片头直达主菜单（再按取消，进菜单自动恢复 `1×` 与音量） |
| `F12` / `S` | 智能截图（菜单态保留 HDMV/BD-J 按钮，正片态取原生分辨率 + 同步 HDR 映射）并复制剪贴板 |
| `Shift+F12` | 强制截取含菜单 / 弹窗按钮的完整画面（无损 PNG） |
| `↑ ↓ ← →` + `Enter` | 原盘菜单焦点导航与确认 |
| `M` / `P` | 顶部主菜单（Top Menu）/ 正片弹窗菜单（Pop-up Menu） |
| `Space` / `E` | 暂停继续 / 逐帧步进 |
| `[` / `]` 或 `Shift+←/→` | 快退 / 快进 10 秒 |
| `F` | `1×` / `8×` 播放倍速快速切换 |
| `X` / 画面滚轮 | 静音切换 / 平滑调节音量 |
| `F11` / `Esc` | 全屏切换 / 退出全屏或模态窗 |
| `Ctrl+O` / `Ctrl+Shift+O` | 打开 ISO/视频文件 / 打开原盘或合集文件夹 |
| `Ctrl+V` / `Ctrl+C` | 从剪贴板路径打开 / 复制最新截图 |
| `Ctrl+K` / `F1` | 全局命令面板 / 快捷键速查 |

---

## 开源协议与第三方声明

- 本仓库源代码采用 **[MIT License](LICENSE)** 开源。
- 运行时动态加载的第三方组件（[VLC / libVLC](https://www.videolan.org/)、[libbluray](https://code.videolan.org/videolan/libbluray)、OpenJDK / JRE 8、[FFmpeg](https://ffmpeg.org/)）各自遵循其原有开源协议（LGPL-2.1 / GPL-2.0 等），本仓库源码不包含第三方二进制发行包。
