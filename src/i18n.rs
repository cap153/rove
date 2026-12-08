//! src/i18n.rs
//! 界面文案：中文 / 英文两份，按设置里的「显示语言」切换。
//! `ZH` / `EN` 与 `ui/i18n.slint` 的 I18n.strings 下标一一对应。
//! 由脚本从 ui/*.slint 抽取生成；新增文案时同步更新两个数组。
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use super::{I18n, MainWindow};

pub const ZH: &[&str] = &[
    " 分钟",
    " 项",
    "(备用)",
    "(锁定)",
    "+ 新增动作",
    "一级菜单",
    "上次同步",
    "临时暂存托盘",
    "仅文件",
    "仅文件夹",
    "作用对象",
    "例如：Video",
    "例如：\"{target_path}\"",
    "例如：\\\\192.168.1.5\\Video",
    "例如：txt, md, rs（留空匹配全部）",
    "例如：用 VS Code 打开",
    "保存",
    "修改时间",
    "全局搜索结果展示上限",
    "全部",
    "全部恢复默认",
    "关闭时自动过滤具有隐藏属性的文件；开启时以半透明效果显示",
    "索引文件大小",
    "删除",
    "别名（可留空，留空取地址尾段）",
    "剩余",
    "参数模板",
    "取消",
    "取消绑定",
    "可执行程序绝对路径，或环境变量中的命令",
    "名称",
    "国",
    "国\n国\n国",
    "国♡❤",
    "国♡❤\n国♡❤\n国♡❤",
    "在文件上右键「添加到暂存盘」",
    "复制",
    "复制到此处",
    "大小",
    "层级归属（留空 = 一级菜单，输入新名称可新建二级菜单）",
    "已索引",
    "已索引项目",
    "已纳管驱动器",
    "搜索时会看一眼索引有多旧：超过这个时间就在后台重扫一遍，没人搜就不扫盘",
    "开关控制菜单项显隐；内置动作仅允许开关，自定义动作可编辑或删除。",
    "快捷键",
    "忽略与剪枝路径 (支持通配符)",
    "恢复",
    "输入路径、通配符或目录名 (如 **/*.log 或 my_program)",
    "执行路径",
    "搜索与索引",
    "搜索当前文件夹",
    "新建动作",
    "显示隐藏的文件、文件夹和驱动器",
    "暂存",
    "暂存区是空的",
    "服务器地址",
    "未索引",
    "未记录",
    "本地右键菜单",
    "正在读取…",
    "此文件夹为空",
    "浏览…",
    "添加",
    "添加备用绑定",
    "添加网络位置",
    "清空",
    "移动",
    "移除备用快捷键绑定",
    "索引过期后自动重建",
    "类型",
    "索引未构建",
    "编辑",
    "请按键...",
    "路径",
    "输入菜单上看到的文字(!开头为精确匹配)，回车添加",
    "连接",
    "适用扩展名（仅「仅文件」，逗号分隔，可空）",
    "选择",
    "通用",
    "重新扫描驱动器",
    "重置快捷键",
    "限制此电脑全盘秒搜返回的最佳匹配条目上限，保证虚拟列表丝滑滚动",
    "隐藏的系统菜单项",
    "驱动器检索范围",
    "显示语言",
    "跟随系统",
    "简体中文",
    "English",
    "启动时打开",
    "上次的标签页(包括分屏)",
    "电脑选项",
    "应用启动、视图与行为偏好。",
    "拼音检索、索引范围与缓存策略。",
    "开关控制菜单项显隐，关键词隐藏系统菜单项；自定义动作可编辑或删除。",
    "点击按键芯片即可录制新快捷键；修改会自动保存，支持单项或全部恢复默认。",
    "快速访问",
    "最近使用",
    "此电脑",
    "此",
    "网络位置",
    "网络位置(系统)",
    "回收站",
    "超大图标",
    "大图标",
    "中等图标",
    "小图标",
    "单列",
    "详细信息",
    "修改日期",
    "递增",
    "递减",
    "视图",
    "排序方式",
    "打开所在位置",
    "在资源管理器中显示",
    "桌面",
    "下载",
    "图片",
    "文档",
    "音乐",
    "视频",
    "添加到暂存盘",
    "在此处打开终端",
    "在终端中打开",
    "固定到快速访问",
    "剪切",
    "粘贴",
    "刷新",
    "已执行",
    "暂无，右键标题添加",
    "文件",
    "文件夹",
    "PNG 图像",
    "JPG 图像",
    "GIF 图像",
    "BMP 图像",
    "WebP 图像",
    "SVG 矢量图",
    "图标",
    "PSD 工程文件",
    "MP4 视频",
    "MKV 视频",
    "AVI 视频",
    "MOV 视频",
    "FLV 视频",
    "MP3 音频",
    "WAV 音频",
    "FLAC 音频",
    "AAC 音频",
    "OGG 音频",
    "PDF 文档",
    "文本文档",
    "Markdown 文档",
    "Word 文档",
    "Excel 工作表",
    "CSV 表格",
    "PowerPoint 演示文稿",
    "ZIP 压缩文件",
    "RAR 压缩文件",
    "7z 压缩文件",
    "TAR 归档",
    "GZIP 归档",
    "光盘镜像",
    "应用程序",
    "安装程序",
    "批处理脚本",
    "命令脚本",
    "PowerShell 脚本",
    "快捷方式",
    "网址",
    "TrueType 字体",
    "OpenType 字体",
    "Rust 源文件",
    "Python 脚本",
    "JavaScript 脚本",
    "TypeScript 脚本",
    "C 源文件",
    "C++ 源文件",
    "C 头文件",
    "Java 源文件",
    "Go 源文件",
    "JSON 文件",
    "TOML 配置",
    "YAML 配置",
    "XML 文档",
    "HTML 文档",
    "样式表",
    "Slint 界面",
    "Visual Studio 解决方案",
    "系统扩展",
    "系统文件",
    "可移动磁盘",
    "本地磁盘",
    "网络驱动器",
    "光盘驱动器",
    "虚拟磁盘",
    "未知",
    "桌",
    "下",
    "图",
    "文",
    "乐",
    "视",
    "回",
    "夹",
    "网",
    "索引已就绪",
    "正在构建索引...",
    "刚刚",
    "正在扫描...",
    "总容量",
    "文件操作",
    "导航与查看",
    "编辑与选择",
    "打开选中项",
    "重命名",
    "删除至回收站",
    "永久删除",
    "刷新当前目录",
    "清空筛选 / 取消",
    "聚焦搜索框",
    "全选",
    "通用设置",
    "还原到原位置",
    "彻底删除",
    "属性",
    "清空回收站",
    "新建文件夹",
    "管理右键动作",
    "粘贴（移动）",
    "取消固定",
    "当前",
    "新建标签时编辑地址栏",
    "打开新标签后自动进入地址栏编辑态，可直接输入路径。",
    "撤消",
    "重做",
    "盘符",
    "接管资源管理器",
    "在资源管理器打开文件夹、磁盘和此电脑时，改用 Rove 新标签打开。",
    "用 Rove 打开",
    "关闭其他",
    "关闭左侧",
    "关闭右侧",
    "开机自启动",
    "登录 Windows 时在后台常驻：托盘、文件对话框吸附、索引预热立即可用（不弹窗口）。",
    "复制路径",
    "已复制路径",
    "已复制 {} 项路径",
    "当前视图没有可打开的目录",
    "反选",
    // 251：标签栏右键菜单「关闭全部」（追加在末尾，见上方测试里的下标约定）。
    "关闭全部",
    // ---- 批量重命名（252 起；ui/batch_rename.slint 全部通过属性接收，不硬编码下标）----
    "批量重命名",             // 252 菜单项
    "批量重命名",             // 253 窗口标题
    "搜索",                   // 254
    "替换为",                 // 255
    "使用正则表达式",         // 256
    "匹配所有出现的对象",     // 257
    "区分大小写",             // 258
    "应用于",                 // 259
    "文件名 + 扩展名",        // 260
    "文件名",                 // 261
    "扩展名",                 // 262
    "原始",                   // 263
    "已重命名",               // 264
    "重命名",                 // 265
    "显示全部",               // 266
    "仅显示已重命名",         // 267
    "未更改",                 // 268
    "名称为空",               // 269
    "名称包含非法字符",       // 270
    "名称不能以空格或点结尾", // 271
    "名称是系统保留名",       // 272
    "名称过长",               // 273
    "目标名已存在",           // 274
    "与另一项的新名字重复",   // 275
    "已重命名 {} 项，跳过 {} 项", // 276
    "重命名失败",             // 277
    "没有可重命名的项",       // 278
    "无效的正则表达式",       // 279
    "字符串的开头",           // 280
    "字符串的末尾",           // 281
    "匹配任何字符",           // 282
    "匹配前面的一个或多个令牌", // 283
    "匹配前面的令牌零次或一次", // 284
    "匹配前面的令牌零次或多次", // 285
    "任何数字，[0-9] 的缩写",  // 286
    "[^0-9] 的非数字缩写",     // 287
    "单词字符，[a-zA-Z_0-9] 缩写", // 288
    "任何空白字符",            // 289
    "非空白字符，[^\\s] 的缩写", // 290
    "匹配单词边界",            // 291
    "标签页",                  // 292
    "关闭当前标签",            // 293
    "索引重建完成：{} 项",     // 294
    "拼音",                    // 295
    "主题色",                  // 296
    "亮",                      // 297
    "暗",                      // 298
    "后退",                    // 299
    "前进",                    // 300
    "上一级",                  // 301
    "正在搜索…已扫 {} 项",     // 302
    "没有可撤消的操作",         // 303
    "没有可重做的操作",         // 304
    "撤消复制",                 // 305
    "撤消移动",                 // 306
    "撤消删除",                 // 307
    "撤消新建",                 // 308
    "撤消重命名",               // 309
    "重做复制",                 // 310
    "重做移动",                 // 311
    "重做删除",                 // 312
    "重做新建",                 // 313
    "重做重命名",               // 314
    "搜索中不能拖放到当前分屏，请拖到具体的文件夹上", // 315
    // ---- 自建的「属性 / 重命名 / 快捷方式」（316 起，追加在末尾）----
    "创建快捷方式",           // 316
    "桌面快捷方式",           // 317
    "快捷方式",               // 318 快捷方式文件名里的那半截
    "已创建 {} 个快捷方式",   // 319
    "创建快捷方式失败：{}",   // 320
    // ---- 自建的「打开方式」（321 起）----
    "打开方式",               // 321
    "无法打开「打开方式」：{}", // 322
    // ---- 空白处右键：新建文本文档（323 起）----
    "新建文本文档",           // 323
    "创建文件失败：{}",       // 324
    // ---- 压缩软件关联（325 起）----
    "更新",                   // 325
    "更新全部",               // 326
    "一级菜单(压缩)",         // 327
    "添加到压缩文件",         // 328
    "解压文件",               // 329
    "解压到当前文件夹",       // 330
    "解压到\"{name}\\\"",    // 331
    "已更新压缩软件关联：{}", // 332
    "未检测到压缩软件（WinRAR / 7-Zip / Bandizip / PeaZip / NanaZip）", // 333
    "正在查找压缩软件…",      // 334
    "选中的分卷缺少第一卷，没法解压", // 335
    "已跳过 {} 个后续分卷",   // 336
    "点「更新」会重新扫描 WinRAR / 7-Zip / Bandizip / PeaZip / NanaZip 并填写动作。", // 337
    "系统菜单",               // 338
    "关闭后不再读取系统和第三方菜单项，右键只显示 Rove 内建项", // 339
    "默认压缩软件",           // 340
    "选择解压目标文件夹",     // 341
    "请输入服务器地址",       // 342
    "地址应形如 \\\\服务器 或 \\\\服务器\\共享名", // 343
    "删除失败", // 344
    "同名文件已存在", // 345
    "回收站不支持复制到此处；如需把这些文件放入回收站，请点「移动」", // 346
    "回收站已清空", // 347
    "已取消固定", // 348
    "文件夹已在快速访问中", // 349
    "无法将文件夹移动到自身或其子文件夹中", // 350
    "无法将文件拖放到此电脑", // 351
    "暂存盘为空（或文件已不存在）", // 352
    "有任务正在进行，请稍候", // 353
    "正在重新扫描驱动器并构建索引...", // 354
    "清空回收站失败", // 355
    "编辑网络地址", // 356
    "请先进入一个文件夹", // 357
    "请先进入目标文件夹", // 358
    "还原失败", // 359
    "还原失败（项目可能已被彻底删除）", // 360
    "这些项目已在回收站中", // 361
    "写入剪贴板失败：{}", // 362
    "创建文件夹失败：{}", // 363
    "已加入暂存盘 {} 项", // 364
    "已固定 {} 个文件夹到快速访问", // 365
    "已彻底删除 {} 项", // 366
    "已还原 {} 项到原位置", // 367
    "打开失败：{}", // 368
    "打开路径失败：{}", // 369
    "执行失败：{}", // 370
    "无法显示属性：{}", // 371
    "编辑动作", // 372
    "路径不存在：{}", // 373
    "重命名失败：{}", // 374
    "硬件渲染", // 375
    "关闭则使用软件渲染（CPU），改动后重启 rove 生效", // 376
    "重启 rove 后生效", // 377
    "硬件渲染不可用，已切换到软件渲染", // 378
    "独立视图和排序", // 379
    "每个文件夹各记自己的视图和排序；左右分屏互不影响", // 380
    "索引未加载（空闲时已让出内存）", // 381
    "未选择任何磁盘（索引为空）", // 382
    "低内存模式", // 383
    "关窗常驻托盘时释放索引内存，唤出时稍慢一点", // 384
    "打开目标位置", // 385
    "这个快捷方式的目标已不存在：{}", // 386
    "不能移动、改名或删除 Rove 自己", // 387
    "右键菜单不可用：请重启 Rove（可执行文件已被移动或删除）", // 388
    "没有可放置的位置", // 389
    "到", // 390
    "{} 已不存在，已打开此电脑", // 391
    "打开", // 392
    "禁止移动自己", // 393
    "禁止删除自己", // 394
    // ---- 右键「编辑」（395 起）----
    "编辑",                 // 395
    "无法启动编辑器：{}",   // 396
    "恢复",                 // 397
    // 398 设置页「编辑」动作的说明
    "名称固定；执行路径留空 = 系统默认编辑器；扩展名填了会追加在内置列表之后",
    // ---- 关于页（399 起）----
    "关于",               // 399
    "版本、构建信息、更新日志与开源许可。更新日志由提交历史生成。", // 400
    "版本",               // 401
    "构建",               // 402
    "更新日志",           // 403
    "当前版本",           // 404
    "复制",               // 405
    "已复制到剪贴板",     // 406
    "开源许可",           // 407
    "第三方组件",         // 408
    "新功能",             // 409
    "新设置",             // 410
    "改进",               // 411
    "修复",               // 412
    "检查更新",           // 413
    "检查中…",            // 414
    "已是最新版本",       // 415
    "发现新版本 {}",      // 416
    "打开发布页",         // 417
    "自动更新",           // 418
    "启动后查一次 GitHub 上的正式版，有新版自动下载，点「立即重启」换新", // 419
    "新版本更新内容",     // 420
    "压缩到zip",          // 421
    "发现新版本 {}，点击查看更新", // 422
    "发现新版本 {}，点击打开发布页", // 423
    "不能把整块磁盘拖进文件夹，请先进入磁盘再拖具体内容", // 424
    "多列", // 425
    "已剪切 {} 个回收站项目", // 426
    "已复制 {} 个回收站项目", // 427
    "已剪切 {} 项", // 428
    "已复制 {} 项", // 429
    "垂直标签页", // 430
    "副本", // 431
    "暂存盘为空",
    "暂存盘里有整块磁盘：请先进入磁盘再添加具体内容",
    "回收站里的条目不能这样搬动",
    "禁止操作自己",
    "整块磁盘、回收站条目和 Rove 自己不能加入暂存盘",
    "这些条目已经暂存过，或在其中某个文件夹里",
    "建索引时读 NTFS 目录总表（MFT）",
    "比逐层翻目录快得多；只在这一步申请权限，Rove 本身仍是普通权限，拖文件、右键菜单都不受影响",
    "按目录名排除",
    "这类目录（任意层级）整棵都不会进索引；名字不区分大小写",
    "输入目录名（如 my_program），回车添加",
    "索引重建完成：{} 项（未获管理员授权，本次为普通扫描）",
    "正在读取全盘索引…",
    "全盘索引构建中...",
    "正在安装索引服务…",
    "正在卸载索引服务…",
    "索引服务已装好，以后建索引不会再弹权限框",
    "索引服务没有装成（未获得管理员权限），建索引时仍会按需要申请权限",
    "索引服务已卸载",
    "索引服务没能卸载，稍后可以再试一次",
    "索引服务的程序还是旧版，请在设置里把「读 NTFS 目录总表」关掉再打开一次",
    "立即重启",
    "正在下载 {}%",
    "已经下载 {}",
    "替换程序失败，请手动下载新版本",
    "正在重启以使用新版",
    "新版已就位，重新打开 Rove 即可",
    "发现新版本 {}，正在下载 {}%",
    "已经下载 {}，点击立即重启",
];

pub const EN: &[&str] = &[
    " min",
    " items",
    "(Alt)",
    "(Locked)",
    "+ Add Action",
    "Top level",
    "Last sync",
    "Staging Tray",
    "Files only",
    "Folders only",
    "Applies to",
    "e.g. Video",
    "e.g. \"{target_path}\"",
    "e.g. \\\\192.168.1.5\\Video",
    "e.g. txt, md, rs (empty matches all)",
    "e.g. Open with VS Code",
    "Save",
    "Date modified",
    "Global search result limit",
    "All",
    "Reset all to default",
    "Off: filter hidden items; On: show them semi-transparent",
    "Index file size",
    "Delete",
    "Alias (optional; defaults to last path segment)",
    "Free space",
    "Arguments",
    "Cancel",
    "Unbind",
    "Absolute path to executable, or a command on PATH",
    "Name",
    "国",
    "国\n国\n国",
    "国♡❤",
    "国♡❤\n国♡❤\n国♡❤",
    "Right-click a file and choose \"Add to staging tray\"",
    "Copy",
    "Copy here",
    "Size",
    "Group (empty = top level; enter a name to create a submenu)",
    "Indexed",
    "Indexed items",
    "Managed drives",
    "Checked while you search: once the index is older than this, it is rebuilt in the background. No searching, no disk activity",
    "Toggles control menu visibility; built-ins can only be toggled, custom actions can be edited or deleted.",
    "Shortcuts",
    "Ignore & prune paths (wildcards supported)",
    "Restore",
    "Path, wildcard or folder name (e.g. **/*.log, my_program)",
    "Executable",
    "Search & Indexing",
    "Search current folder",
    "New action",
    "Show hidden files, folders and drives",
    "Stage",
    "Staging tray is empty",
    "Server address",
    "Not indexed",
    "Not recorded",
    "Context menu",
    "Reading…",
    "This folder is empty",
    "Browse…",
    "Add",
    "Add alternate binding",
    "Add network location",
    "Clear",
    "Move",
    "Remove alternate shortcut",
    "Rebuild the index once it gets stale",
    "Type",
    "Index not built",
    "Edit",
    "Press a key...",
    "Path",
    "Type the menu text (prefix ! for exact match), press Enter to add",
    "Connect",
    "Extensions (files only, comma-separated, optional)",
    "Select",
    "General",
    "Rescan drives",
    "Reset shortcuts",
    "Cap the best matches returned by global search to keep the list smooth",
    "Hidden system menu items",
    "Drives to index",
    "Display language",
    "Follow system",
    "简体中文",
    "English",
    "Startup with",
    "Last tabs (including split view)",
    "This PC",
    "Startup, view and behavior preferences.",
    "Pinyin search, index scope and cache settings.",
    "Toggle menu items, hide system items by keyword; edit or delete custom actions.",
    "Click a key chip to record a shortcut; changes save automatically.",
    "Quick access",
    "Recent",
    "This PC",
    "T",
    "Network locations",
    "Network locations (system)",
    "Recycle Bin",
    "Extra large icons",
    "Large icons",
    "Medium icons",
    "Small icons",
    "Single column",
    "Details",
    "Date modified",
    "Ascending",
    "Descending",
    "View",
    "Sort by",
    "Open location",
    "Show in Explorer",
    "Desktop",
    "Downloads",
    "Pictures",
    "Documents",
    "Music",
    "Videos",
    "Add to staging tray",
    "Open in Terminal here",
    "Open in Terminal",
    "Pin to Quick access",
    "Cut",
    "Paste",
    "Refresh",
    "Executed",
    "Empty — right-click the header to add",
    "File",
    "Folder",
    "PNG image",
    "JPG image",
    "GIF image",
    "BMP image",
    "WebP image",
    "SVG vector image",
    "Icon",
    "PSD document",
    "MP4 video",
    "MKV video",
    "AVI video",
    "MOV video",
    "FLV video",
    "MP3 audio",
    "WAV audio",
    "FLAC audio",
    "AAC audio",
    "OGG audio",
    "PDF document",
    "Text document",
    "Markdown document",
    "Word document",
    "Excel worksheet",
    "CSV table",
    "PowerPoint presentation",
    "ZIP archive",
    "RAR archive",
    "7z archive",
    "TAR archive",
    "GZIP archive",
    "Disc image",
    "Application",
    "Installer",
    "Batch script",
    "Command script",
    "PowerShell script",
    "Shortcut",
    "URL",
    "TrueType font",
    "OpenType font",
    "Rust source",
    "Python script",
    "JavaScript script",
    "TypeScript script",
    "C source",
    "C++ source",
    "C header",
    "Java source",
    "Go source",
    "JSON file",
    "TOML config",
    "YAML config",
    "XML document",
    "HTML document",
    "Stylesheet",
    "Slint UI",
    "Visual Studio solution",
    "System extension",
    "System file",
    "Removable Disk",
    "Local Disk",
    "Network Drive",
    "CD Drive",
    "RAM Disk",
    "Unknown",
    "D",
    "L",
    "P",
    "U",
    "M",
    "V",
    "R",
    "F",
    "N",
    "Index ready",
    "Building index...",
    "just now",
    "Scanning...",
    "Total",
    "File operations",
    "Navigation & view",
    "Editing & selection",
    "Open selection",
    "Rename",
    "Move to Recycle Bin",
    "Delete permanently",
    "Refresh current folder",
    "Clear filter / cancel",
    "Focus search box",
    "Select all",
    "General",
    "Restore to original location",
    "Delete permanently",
    "Properties",
    "Empty Recycle Bin",
    "New folder",
    "Manage context menu actions",
    "Paste (move)",
    "Unpin",
    "current",
    "Edit address bar on new tab",
    "Enter path editing automatically when opening a new tab.",
    "Undo",
    "Redo",
    "Drive",
    "Take over Explorer",
    "Open folders, drives and This PC in a new Rove tab instead of Explorer.",
    "Open with Rove",
    "Close others",
    "Close to the left",
    "Close to the right",
    "Start with Windows",
    "Stay resident in the background after sign-in: tray, dialog attach and index warm-up (no window).",
    "Copy path",
    "Path copied",
    "Copied {} item paths",
    "No folder to open a terminal in",
    "Invert selection",
    "Close all",
    "Batch rename",
    "Batch rename",
    "Search",
    "Replace with",
    "Use regular expressions",
    "Match all occurrences",
    "Match case",
    "Apply to",
    "Filename + extension",
    "Filename",
    "Extension",
    "Original",
    "Renamed",
    "Rename",
    "Show all",
    "Show renamed only",
    "Unchanged",
    "Name is empty",
    "Name contains invalid characters",
    "Name cannot end with a space or period",
    "Name is a reserved device name",
    "Name is too long",
    "Target name already exists",
    "Duplicates another item's new name",
    "Renamed {}, skipped {}",
    "Rename failed",
    "Nothing to rename",
    "Invalid regular expression",
    "Start of the string",
    "End of the string",
    "Matches any character",
    "Matches one or more of the preceding token",
    "Matches the preceding token zero or one time",
    "Matches the preceding token zero or more times",
    "Any digit, shorthand for [0-9]",
    "Any non-digit, shorthand for [^0-9]",
    "Word character, shorthand for [a-zA-Z_0-9]",
    "Any whitespace character",
    "Any non-whitespace character, shorthand for [^\\s]",
    "Matches a word boundary",
    "Tabs",
    "Close current tab",
    "Index rebuilt: {} entries",
    "Pinyin",
    "Theme",
    "Light",
    "Dark",
    "Back",
    "Forward",
    "Up one level",
    "Searching… scanned {} items",
    "Nothing to undo",
    "Nothing to redo",
    "Undo copy",
    "Undo move",
    "Undo delete",
    "Undo new folder",
    "Undo rename",
    "Redo copy",
    "Redo move",
    "Redo delete",
    "Redo new folder",
    "Redo rename",
    "Can't drop into this pane while searching; drop it on a folder instead",
    "Create shortcut",
    "Desktop shortcut",
    "Shortcut",
    "Created {} shortcut(s)",
    "Couldn't create the shortcut: {}",
    "Open with",
    "Couldn't open the Open-with dialog: {}",
    "New text document",
    "Couldn't create the file: {}",
    "Update",
    "Update all",
    "Top-level (archives)",
    "Add to archive",
    "Extract files",
    "Extract here",
    "Extract to \"{name}\\\"",
    "Archive tool updated: {}",
    "No archive tool found (WinRAR / 7-Zip / Bandizip / PeaZip / NanaZip)",
    "Looking for an archive tool…",
    "The first volume of the selected split archive is missing",
    "Skipped {} follow-up volumes",
    "Update rescans WinRAR / 7-Zip / Bandizip / PeaZip / NanaZip and fills in the archive actions.",
    "System menu",
    "When off, system and third-party items are not loaded; the menu shows only Rove's own items",
    "Default archive tool",
    "Extract to folder",
    "Enter a server address",
    "Address should look like \\\\server or \\\\server\\share",
    "Delete failed",
    "A file with the same name already exists",
    "Copying to the Recycle Bin is not supported; use “Move” to put these files in the Recycle Bin",
    "Recycle Bin emptied",
    "Unpinned",
    "That folder is already in Quick access",
    "Can't move a folder into itself or its subfolder",
    "Can't drop files onto This PC",
    "The staging tray is empty (or the files no longer exist)",
    "A task is running, please wait",
    "Rescanning drives and rebuilding the index…",
    "Couldn't empty the Recycle Bin",
    "Edit network address",
    "Open a folder first",
    "Open the target folder first",
    "Restore failed",
    "Restore failed (the item may have been permanently deleted)",
    "These items are already in the Recycle Bin",
    "Couldn't write to the clipboard: {}",
    "Couldn't create the folder: {}",
    "Added {} item(s) to the staging tray",
    "Pinned {} folder(s) to Quick access",
    "Permanently deleted {} item(s)",
    "Restored {} item(s) to the original location",
    "Couldn't open: {}",
    "Couldn't open the path: {}",
    "Failed: {}",
    "Couldn't show properties: {}",
    "Edit action",
    "The path does not exist: {}",
    "Rename failed: {}",
    "Hardware rendering",
    "Off uses software (CPU) rendering; restart rove to apply",
    "Takes effect after you restart rove",
    "Hardware rendering is unavailable; switched to software rendering",
    "Per-folder view and sort",
    "Each folder keeps its own view and sort; the two panes are independent",
    "Index not loaded (memory released while idle)",
    "No disk selected (index is empty)",
    "Low memory mode",
    "Release index memory while resident in the tray; waking up takes a moment longer",
    "Open target location",
    "This shortcut's target no longer exists: {}",
    "Rove can't move, rename or delete itself",
    "Context menu unavailable: restart Rove (its executable was moved or deleted)",
    "Nowhere to drop",
    " to ",
    "{} no longer exists - opened This PC",
    "Open",
    "Can't move Rove itself",
    "Can't delete Rove itself",
    "Edit",
    "Couldn't start the editor: {}",
    "Restore",
    "Name is fixed; leave the program empty to use the system default editor; extensions you add are appended to the built-in list",
    // ---- About page ----
    "About",              // 399
    "Version, build, release notes and open-source licenses. Release notes are generated from the commit history.", // 400
    "Version",            // 401
    "Build",              // 402
    "Release notes",      // 403
    "Current",            // 404
    "Copy",               // 405
    "Copied to clipboard", // 406
    "Licenses",           // 407
    "Third-party components", // 408
    "New",                // 409
    "Setting",            // 410
    "Improved",           // 411
    "Fixed",              // 412
    "Check for updates",  // 413
    "Checking…",          // 414
    "You're up to date",  // 415
    "Version {} is available", // 416
    "Open release page",  // 417
    "Update automatically", // 418
    "Checks GitHub once per launch and downloads a new version; use Restart now to switch", // 419
    "What's new",         // 420
    "Compress to zip",    // 421
    "Version {} is available, click for details", // 422
    "Version {} is available, click to open the release page", // 423
    "Can't drop a whole drive into a folder. Open the drive and drag its contents instead", // 424
    "Columns", // 425
    "Cut {} Recycle Bin items", // 426
    "Copied {} Recycle Bin items", // 427
    "Cut {} items", // 428
    "Copied {} items", // 429
    "Vertical tabs", // 430
    // 拖拽卡片上跟在动词后面的半句：「复制」+「副本」/「Copy」+「 here」。
    " here", // 431
    "The staging tray is empty",
    "The staging tray holds a whole drive: open the drive and add its contents instead",
    "Recycle Bin items can't be moved this way",
    "Rove can't operate on itself",
    "A whole drive, Recycle Bin items and Rove itself can't be added to the staging tray",
    "Those items are already staged, or inside one of the staged folders",
    "Read the NTFS file table (MFT) when building the index",
    "Much faster than walking folders; only this step asks for elevation, Rove itself stays unelevated, so drag-and-drop and context menus keep working",
    "Skip by folder name",
    "These folder names are skipped at any depth; matching is case-insensitive",
    "Folder name (e.g. my_program), Enter to add",
    "Index rebuilt: {} entries (no administrator approval, ordinary scan used)",
    "Reading the search index…",
    "Building the search index…",
    "Installing the index service…",
    "Removing the index service…",
    "Index service installed; building the index won't ask for permissions again",
    "The index service could not be installed (no administrator approval); building the index will still ask",
    "Index service removed",
    "The index service could not be removed; try again later",
    "The index service is running an older build; turn 「Read the NTFS file table」 off and on again in Settings",
    "Restart now",
    "Downloading {}%",
    "Downloaded {}",
    "Couldn't replace the program; download the new version manually",
    "Restarting to use the new version",
    "The new version is in place; open Rove again to use it",
    "Version {} is available, downloading {}%",
    "Downloaded {}; click to restart now",
];

/// 把设置里的语言选项解析成实际使用的字典。
fn is_zh(language: &str) -> bool {
    match language {
        "zh-CN" => true,
        "en" => false,
        _ => system_is_chinese(), // 跟随系统
    }
}

pub fn strings_for(language: &str) -> Vec<SharedString> {
    let src = if is_zh(language) { ZH } else { EN };
    src.iter().map(|s| SharedString::from(*s)).collect()
}

/// Rust 侧也按同一份字典取文案：设置页标题/导航等由代码生成的文本，
/// 必须与 Slint 里 I18n.strings 的取值一致（设置页用标题比较切子页）。
/// 供 Rust 侧按语言分支拼装带数字的句子。
pub fn is_chinese(language: &str) -> bool { is_zh(language) }

/// 中文键 → 字典下标。
///
/// 以前每个 `text()` 都拿 `ZH.iter().position(...)` 线性扫一遍整张表：一次行重建
/// 有几十行、每行都要翻译类型文案，一秒重建几十次，等于每秒几十万次字符串比较。
/// 建一张索引表（一次 ~300 次插入）之后每次查词是哈希查找。
fn text_index() -> &'static std::collections::HashMap<&'static str, usize> {
    static INDEX: std::sync::OnceLock<std::collections::HashMap<&'static str, usize>> =
        std::sync::OnceLock::new();
    INDEX.get_or_init(|| {
        let mut map = std::collections::HashMap::with_capacity(ZH.len());
        for (i, key) in ZH.iter().enumerate() {
            // 重复键保留第一条，与旧的 `position()` 语义一致。
            map.entry(*key).or_insert(i);
        }
        map
    })
}

pub fn text(language: &str, zh_key: &str) -> SharedString {
    match text_index().get(zh_key) {
        Some(&i) => SharedString::from((if is_zh(language) { ZH } else { EN })[i]),
        None => SharedString::from(zh_key),
    }
}

pub fn apply(ui: &MainWindow, language: &str) {
    let values = strings_for(language);
    ui.global::<I18n>()
        .set_strings(ModelRc::new(VecModel::from(values)));
}

#[cfg(windows)]
fn system_is_chinese() -> bool {
    use std::sync::OnceLock;
    use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
    static CACHE: OnceLock<bool> = OnceLock::new();
    *CACHE.get_or_init(|| {
        // LANGID 低 10 位是主语言 id，0x04 = 中文。
        (unsafe { GetUserDefaultUILanguage() } & 0x3ff) == 0x04
    })
}

#[cfg(not(windows))]
fn system_is_chinese() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 运行时查表是「中文原文 → 下标 → 另一种语言」：`self.tr("xxx")` 里的
    /// `xxx` 必须是数组里真实存在的中文原文，否则 `text()` 会原样返回这个键，
    /// 界面上就会出现 `到 {}` 这种带占位符的字面量（真机上就踩过：
    /// 文案改成「到」之后 Rust 还在查 `"到 {}"`，中英文界面都显示 `到 {}`）。
    #[test]
    fn lookup_keys_exist_in_chinese_table() {
        for key in [
            "复制",
            "移动",
            "删除",
            "回收站",
            "到",
            "没有可放置的位置",
            "打开",
            "禁止移动自己",
            "禁止删除自己",
            "副本",
        ] {
            assert!(
                text_index().contains_key(key),
                "界面查表用了字典里没有的键：{key}"
            );
        }
        assert_eq!(text("en", "到").as_str(), " to ");
        assert_eq!(text("en", "复制").as_str(), "Copy");
        assert_eq!(text("en", "移动").as_str(), "Move");
        assert_eq!(text("en", "打开").as_str(), "Open");
        assert_eq!(text("en", "禁止删除自己").as_str(), "Can't delete Rove itself");
    }

    /// 压缩关联项的标签必须能在字典里查到。
    ///
    /// 真实踩过的坑：动作标签与字典键的反斜杠位置曾经差一个字符（`"{name}"\`
    /// 对上 `"{name}\"`），`tr()` 查不到就原样返回中文 —— 英文界面里那一项
    /// 永远是中文。标签的写法跟 WinRAR 自己的菜单一致：反斜杠在引号里面。
    #[test]
    fn archive_labels_are_translated() {
        for a in crate::ops::actions::archive_actions(None) {
            let en = text("en", &a.label);
            assert_ne!(en.as_str(), a.label.as_str(), "压缩项标签没有英文译文：{}", a.label);
        }
    }

    #[test]
    fn dictionaries_are_aligned() {
        assert_eq!(ZH.len(), EN.len());
        // 更新下载相关的四句（追加在末尾，453–456）。
        assert_eq!(ZH[418], "自动更新");
        assert_eq!(EN[418], "Update automatically");
        assert_eq!(ZH[453], "立即重启");
        assert_eq!(EN[453], "Restart now");
        assert_eq!(ZH[454], "正在下载 {}%");
        assert_eq!(EN[455], "Downloaded {}");
        assert_eq!(EN[456], "Couldn't replace the program; download the new version manually");
        assert_eq!(ZH[457], "正在重启以使用新版");
        assert_eq!(ZH[79], "通用");
        assert_eq!(EN[79], "General");
        assert_eq!(ZH[85], "显示语言");
        assert_eq!(EN[85], "Display language");
        // 「此电脑」表头第一列的「盘符」：ui/file_list.slint 里硬编码了 237，
        // 新增文案必须追加在数组末尾、不能插队，否则这个下标会指向别的词。
        assert_eq!(ZH[237], "盘符");
        assert_eq!(EN[237], "Drive");
        // 搜索中的空列表占位文案（`ui/file_list.slint` 的默认值仍是 61）。
        assert_eq!(ZH[302], "正在搜索…已扫 {} 项");
        assert_eq!(EN[302], "Searching… scanned {} items");
        // Ctrl+Z / Ctrl+Y 的空栈提示（追加在末尾，303 / 304）。
        assert_eq!(ZH[303], "没有可撤消的操作");
        assert_eq!(EN[303], "Nothing to undo");
        assert_eq!(ZH[304], "没有可重做的操作");
        assert_eq!(EN[304], "Nothing to redo");
        // 空白处右键菜单里的撤消 / 重做项（追加在末尾，305–314）。
        assert_eq!(ZH[305], "撤消复制");
        assert_eq!(EN[305], "Undo copy");
        assert_eq!(ZH[306], "撤消移动");
        assert_eq!(EN[306], "Undo move");
        assert_eq!(ZH[307], "撤消删除");
        assert_eq!(EN[307], "Undo delete");
        assert_eq!(ZH[308], "撤消新建");
        assert_eq!(EN[308], "Undo new folder");
        assert_eq!(ZH[309], "撤消重命名");
        assert_eq!(EN[309], "Undo rename");
        assert_eq!(ZH[310], "重做复制");
        assert_eq!(EN[310], "Redo copy");
        assert_eq!(ZH[311], "重做移动");
        assert_eq!(EN[311], "Redo move");
        assert_eq!(ZH[312], "重做删除");
        assert_eq!(EN[312], "Redo delete");
        assert_eq!(ZH[313], "重做新建");
        assert_eq!(EN[313], "Redo new folder");
        assert_eq!(ZH[314], "重做重命名");
        assert_eq!(EN[314], "Redo rename");
        // 搜索状态下拖回本栏的拒绝提示。
        assert_eq!(ZH[315], "搜索中不能拖放到当前分屏，请拖到具体的文件夹上");
        // 自建的快捷方式动作（追加在末尾，316–320）。
        assert_eq!(ZH[316], "创建快捷方式");
        assert_eq!(EN[316], "Create shortcut");
        assert_eq!(ZH[317], "桌面快捷方式");
        assert_eq!(EN[317], "Desktop shortcut");
        assert_eq!(ZH[318], "快捷方式");
        assert_eq!(EN[318], "Shortcut");
        assert_eq!(ZH[319], "已创建 {} 个快捷方式");
        assert_eq!(EN[319], "Created {} shortcut(s)");
        assert_eq!(ZH[320], "创建快捷方式失败：{}");
        // 「打开方式」（追加在末尾，321–322）。
        assert_eq!(ZH[321], "打开方式");
        assert_eq!(EN[321], "Open with");
        assert_eq!(ZH[322], "无法打开「打开方式」：{}");
        assert_eq!(EN[322], "Couldn't open the Open-with dialog: {}");
        // 右键「编辑」（追加在末尾，395–396）。
        assert_eq!(ZH[395], "编辑");
        assert_eq!(EN[395], "Edit");
        assert_eq!(ZH[396], "无法启动编辑器：{}");
        assert_eq!(EN[396], "Couldn't start the editor: {}");
        assert_eq!(ZH[397], "恢复");
        assert_eq!(EN[397], "Restore");
        // 空白处「新建文本文档」（追加在末尾，323–324）。
        assert_eq!(ZH[323], "新建文本文档");
        assert_eq!(EN[323], "New text document");
        assert_eq!(ZH[324], "创建文件失败：{}");
        assert_eq!(EN[324], "Couldn't create the file: {}");
        // 压缩软件关联（325 起）。
        assert_eq!(ZH[325], "更新");
        assert_eq!(EN[325], "Update");
        assert_eq!(ZH[326], "更新全部");
        assert_eq!(EN[326], "Update all");
        assert_eq!(ZH[327], "一级菜单(压缩)");
        assert_eq!(EN[327], "Top-level (archives)");
        assert_eq!(ZH[328], "添加到压缩文件");
        assert_eq!(EN[328], "Add to archive");
        assert_eq!(ZH[329], "解压文件");
        assert_eq!(EN[329], "Extract files");
        assert_eq!(ZH[330], "解压到当前文件夹");
        assert_eq!(EN[330], "Extract here");
        assert_eq!(ZH[421], "压缩到zip");
        assert_eq!(EN[421], "Compress to zip");
        assert_eq!(ZH[422], "发现新版本 {}，点击查看更新");
        assert_eq!(EN[422], "Version {} is available, click for details");
        assert_eq!(ZH[423], "发现新版本 {}，点击打开发布页");
        // 首次全盘搜索要先把索引读进内存：那几秒别写「此文件夹为空」（444）。
        assert_eq!(ZH[444], "正在读取全盘索引…");
        assert_eq!(EN[444], "Reading the search index…");
        assert_eq!(ZH[445], "全盘索引构建中...");
        assert_eq!(EN[445], "Building the search index…");
        // 索引服务装 / 卸的四种结果（446–451）。
        assert_eq!(ZH[446], "正在安装索引服务…");
        assert_eq!(EN[446], "Installing the index service…");
        assert_eq!(ZH[451], "索引服务没能卸载，稍后可以再试一次");
        assert_eq!(EN[451], "The index service could not be removed; try again later");
        assert_eq!(ZH[452], "索引服务的程序还是旧版，请在设置里把「读 NTFS 目录总表」关掉再打开一次");
        assert_eq!(EN[423], "Version {} is available, click to open the release page");
        assert_eq!(ZH[331], "解压到\"{name}\\\"");
        assert_eq!(EN[331], "Extract to \"{name}\\\"");
        assert_eq!(ZH[332], "已更新压缩软件关联：{}");
        assert_eq!(EN[332], "Archive tool updated: {}");
        assert_eq!(ZH[334], "正在查找压缩软件…");
        assert_eq!(ZH[335], "选中的分卷缺少第一卷，没法解压");
        assert_eq!(EN[335], "The first volume of the selected split archive is missing");
        assert_eq!(ZH[336], "已跳过 {} 个后续分卷");
        assert_eq!(EN[336], "Skipped {} follow-up volumes");
        assert!(ZH[337].contains("WinRAR / 7-Zip / Bandizip"));
        assert_eq!(ZH[338], "系统菜单");
        assert_eq!(EN[338], "System menu");
        assert!(ZH[339].contains("只显示 Rove 内建项"));
        assert!(EN[339].contains("only Rove's own items"));
        assert_eq!(ZH[340], "默认压缩软件");
        assert_eq!(EN[340], "Default archive tool");
        assert_eq!(ZH[341], "选择解压目标文件夹");
        // 「添加网络位置」弹窗的两条校验提示（原先没进字典，英文界面直接显示中文）。
        assert_eq!(ZH[342], "请输入服务器地址");
        assert_eq!(EN[342], "Enter a server address");
        assert_eq!(ZH[343], "地址应形如 \\\\服务器 或 \\\\服务器\\共享名");
        assert_eq!(EN[343], "Address should look like \\\\server or \\\\server\\share");
        // 同一批漏译：这些提示以前直接用中文原串，英文界面里全是中文。
        for (i, zh, en) in [
            (344, "删除失败", "Delete failed"),
            (345, "同名文件已存在", "A file with the same name already exists"),
            (346, "回收站不支持复制到此处；如需把这些文件放入回收站，请点「移动」", "Copying to the Recycle Bin is not supported; use “Move” to put these files in the Recycle Bin"),
            (347, "回收站已清空", "Recycle Bin emptied"),
            (348, "已取消固定", "Unpinned"),
            (349, "文件夹已在快速访问中", "That folder is already in Quick access"),
            (350, "无法将文件夹移动到自身或其子文件夹中", "Can't move a folder into itself or its subfolder"),
            (351, "无法将文件拖放到此电脑", "Can't drop files onto This PC"),
            (352, "暂存盘为空（或文件已不存在）", "The staging tray is empty (or the files no longer exist)"),
            (353, "有任务正在进行，请稍候", "A task is running, please wait"),
            (354, "正在重新扫描驱动器并构建索引...", "Rescanning drives and rebuilding the index…"),
            (355, "清空回收站失败", "Couldn't empty the Recycle Bin"),
            (356, "编辑网络地址", "Edit network address"),
            (357, "请先进入一个文件夹", "Open a folder first"),
            (358, "请先进入目标文件夹", "Open the target folder first"),
            (359, "还原失败", "Restore failed"),
            (360, "还原失败（项目可能已被彻底删除）", "Restore failed (the item may have been permanently deleted)"),
            (361, "这些项目已在回收站中", "These items are already in the Recycle Bin"),
        ] {
            assert_eq!(ZH[i], zh, "下标 {i} 的中文不对");
            assert_eq!(EN[i], en, "下标 {i} 的英文不对");
        }
        // 状态栏那些 trf 模板同样漏了对照（英文界面会显示中文）。
        for (i, zh, en) in [
            (362, "写入剪贴板失败：{}", "Couldn't write to the clipboard: {}"),
            (363, "创建文件夹失败：{}", "Couldn't create the folder: {}"),
            (364, "已加入暂存盘 {} 项", "Added {} item(s) to the staging tray"),
            (365, "已固定 {} 个文件夹到快速访问", "Pinned {} folder(s) to Quick access"),
            (366, "已彻底删除 {} 项", "Permanently deleted {} item(s)"),
            (367, "已还原 {} 项到原位置", "Restored {} item(s) to the original location"),
            (368, "打开失败：{}", "Couldn't open: {}"),
            (369, "打开路径失败：{}", "Couldn't open the path: {}"),
            (370, "执行失败：{}", "Failed: {}"),
            (371, "无法显示属性：{}", "Couldn't show properties: {}"),
            (372, "编辑动作", "Edit action"),
            (373, "路径不存在：{}", "The path does not exist: {}"),
            (374, "重命名失败：{}", "Rename failed: {}"),
            // 设置页「硬件渲染」开关。
            (375, "硬件渲染", "Hardware rendering"),
            (
                376,
                "关闭则使用软件渲染（CPU），改动后重启 rove 生效",
                "Off uses software (CPU) rendering; restart rove to apply",
            ),
            (377, "重启 rove 后生效", "Takes effect after you restart rove"),
            (
                378,
                "硬件渲染不可用，已切换到软件渲染",
                "Hardware rendering is unavailable; switched to software rendering",
            ),
            (379, "独立视图和排序", "Per-folder view and sort"),
            (
                380,
                "每个文件夹各记自己的视图和排序；左右分屏互不影响",
                "Each folder keeps its own view and sort; the two panes are independent",
            ),
        ] {
            assert_eq!(ZH[i], zh, "下标 {i} 的中文不对");
            assert_eq!(EN[i], en, "下标 {i} 的英文不对");
        }
        assert_eq!(
            EN[315],
            "Can't drop into this pane while searching; drop it on a folder instead"
        );
        assert_eq!(EN[320], "Couldn't create the shortcut: {}");
        // 空白处右键菜单的撤消 / 重做文字是 Rust 侧按记录类型拼出来的，
        // 每种记录都得能在字典里查到，否则英文界面会冒出中文。
        let kinds = [
            crate::ops::undo::Kind::Trash {
                paths: vec![],
                ids: vec![],
            },
            crate::ops::undo::Kind::Copy {
                sources: vec![],
                dest: std::path::PathBuf::new(),
                created: vec![],
            },
            crate::ops::undo::Kind::Move { pairs: vec![] },
            crate::ops::undo::Kind::Rename { pairs: vec![] },
            crate::ops::undo::Kind::Create { dirs: vec![] },
        ];
        let mut seen: Vec<&str> = Vec::new();
        for kind in kinds.iter() {
            for label in [kind.undo_label(), kind.redo_label()] {
                assert!(!seen.contains(&label), "两种记录不能共用一个菜单文字：{label}");
                seen.push(label);
                assert_eq!(text("zh-CN", label).as_str(), label, "{label} 不在中文表里");
                assert_ne!(text("en", label).as_str(), label, "{label} 没有英文翻译");
            }
        }
        // 通用页「接管资源管理器」开关（ui/settings_page.slint 硬编码 238/239）。
        assert_eq!(ZH[238], "接管资源管理器");
        assert_eq!(EN[238], "Take over Explorer");
        assert_eq!(EN[239].is_empty(), false);
        // 批量重命名的「拼音」勾选（追加在数组末尾，295）。
        assert_eq!(ZH[295], "拼音");
        assert_eq!(EN[295], "Pinyin");
        // 资源管理器右键菜单里的谓词名（写入注册表，跟随界面语言）。
        assert_eq!(ZH[240], "用 Rove 打开");
        assert_eq!(EN[240], "Open with Rove");
        // 标签栏右键菜单（ui/tab_bar.slint 不引用下标，这里是 Rust 侧用 tr() 查）。
        assert_eq!(ZH[241], "关闭其他");
        assert_eq!(EN[241], "Close others");
        assert_eq!(ZH[242], "关闭左侧");
        assert_eq!(EN[242], "Close to the left");
        assert_eq!(ZH[243], "关闭右侧");
        assert_eq!(EN[243], "Close to the right");
        // 通用页「开机自启动」开关（ui/settings_page.slint 硬编码 244/245）。
        assert_eq!(ZH[244], "开机自启动");
        assert_eq!(EN[244], "Start with Windows");
        assert_eq!(EN[245].is_empty(), false);
        // 「复制路径」内置动作（菜单项 + 状态栏提示）。
        assert_eq!(ZH[246], "复制路径");
        assert_eq!(EN[246], "Copy path");
        assert_eq!(EN[247].is_empty(), false);
        assert_eq!(EN[248].is_empty(), false);
        // 地址栏 `cmd` 在此电脑/回收站下的提示。
        assert_eq!(ZH[249], "当前视图没有可打开的目录");
        assert_eq!(EN[249], "No folder to open a terminal in");
        assert_eq!(ZH[250], "反选");
        assert_eq!(EN[250], "Invert selection");
        // 标签栏右键菜单「关闭全部」。
        assert_eq!(ZH[251], "关闭全部");
        assert_eq!(EN[251], "Close all");
        // 批量重命名（ui/batch_rename.slint 不硬编码下标，Rust 侧用 tr() 查）。
        assert_eq!(ZH[252], "批量重命名");
        assert_eq!(EN[252], "Batch rename");
        assert_eq!(ZH[263], "原始");
        assert_eq!(EN[263], "Original");
        assert_eq!(ZH[276], "已重命名 {} 项，跳过 {} 项");
        assert_eq!(EN[276], "Renamed {}, skipped {}");
        assert_eq!(ZH[291], "匹配单词边界");
        assert_eq!(EN[291], "Matches a word boundary");
        // 快捷键「标签页」分组 + Ctrl+W（追加在末尾）。
        assert_eq!(ZH[292], "标签页");
        assert_eq!(EN[292], "Tabs");
        assert_eq!(ZH[293], "关闭当前标签");
        assert_eq!(EN[293], "Close current tab");
        assert_eq!(ZH[294], "索引重建完成：{} 项");
        assert_eq!(EN[294], "Index rebuilt: {} entries");
        // 通用页「主题色」下拉（亮 / 暗；「跟随系统」复用语言那一条 86）。
        assert_eq!(ZH[296], "主题色");
        assert_eq!(EN[296], "Theme");
        assert_eq!(ZH[297], "亮");
        assert_eq!(EN[297], "Light");
        assert_eq!(ZH[298], "暗");
        assert_eq!(EN[298], "Dark");
        // 快捷键「导航与查看」组新增的三个动作名。
        assert_eq!(ZH[299], "后退");
        assert_eq!(EN[299], "Back");
        assert_eq!(ZH[300], "前进");
        assert_eq!(EN[300], "Forward");
        assert_eq!(ZH[301], "上一级");
        assert_eq!(EN[301], "Up one level");
    }

    /// 索引表必须与旧的线性扫描语义一致：每个中文键都命中它**首次出现**的下标。
    #[test]
    fn text_index_matches_linear_scan() {
        let index = text_index();
        assert_eq!(index.len(), ZH.iter().collect::<std::collections::HashSet<_>>().len());
        for key in ZH.iter() {
            let first = ZH.iter().position(|s| s == key).unwrap();
            assert_eq!(index.get(key).copied(), Some(first), "键 {key:?} 的下标不对");
            // 每个键查出来都必须是它自己（中文）或对应英文，而不是别的词。
            assert_eq!(text("zh-CN", key).as_str(), *key);
            assert_eq!(text("en", key).as_str(), EN[first]);
        }
    }

    #[test]
    fn text_translates_and_falls_back() {
        assert_eq!(text("en", "通用").as_str(), "General");
        assert_eq!(text("zh-CN", "通用").as_str(), "通用");
        assert_eq!(text("en", "不在字典里").as_str(), "不在字典里");
    }
}
