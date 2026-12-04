# 右键菜单图标

来自 [Lucide](https://lucide.dev/)，**许可见 `LICENSE.txt`**（ISC；其中一批图标
源自 Feather，适用该文件末尾的 MIT 条款 —— 我们用到的 search / monitor / minus /
square / x / plus / trash / terminal / info / clipboard 等都在这个名单里）。

只取「单色剪影」这一批：`*.svg` 是原始素材，`*.alpha` 是离线栅格化出来的
48×48 alpha 蒙版，由 `src/sys/menu/icons.rs` 在运行时按当前 DPI 与主题染色成
菜单位图；`assets/ui/*.png` 是给 Slint 界面用的彩色版（颜色烤进图里）。

改图标：替换同名 `.svg` 后重新生成，再提交产物。

```sh
# ① 菜单用：48×48 alpha 蒙版
rsvg-convert -w 192 -h 192 --background-color=none NAME.svg -o /tmp/N.png
magick /tmp/N.png -alpha extract -resize 48x48! -depth 8 gray:NAME.alpha

# ② 界面用：彩色 PNG（颜色烤进图里，深/浅主题各一张）
magick -size 48x48 "xc:#9A9AA6" /tmp/N-mask.png -compose CopyOpacity -composite out.png
```

界面图标的颜色与命名：
| 用途 | 文件 | 颜色 |
|---|---|---|
| 深色主题 | `*-on-dark.png` | `#9A9AA6` |
| 浅色主题 | `*-on-light.png` | `#6C7078` |
| 主题色（深色主题） | `*-accent-dark.png` | `#A78BFA` |
| 主题色（浅色主题） | `*-accent-light.png` | `#0E8A4A` |
| 主题色实底上的图标 | `*-white.png` | `#FFFFFF` |

`assets/ui/` 里的文件名不一定和 `.svg` 同名（历史名称），对应关系：

| 界面文件 | 源 SVG |
|---|---|
| `computer-on-*` | `monitor.svg` |
| `quick-on-*` | `quick-access.svg` |
| `recent-on-*` | `list-clock.svg` |
| `hdd-on-*` | `hard-drive.svg` |
| `ssd-accent-*` | `zap.svg` |
| `net-on-*` | `ethernet-port.svg` |
| `panels-top-left-on-*` | `panels-top-left.svg` |
| `panel-left-on-*` / `panel-left-accent-*` | `panel-left.svg` |
| `newfolder-on-*` | `new-folder.svg` |
| `tabplus-on-*` | `plus.svg` |
| `winmin-on-*` | `minus.svg` |
| `winmax-on-*` | `square.svg` |
| `winclose-on-*` / `winclose-white` | `x.svg` |
| `search-on-*` / `search-accent-*` | `search.svg` |
| `swap-accent-*` | `swap.svg` |
| `split-on-*` / `split-accent-*` / `split-white` | `split.svg` |
| `arrow-{left,right,up}-on-*` | 同名 `.svg` |
| `refresh-on-*` | `refresh.svg` |
| `view-on-*` | `view.svg` |
| `settings-on-*` / `settings-accent-*` | `settings.svg` |
