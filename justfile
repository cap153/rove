set shell := ["bash", "-cu"]

gnu  := "x86_64-pc-windows-gnu"
msvc := "x86_64-pc-windows-msvc"

[private]
default:
    @just --list

# femtovg 的 release 构建（gnu 目标）
rel:
    cargo build --release --target {{gnu}}

# Skia 的 release 构建（msvc 目标）
skia:
    cargo xwin build --release --target {{msvc}} --features skia

# 两个渲染器的 release 都编译（先 femtovg，再 Skia）
all: rel skia

# 把某个版本的更新日志固化成 docs/releases/<版本>.md（默认 = Cargo.toml 里的版本）。
# 之后这个版本就冻结在仓库里，改文案直接手改文件，不会再被 git 历史覆盖。
notes ver="":
    ver="{{ver}}";     if [ -z "$ver" ]; then ver=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1); fi; \
    ROVE_NOTES_VERSION=$ver ROVE_NOTES_OUT=docs/releases/$ver.md cargo build --target {{gnu}} --quiet; \
    echo "写入 docs/releases/$ver.md（$(grep -c '^- ' docs/releases/$ver.md) 条）"
