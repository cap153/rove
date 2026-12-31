set shell := ["sh", "-cu"]
set windows-shell := ["powershell.exe", "-NoLogo", "-NoProfile", "-Command"]

# Windows 直接用本机 MSVC；WSL 下保留 MinGW（轻量版体积更小）和 cargo-xwin。
msvc := "x86_64-pc-windows-msvc"
femtovg_target := if os() == "windows" { msvc } else { "x86_64-pc-windows-gnu" }
skia_cargo := if os() == "windows" { "cargo" } else { "cargo xwin" }
target_dir := env("CARGO_TARGET_DIR", "target")
dist := "dist"

[private]
default:
    @just --list

# Skia（Direct3D 12，默认推荐）调试构建
debug:
    {{ skia_cargo }} build --features skia{{ if os() == "windows" { "" } else { " --target " + msvc } }}

# femtovg（OpenGL，轻量备用）调试构建
debug-femtovg:
    cargo build{{ if os() == "windows" { "" } else { " --target " + femtovg_target } }}

# 单独更新图标，无需编译应用（正常构建已自动同步）
icons:
    cargo run --quiet --locked --manifest-path tools/icons/Cargo.toml -- --write

# 只检查图标源和生成产物，不写入资源；缺失或过期时返回失败
icons-check:
    cargo run --quiet --locked --manifest-path tools/icons/Cargo.toml -- --check

# femtovg 发布构建 → dist/rove_.exe
rel: (_release "cargo" femtovg_target "rove_.exe")

# Skia 发布构建 → dist/rove.exe
skia: (_release skia_cargo msvc "rove.exe" "--features skia")

# Windows 上两个版本共用同一个 Cargo 输出路径，每次构建后立即复制。
# 依次构建并打包 femtovg 和 Skia 两个发布版
all: rel skia

# 显式指定发布目标和目录，避免本机 Cargo 配置改变输出路径后打包到旧文件。
_release cargo target name features="" $CARGO_TARGET_DIR=target_dir: && (_dist (CARGO_TARGET_DIR / target / "release/rove.exe") (dist / name))
    {{ cargo }} build --release --target {{ target }} {{ features }}

[windows]
_dist $src $dst:
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $env:dst) -ErrorAction Stop | Out-Null
    Copy-Item -LiteralPath $env:src -Destination $env:dst -Force -ErrorAction Stop
    Write-Host '->' $env:dst

[unix]
_dist $src $dst:
    mkdir -p "$(dirname "$dst")"
    cp "$src" "$dst"
    echo "-> $dst"

# 固化更新日志到 docs/releases/<版本>.md（默认读取 Cargo.toml 的版本）
notes $ver="":
    cargo run --quiet --manifest-path tools/notes/Cargo.toml -- {{ if os() == "windows" { "$env:ver" } else { '"$ver"' } }}
