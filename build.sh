#!/usr/bin/env bash
# 构建 anlandvnc（aarch64 Android / 或本地）。无 OpenSSL 依赖。
set -e
cd "$(dirname "$0")"

# ---- 本地构建（调试/语法检查）----
build_host() {
  echo "[*] 本地 cargo build"
  cargo build --release
  echo "[*] 产物: target/release/anlandvnc"
}

# ---- Android aarch64 交叉编译（需 NDK）----
build_android() {
  : "${ANDROID_NDK_HOME:?请设 ANDROID_NDK_HOME}"
  local host_tag=linux-x86_64
  local api=26
  local tri=aarch64-linux-android
  local clang="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$host_tag/bin/${tri}${api}-clang"
  export CC_aarch64_linux_android="$clang"
  export CXX_aarch64_linux_android="${clang}++"
  export AR_aarch64_linux_android="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$host_tag/bin/llvm-ar"
  export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$clang"
  echo "[*] 交叉编译 aarch64-android"
  cargo build --release --target aarch64-linux-android
  echo "[*] 产物: target/aarch64-linux-android/release/anlandvnc"
  "${CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER:-true}" --version 2>/dev/null || true
}

case "${1:-host}" in
  host) build_host ;;
  android) build_android ;;
  *) echo "用法: $0 [host|android]"; exit 1 ;;
esac
