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

`capture-winrar-context-menu.ps1` 是纯 ASCII 的：Windows PowerShell 5.1 读无 BOM 的
`.ps1` 时按 ANSI 解码，文件里带中文会把字符串字面量截断，直接报
`The string is missing the terminator`。
