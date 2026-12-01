set shell := ["bash", "-cu"]

# femtovg 走 gnu（mingw 交叉编译）：同一个 commit 编出来的 exe 比 msvc 小约 1 MB
# （实测 13.3 MB vs 14.3 MB），备用版本来就是要小，所以这里保留 gnu。
gnu := "x86_64-pc-windows-gnu"
msvc := "x86_64-pc-windows-msvc"
dist := "dist"

[private]
default:
    @just --list

# femtovg（OpenGL / 轻量备用）的 release 构建：gnu（mingw）目标，产物改名 rove_.exe
rel:
    cargo build --release --target {{gnu}}
    mkdir -p {{dist}}
    cp "target/{{gnu}}/release/rove.exe" "{{dist}}/rove_.exe"
    echo "-> {{dist}}/rove_.exe"

# Skia（Direct3D 12 / 默认推荐）的 release 构建：产物改名 rove.exe
skia:
    cargo xwin build --release --target {{msvc}} --features skia
    mkdir -p {{dist}}
    cp "target/{{msvc}}/release/rove.exe" "{{dist}}/rove.exe"
    echo "-> {{dist}}/rove.exe"

# 两个渲染器的 release 都编（先 femtovg，再 Skia），产物都落在 dist/
all: rel skia

# 把某个版本的更新日志固化成 docs/releases/<版本>.md（默认 = Cargo.toml 里的版本）。
# 之后这个版本就冻结在仓库里，改文案直接手改文件，不会再被 git 历史覆盖。
notes ver="":
    ver="{{ver}}"; \
    if [ -z "$ver" ]; then ver=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1); fi; \
    ROVE_NOTES_VERSION=$ver ROVE_NOTES_OUT=docs/releases/$ver.md cargo build --target x86_64-pc-windows-gnu --quiet; \
    echo "写入 docs/releases/$ver.md（$(grep -c '^- ' docs/releases/$ver.md) 条）"
