#!/bin/sh
# Плагин для обеих архитектур Станций: jarvis-plugin-arm64.zip и jarvis-plugin-armv7.zip.
set -eu
cd "$(dirname "$0")"
: "${ZIG:=zig}"
ZIG=$(command -v "$ZIG")
export ZIG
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
for arch in ${PLUGIN_ARCHES:-arm64 armv7}; do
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
        *) echo "Unknown architecture: $arch" >&2; exit 1 ;;
    esac
    env_target=$(printf '%s' "$target" | tr - _)
    export "CC_$env_target=$tools/cc" "AR_$env_target=$tools/ar"
    export "CMAKE_TOOLCHAIN_FILE_$env_target=$tools/toolchain.cmake" "CMAKE_GENERATOR_$env_target=Ninja"
    export JARVIS_CMAKE_CC="$tools/cc" JARVIS_CMAKE_AR="$tools/ar"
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
