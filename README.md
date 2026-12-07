<div align="center">

<img src="assets/icon-256.png" width="128" alt="Rove" />

# Rove

一个 Windows 文件管理器。

**单文件、绿色免安装，双击就能用。**

[English](README.en.md)

<p>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/built_with-Rust-dea584.svg" alt="Built with Rust"></a>
  <a href="https://slint.dev/"><img src="https://img.shields.io/badge/built_with-Slint-2379F4.svg" alt="Built with Slint"></a>
</p>

</div>

---

<p align="center"><img src="preview.png" alt="preview" /></p>

## 反馈与贡献

Rove 由我一个人维护，精力有限，**只接受 Pull Request**：issue 仅对协作者开放，想要的改动请直接提 PR。

**用 AI 写的代码一样欢迎。** 不论 Claude Code、Copilot 还是别的工具，只要求一条：你能看懂这段改动在做什么、出了问题愿意负责。提交前请自己跑一遍 `cargo build`，确认能编过。

构建方式、提交信息风格与代码约定见 [AGENTS.md](AGENTS.md)。

---

## 赞助

如果你觉得这个项目对你有帮助，可以请作者喝杯咖啡 ☕️

<details open>
  <summary><b>点击折叠赞赏码 (WeChat Pay)</b></summary>
  <br />
  <p align="center">
    <img src=".github/wechat_sponsor.png" width="250" />
    <br />
  </p>
  <p align="center">感谢您的支持！您的名字将被记录在 <a href="https://github.com/cap153/rove/blob/main/.github/SPONSOR.md#-%E6%84%9F%E8%B0%A2%E5%90%8D%E5%8D%95-backers">赞助者名单</a> 中。</p>
</details>

---

## 资源管理器行为差异

| 场景                          | 资源管理器       | Rove                                               |
|-------------------------------|------------------|----------------------------------------------------|
| 收起侧边栏                    | 不支持           | 拖至最窄自动收起，从收起状态向右拖恢复             |
| 同时查看多个目录              | 需要多开窗口     | 支持多标签；支持左右分屏                           |
| 查找文件                      | 中文名不支持拼音 | 中文名支持拼音，例如`wyyyy`可搜到`网易云音乐`      |
| 打开 / 另存为对话框定位文件夹 | 逐层点击目录树   | 吸附窗搜索，支持最近访问，中文名支持拼音           |
| 跨目录搬运文件                | 两个窗口之间拖动 | 暂存盘收集后一次复制 / 移动                        |
| 批量改名                      | 无               | 批量重命名，支持高亮、实时预览                     |
| 右键菜单                      | 固定             | 内置项可开关，系统项可按关键词隐藏，可加自定义动作 |

## 标签页与分屏

- **垂直标签页**：侧边栏`此电脑`右键菜单中开启。
- 分屏时 `Ctrl+W` 先关闭右栏，再按一次才关闭标签。
- 标签栏与地址栏支持滚轮横向滚动。
- 默认恢复上次的标签页：**设置 → 通用 → 启动时打开** 可改为每次打开「此电脑」。

<p align="center"><img src="preview2.png" alt="preview" /></p>

## 低内存模式和单实例

- **低内存模式**（默认开启）：关窗到托盘时释放全盘索引映射，并将工作集归还系统，常驻内存由上百 MB 降至个位数 MB；代价是再次唤出时首帧需要重新换入。
- 单实例：再次双击 `rove.exe`，或从别处执行「打开文件所在位置」，会在已打开的窗口中新开标签。

## 接管资源管理器

- 接管的路径会新开标签页。
- 不需要管理员权限，仅写入当前用户注册表（`HKCU`）。
- `Win+E` 一并接管。

## 操作说明

- 拖放：左键拖动；按住 `Ctrl` 为复制，按住 `Shift` 为移动，无修饰键时同盘移动、跨盘复制。拖放落点：文件夹、可执行文件、顶部面包屑、侧边栏条目、另一分屏。
- `Ctrl+Z` / `Ctrl+Y`：撤消 / 重做最近一次文件操作（复制、移动、重命名、新建、删除到回收站），批量重命名可整体撤消。仅对 Rove 自身的操作有效。
- 空白处双击返回上一级
- 网络位置随资源管理器同步，也可在侧边栏标题上右键添加。
- 侧边栏`此电脑`处鼠标右键可自定义侧边栏。

## 全盘搜索

- 在「此电脑」页的搜索框输入名称，检索全盘索引。
- 索引在后台生成并保存为文件，下次启动直接复用；具备管理员权限时读取 NTFS 文件表，否则普通遍历。
- 首次使用需完整扫描一次（几十秒至几分钟，视文件数量），期间可正常使用，状态栏显示进度。
- 在普通文件夹内输入时，先筛选当前目录，并自动并入子文件夹结果。

## 吸附窗

- Rove 在后台运行时，系统打开 / 另存为对话框旁会出现一条搜索框；输入文件夹名后回车或点击即跳转。
- 仅代为填写路径，不接管对话框自身的按钮，不向外发送数据。
- 主窗口关闭、托盘常驻时仍可使用。
- 只对系统自带的打开 / 另存为对话框有效。

## 暂存盘

- 右键「添加到暂存盘」，将不同目录的文件收进侧边栏暂存区；「复制」或「移动」一次完成。
- 支持跨标签收集。

## 批量重命名

- 选中文件后右键「批量重命名」：纯文本替换或正则替换，可只作用于文件名、只作用于扩展名，或两者。
- 右侧实时预览每一条改名结果，并标出会失败的条目（重名、非法字符、系统保留名、名字过长）。
- 确认后执行，未成功校验的条目不改动。

## 配置文件与数据

| 内容                                 | 位置                                    |
|--------------------------------------|-----------------------------------------|
| 设置、网络位置                       | `%APPDATA%\Rove\config.json`            |
| 右键菜单动作（可手改，注释会保留）   | `%APPDATA%\Rove\actions.toml`           |
| 搜索结果索引                         | `%LOCALAPPDATA%\Rove\index.bin`         |
| 「独立视图和排序」开启时的记忆       | `%APPDATA%\Rove\views.json`             |
| 接管前的注册表备份                   | `%APPDATA%\Rove\shell_integration.json` |
| 查到的新版本信息（未升级时用于提示） | `%APPDATA%\Rove\update.json`            |

删除上述文件即恢复初始状态。关闭「接管资源管理器」与「开机自启」后，对应注册表项自动删除。

## 构建

需要 Rust 工具链。

```bash
# Windows 本机
cargo build --release
```

产物是单个 `rove.exe`，复制到哪都能跑。

仓库里带了 `justfile`，装了 [just](https://github.com/casey/just) 之后不用记长命令：

```bash
just        # 不带参数 = 列出可用命令
just rel    # femtovg（OpenGL）release 构建
just skia   # Skia（Direct3D 12）release 构建
just all    # 两个渲染器的 release 都编译
```

`just skia` 需要在 Linux/WSL 上交叉编译 msvc 目标：

```bash
sudo pacman -S --needed clang lld llvm   # 其它发行版换成对应的包
rustup target add x86_64-pc-windows-msvc
cargo install cargo-xwin --locked
```

## 启动失败 / 窗口不出来

Rove 在硬件渲染初始化失败时会自动切 CPU 软件渲染，若仍然不行，手动指定：

```bat
set SLINT_BACKEND=winit-software
rove.exe
```

反过来强制走 GPU 就是 `set SLINT_BACKEND=winit-femtovg`。

## 已知限制

- 只测试过 Windows 10，64 位。
- 全局搜索只匹配**文件/文件夹名称**，不搜文件内容。
- 拖动文件复制到桌面时会阻塞界面，大文件建议改用 `Ctrl+C` / `Ctrl+V`。
- 默认索引只覆盖本地固态硬盘（机械硬盘可自行前往设置页开启）；网络盘、移动盘不进索引。
- 接管资源管理器只改当前用户设置，如果装了别的同类接管工具，可能互相覆盖。
- 如果上次关闭时窗口是最大化的，启动或从托盘唤起那一刻会有短暂白闪。

## 许可

GPL-3.0-only，全文见 [LICENSE](LICENSE)。

Rove 使用 [Slint](https://slint.dev/) 构建界面，Slint 以 `GPL-3.0-only` 或商业许可
双授权发布；本项目采用其中的 GPL-3.0，因此**分发编译好的 Rove 时需要一并提供源码**
（同样按 GPL-3.0）。不接受 GPL 的场合可以向 Slint 购买商业许可后再改用其他条款。

其他随附组件：

| 组件 | 许可 |
|---|---|
| [Slint](https://slint.dev/) | GPL-3.0-only / 商业许可 |
| [Lucide](https://lucide.dev/) 图标 | ISC（部分源自 Feather，MIT），见 `assets/menu-icons/LICENSE.txt` |
| [windows-rs](https://github.com/microsoft/windows-rs) | MIT / Apache-2.0 |

## 参考与致谢

界面与交互上参考过这些项目，也在这里说声谢谢：

| 项目                                                                        | 参考了                                                                                  |
|-----------------------------------------------------------------------------|-----------------------------------------------------------------------------------------|
| [PowerToys](https://github.com/microsoft/PowerToys)                         | 批量重命名的界面布局与交互（PowerRename）                                               |
| [pulse](https://github.com/jimmgreen/pulse)                                 | 接管资源管理器的思路（`IShellWindows` 自注册）、吸附窗贴边定位、侧栏磁盘容量的显示样式  |
| [zsdesk](https://github.com/qiu7824/zsdesk)                                 | 系统右键菜单、多标签 + Win32/COM 的实现路线调研（Rove 没有采用 DLL 注入接管资源管理器） |
| [sigma-file-manager](https://github.com/aleksey-hoffman/sigma-file-manager) | 文件管理器的界面组织与信息呈现、搜索索引                                                |
| [disktree](https://github.com/tobi/disktree)                                | 磁盘容量可视化的思路                                                                    |
| [stools](https://github.com/cap153/stools)                                  | 同作者的启动器，拼音搜索、Slint 窗口与快捷键处理的实践经验                              |
