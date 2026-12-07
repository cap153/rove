# docs/tools

压缩软件「打包界面」命令行调查留档。起因是想让 Rove 的右键菜单里多一条
「添加到压缩文件」（弹各压缩软件自己的打包界面，方便调压缩等级、分卷、密码），
但五款软件里只有 PeaZip 的开关是写在帮助里的，其余四款全是试出来的。

## 各款怎么弹出打包界面（均已实测）

| 软件 | 程序 | 命令 | 备注 |
|---|---|---|---|
| WinRAR | `WinRAR.exe` | `a -iext -- . <选中项…>` | 工作目录必须是目标文件夹（`.` 代表它）；少了 `-- .` 就一条都不弹 |
| 7-Zip | `7zG.exe` | `-ad a "<目录>\<名字>.zip" <选中项…>` | `-ad` 放在 `a` 前面或最后都行；包名可预填 |
| NanaZip | `NanaZipG.exe` | `-ad a "<目录>\<名字>.zip" <选中项…>` | 必须 G 版：`NanaZipC.exe` 忽略 `-ad`，`NanaZip.exe` 只会开文件管理器 |
| Bandizip | `Bandizip.exe` | `/archive_dlg "<目录>\<名字>.zip" <选中项…>` | 必须是斜杠；**斜杠后面必须紧跟包名参数**，不然第一个选中项会被当成参数吃掉 |
| PeaZip | `peazip.exe` | `-add2archive <选中项…>` | 取自它安装目录里的 SendTo 链接和 `res/share/batch/bat/*.bat` |

WinRAR 那条是唯一一条没法靠文档和字符串挖出来的：它的右键菜单来自 MSIX 打包的
shell 扩展（`RarExtPackage.msix` 里的 `desktop5:Verb Clsid="b41db860-64e4-11d2-9906-e49fadc173ca"`，
实现在 `RarExt.dll`），注册表里**没有**对应的 `command` 字符串，命令行是扩展在
代码里拼的。所以写了 `capture-winrar-context-menu.ps1`：监听进程创建 + 窗口标题，
你手动点一次右键菜单，它就把真实命令行打出来。

抓到的原始命令行（在「下载」文件夹空白处右键）：

```
"D:\my_program\winrar\WinRAR.exe" a -ep1  -scul -r0 -iext   -imon1 -- . <选中项…>
```

二分验证的结果：`-ep1`、`-scul`、`-r0`、`-imon1` 都可以去掉，**只有 `-iext` 和
`-- .` 是必需的**。另外 `-iext` 在 WinRAR 自己的帮助（`WinRAR.chm`）里查不到，
属于 shell 扩展内部标记，将来版本可能变，所以 Rove 里它单独成一条动作，
坏了也不影响「压缩到zip」那条主流程。

## 两个踩过的坑（都是实测出来的）

- **Bandizip**：`/archive_dlg` 后面那个参数是包名。不给的话 Bandizip 会把它位置上
  的第一个选中项当成参数，界面的列表里就少一个文件（选 3 个只进 2 个），而压缩
  结果也跟着少。给了包名还顺带预填了名字和 zip 格式。
- **NanaZip**：`-ad` 只有 GUI 版 `NanaZipG.exe` 认。`NanaZipC.exe`（控制台版）会
  直接忽略 `-ad` 静默建包，`NanaZip.exe`（文件管理器）会把命令当成「打开」。
  所以「压缩到zip」用 `NanaZipC.exe`，「添加到压缩文件」用 `NanaZipG.exe`。

## 脚本说明

`probe-index-refresh.ps1` 验证两条索引行为，只读日志、不截图：索引过期后「搜索时才补一轮」，
以及重建期间照常能搜（旧索引一直服务到新索引换上去）。
它自己起隔离的 `APPDATA` / `LOCALAPPDATA`，跑一次约 90 秒（要等索引过一分钟）。

`capture-winrar-context-menu.ps1` 是纯 ASCII 的：Windows PowerShell 5.1 读无 BOM 的
`.ps1` 时按 ANSI 解码，文件里带中文会把字符串字面量截断，直接报
`The string is missing the terminator`。

## 自动截图 / 自动化探测的坑（都是实测出来的）

`probe-window.ps1` + `probe-geometry.py` 是给 UI 问题取证用的组合：前者起 app、
截**全窗口**、可选滚轮；后者把截图量成「内容右边界 / 横向滑块 / 竖向滑块」，
用来判断「右边空没空、滚到底没有」——肉眼看缩略图基本看不准。

启动窗口、DPI、句柄这些「怎么拿到一张正确的截图」的坑写在脚本头注释里，不在这里
重复。这一节只记**脚本之外**、会咬到合成输入或让人误判的几条：

- **中文输入法（最坑的一条）**：输入法开启时，合成的 `SendKeys` / `keybd_event`
  经常被输入法上下文吃掉 —— 键入的字母进不去、`Alt+Left` 也不触发（表现为
  「日志里没有 `[nav] history jump`」）。必须先切美式键盘再发键：

  ```powershell
  $hkl = [User32]::LoadKeyboardLayout('00000409', 1)
  [User32]::PostMessage($hwnd, 0x0050 /* WM_INPUTLANGCHANGEREQUEST */, [IntPtr]::Zero, $hkl)
  [User32]::ActivateKeyboardLayout($hkl, 0)
  [Imm32]::ImmAssociateContextEx($hwnd, [IntPtr]::Zero, 0)   // 摘掉 IME 上下文
  ```

  切完 Ctrl+F / 键入 / Alt+Left 一次就通。`Alt+Left` 用 `keybd_event(0x12/0x25)`
  比 `SendKeys('%{LEFT}')` 稳，后者在焦点还停在搜索框时会被 TextInput 吞掉。
- **窗口没真正前台**：`SetForegroundWindow` 会被系统拦下，滚轮/按键全部丢。先点一下
  文件区（`mouse_event` 按下+抬起）再发输入，成功率高得多。
- **视图/路径记忆**：app 有按路径的视图记忆（`%LOCALAPPDATA%\Rove\views.json`），
  它优先于 `config.json` 的 `view_mode`。想让探针从指定视图开始，除了改 config
  还要删掉 `views.json`。config.json 必须**无 BOM**。
- **滚动位置注入**：合成滚轮仍不稳，所以 app 里留了探针钩子 —— `ROVE_PROBE_SCROLL_X`
  / `ROVE_PROBE_SCROLL_Y`（列表就位后把视口摆到指定像素）、`ROVE_PROBE_SPLIT=1`
  （自动开一次分屏）。普通启动时这些变量不存在，行为与线上一致。
- **诊断日志**：`ROVE_LOG=2` 才出 `logv!`。布局相关的四组（均按值节流，不刷屏）：
  `[state]`（视图 / y / x，重命名时带浮层现场）、`[collay]`（列布局）、
  `[sizer]`（视口尺寸变化）、`[view]`（切视图时的 save/restore）。
