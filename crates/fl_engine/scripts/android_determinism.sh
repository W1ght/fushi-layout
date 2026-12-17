#!/usr/bin/env bash
# CI determinism-android job：在已启动的 Android 设备（模拟器或真机）上运行 fl_script 的确定性数学测试，
# 再经 android_engine.mjs 跑与其它平台同一批的确定性转储（docs/conformance.md「跨平台确定性」）。
#
#   bash crates/fl_engine/scripts/android_determinism.sh <fl-engine> <script_tests 测试程序> <主机 fl-conformance> <输出目录>
#
# 设备上的 /data/local/tmp/fl 是仓库根的镜像：只放引擎、用例与锁定字体。输出目录必须在仓库根下（相对路径）。
# 词典脚本用例只认编译期仓库根（CARGO_MANIFEST_DIR）下的语料，所以引擎要在主机的同一绝对路径
# /data/local/tmp/fl 下构建，并在那里运行本脚本（CI 的 determinism-android job）。
set -euo pipefail

engine=$1
tests=$2
differ=$3
out=$4
dev=/data/local/tmp/fl

if [ "$(pwd -P)" != "$dev" ]; then
  echo "请在与设备镜像相同的路径 $dev 下运行（当前 $(pwd -P)）" >&2
  exit 2
fi

case "$out" in
  /*|*..*) echo "输出目录必须是仓库根下的相对路径：$out" >&2; exit 2 ;;
  *) ;;
esac

adb shell "rm -rf $dev && mkdir -p $dev/conformance $dev/crates/fl_engine/tests"
adb push "$engine" "$dev/fl-engine" >/dev/null
adb push "$tests" "$dev/script_tests" >/dev/null
adb shell "chmod 755 $dev/fl-engine $dev/script_tests"
adb push conformance/corpus "$dev/conformance/" >/dev/null
adb push conformance/fonts "$dev/conformance/" >/dev/null
adb push crates/fl_engine/tests/corpus "$dev/crates/fl_engine/tests/" >/dev/null
adb shell "getprop ro.product.cpu.abi; getprop ro.build.version.release"

# CI 传入安全句柄内核的独立测试二进制。保留仅运行引擎确定性对照的本地入口。
if [ -n "${FL_LIFECYCLE_TESTS:-}" ]; then
  adb push "$FL_LIFECYCLE_TESTS" "$dev/lifecycle" >/dev/null
  adb shell "chmod 755 $dev/lifecycle && $dev/lifecycle --test-threads 2"
fi

# 确定性数学测试：过滤后必须恰好执行了这一个测试（多于 1 个说明过滤条件误匹配了别的测试）。
log=$(mktemp)
adb shell "cd $dev && ./script_tests math_functions_use_deterministic_libm --test-threads 1" | tee "$log"
if ! grep -Eq 'test result: ok\. 1 passed; 0 failed' "$log"; then
  echo "设备上没有执行到 math_functions_use_deterministic_libm" >&2
  exit 1
fi

chmod +x crates/fl_engine/scripts/android_engine.mjs
FL_ANDROID_DIR=$dev node crates/fl_engine/scripts/determinism_dump.mjs dump \
  --engine crates/fl_engine/scripts/android_engine.mjs --differ "$differ" --out "$out" --jobs 4

# 产物留在设备上，拉回后并入主机输出目录（主机侧只写了渲染失败说明）。
staging=$(mktemp -d)
adb pull "$dev/$out" "$staging/" >/dev/null
cp -a "$staging/$(basename "$out")/." "$out/"
rm -rf "$staging"
find "$out" -type f | wc -l
