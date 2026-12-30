set shell := ["sh", "-cu"]
set windows-shell := ["powershell.exe", "-NoLogo", "-NoProfile", "-Command"]

# Windows 直接用本机 MSVC；WSL 下保留 MinGW（轻量版体积更小）和 cargo-xwin。
gnu := "x86_64-pc-windows-gnu"
msvc := "x86_64-pc-windows-msvc"
build_femtovg := if os() == "windows" { "cargo build" } else { "cargo build --target " + gnu }
build_skia := if os() == "windows" { "cargo build" } else { "cargo xwin build --target " + msvc }
target_dir := env("CARGO_TARGET_DIR", "target")
dist := "dist"

[private]
default:
    @just --list

# Skia（Direct3D 12，默认推荐）调试构建
debug:
    {{ build_skia }} --features skia

# femtovg（OpenGL，轻量备用）调试构建
debug-femtovg:
    {{ build_femtovg }}

# femtovg 发布构建 → dist/rove_.exe
rel: && (_dist gnu "rove_.exe")
    {{ build_femtovg }} --release

# Skia 发布构建 → dist/rove.exe
skia: && (_dist msvc "rove.exe")
    {{ build_skia }} --release --features skia

# Windows 上两个版本共用同一个 Cargo 输出路径，每次构建后立即复制。
# 依次构建并打包 femtovg 和 Skia 两个发布版
all: rel skia

[windows]
_dist _target name:
    New-Item -ItemType Directory -Force -Path '{{ dist }}' -ErrorAction Stop | Out-Null
    Copy-Item -LiteralPath '{{ target_dir }}/release/rove.exe' -Destination '{{ dist }}/{{ name }}' -Force -ErrorAction Stop
    Write-Host '-> {{ dist }}/{{ name }}'

[unix]
_dist target name:
    mkdir -p "{{ dist }}"
    cp "{{ target_dir }}/{{ target }}/release/rove.exe" "{{ dist }}/{{ name }}"
    echo "-> {{ dist }}/{{ name }}"

# 固化更新日志到 docs/releases/<版本>.md（默认读取 Cargo.toml 的版本）
[arg("ver", pattern='([0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?)?')]
notes ver="":
    cargo run --quiet --manifest-path tools/notes/Cargo.toml -- {{ quote(ver) }}
