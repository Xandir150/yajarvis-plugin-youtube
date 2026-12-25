#!/bin/sh
# Плагин для обеих архитектур Станций: jarvis-plugin-arm64.zip и jarvis-plugin-armv7.zip.
# Для Станций на Android: PLUGIN_ARCHES=android-arm64 (нужен ANDROID_NDK_HOME, zig не нужен).
set -eu
cd "$(dirname "$0")"
: "${ZIG:=zig}"
arches=${PLUGIN_ARCHES:-arm64 armv7}
for arch in $arches; do
    if [ "$arch" != android-arm64 ]; then ZIG=$(command -v "$ZIG"); export ZIG; break; fi
done
tools="$PWD/target/zig-tools"
out="$PWD/dist"
mkdir -p "$tools" "$out"
cat > "$tools/cc" <<'EOF'
#!/bin/sh
original=$#
while [ "$original" -gt 0 ]; do
    case "$1" in --target=*) ;; *) set -- "$@" "$1" ;; esac
    shift
    original=$((original - 1))
done
exec "$ZIG" cc -target "$JARVIS_ZIG_TARGET" ${JARVIS_ZIG_CPU:+-mcpu="$JARVIS_ZIG_CPU"} "$@"
EOF
printf '#!/bin/sh\nexec "$ZIG" ar "$@"\n' > "$tools/ar"
chmod +x "$tools/cc" "$tools/ar"
cat > "$tools/toolchain.cmake" <<'EOF'
# Тот же кросс-компилятор (zig cc) для Opus, ring и Lua.
set(CMAKE_SYSTEM_NAME Linux)
set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)
set(CMAKE_SYSTEM_PROCESSOR "$ENV{JARVIS_CMAKE_CPU}")
set(CMAKE_C_COMPILER "$ENV{JARVIS_CMAKE_CC}")
set(CMAKE_CXX_COMPILER "$ENV{JARVIS_CMAKE_CC}")
set(CMAKE_ASM_COMPILER "$ENV{JARVIS_CMAKE_CC}")
set(CMAKE_AR "$ENV{JARVIS_CMAKE_AR}")
set(CMAKE_RANLIB "" CACHE FILEPATH "Zig ar writes the archive index")
EOF
for arch in $arches; do
    case "$arch" in
        arm64)
            target=aarch64-unknown-linux-musl
            export JARVIS_ZIG_TARGET=aarch64-linux-musl JARVIS_ZIG_CPU= JARVIS_CMAKE_CPU=aarch64
            ;;
        armv7)
            target=armv7-unknown-linux-musleabihf
            export JARVIS_ZIG_TARGET=arm-linux-musleabihf JARVIS_ZIG_CPU=cortex_a7 JARVIS_CMAKE_CPU=armv7
            includes=$("$tools/cc" -E -v -x c /dev/null 2>&1 | sed -n '/^#include <\.\.\.>/,/^End of search list\./s/^ \(.*\)$/-isystem "\1"/p' | tr '\n' ' ')
            export BINDGEN_EXTRA_CLANG_ARGS_armv7_unknown_linux_musleabihf="-nostdinc $includes"
            ;;
        android-arm64)
            # Android 6+: bionic и clang из NDK вместо musl и zig.
            target=aarch64-linux-android
            ;;
        *) echo "Unknown architecture: $arch" >&2; exit 1 ;;
    esac
    env_target=$(printf '%s' "$target" | tr - _)
    if [ "$arch" = android-arm64 ]; then
        ndk_bin=$(echo "${ANDROID_NDK_HOME:?нужен Android NDK r25 или новее}"/toolchains/llvm/prebuilt/*/bin)
        export "CC_$env_target=$ndk_bin/aarch64-linux-android23-clang" "AR_$env_target=$ndk_bin/llvm-ar"
        export "CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$ndk_bin/aarch64-linux-android23-clang"
        export "CMAKE_GENERATOR_$env_target=Ninja"
        export ANDROID_NDK_ROOT="$ANDROID_NDK_HOME" ANDROID_PLATFORM=android-23 LIBOPUS_ANDROID_PLATFORM=android-23
        # У rquickjs нет готовых биндингов для Android: bindgen нужны заголовки из NDK.
        export "BINDGEN_EXTRA_CLANG_ARGS_$env_target=--sysroot=\"$ndk_bin/../sysroot\""
    else
        export "CC_$env_target=$tools/cc" "AR_$env_target=$tools/ar"
        export "CMAKE_TOOLCHAIN_FILE_$env_target=$tools/toolchain.cmake" "CMAKE_GENERATOR_$env_target=Ninja"
        export JARVIS_CMAKE_CC="$tools/cc" JARVIS_CMAKE_AR="$tools/ar"
    fi
    cargo build --locked --release --target "$target" -p plugin
    python3 - "$arch" "target/$target/release/plugin" "$out/jarvis-plugin-$arch.zip" <<'EOF'
import json, sys, zipfile
arch, binary, path = sys.argv[1:]
manifest = json.load(open("plugin.json", encoding="utf-8"))
manifest["arch"] = arch
with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as package:
    package.writestr("plugin.json", json.dumps(manifest, ensure_ascii=False))
    package.write(binary, manifest["main"])
EOF
done
(cd "$out" && sha256sum jarvis-plugin-*.zip > SHA256SUMS)
