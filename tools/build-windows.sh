#!/bin/sh
# 在 macOS 上交叉编译 Windows 程序。
#
# 用法：tools/build-windows.sh [--debug]
#
# 前提：
#   1. rustup 已安装，并已执行 rustup target add x86_64-pc-windows-msvc
#   2. 已安装 cargo-xwin（cargo install cargo-xwin --locked）
#   3. 已安装 Zig，用于提供资源编译器（默认路径见 tools/llvm-rc，可用环境变量 ZIG 覆盖）
#   4. 正式构建需要 GPUI 预编译好的着色器文件：把 Windows 上一次构建得到的 16 个 .cso 文件
#      放到 tools/shaders/ 下，详见 docs/构建说明.md
set -eu

cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export RC="$PWD/tools/llvm-rc"

PROFILE=release
for arg in "$@"; do
  case "$arg" in
    --debug) PROFILE=dev ;;
  esac
done

if [ -d tools/shaders ] && [ -n "$(ls tools/shaders/*.cso 2>/dev/null | head -n 1)" ]; then
  export GPUI_SHADERS_DIR="$PWD/tools/shaders"
elif [ "$PROFILE" = release ]; then
  echo "tools/shaders/ 下没有着色器文件，生成的 resmatch.exe 将无法绘制界面。" >&2
  echo "请先在 Windows 上构建一次并把 .cso 文件复制到 tools/shaders/，详见 docs/构建说明.md。" >&2
  exit 1
fi

TARGET=x86_64-pc-windows-msvc
cargo xwin build --profile "$PROFILE" --target "$TARGET" "$@"
echo "可执行文件位于 target/$TARGET/$PROFILE/ 目录下"
