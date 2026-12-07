#!/usr/bin/env bash
# Build the Home Mate Standalone Android Core Companion APK (homes.mymate.core).
#
# Bundles NDK-compiled Bionic `libhmcore.so` (--no-default-features slim profile,
# native Android DNS via Bionic getaddrinfo) + bundled `web/dist/` console into an
# unrooted Android 5.1+ (API 21+) APK for Phicomm R1 (armeabi-v7a) and arm64 devices.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_DIR="$ROOT_DIR/companion/android-core/app"
OUT_BASE="$ROOT_DIR/build/android-core"

ABI_MODE="universal" # universal | armeabi-v7a | arm64-v8a
RELEASE_BUILD=0
VALIDATE_SIGNING_ONLY=0
SKIP_WEB_CHECK=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --abi)
      ABI_MODE="${2:-universal}"
      shift 2
      ;;
    --release)
      RELEASE_BUILD=1
      shift
      ;;
    --validate-signing)
      VALIDATE_SIGNING_ONLY=1
      shift
      ;;
    --skip-web)
      SKIP_WEB_CHECK=1
      shift
      ;;
    -h|--help)
      cat <<'USAGE'
Usage: ./tools/build_android_core_apk.sh [--abi universal|armeabi-v7a|arm64-v8a] [--release] [--validate-signing] [--skip-web]

Environment variables:
  ANDROID_HOME                  Android SDK path (default: /opt/homebrew/share/android-commandlinetools)
  ANDROID_NDK_HOME              Android NDK root (auto-detected under $ANDROID_HOME/ndk/* if unset)
  HM_ANDROID_KEYSTORE           Signing keystore path (required in --release mode)
  HM_ANDROID_KEY_ALIAS          Key alias (required & non-debug in --release mode)
  HM_ANDROID_KEYSTORE_PASS      Keystore password, or env:<VAR> / file:<PATH>
  HM_ANDROID_KEYSTORE_PASS_FILE Path to file containing keystore password
  HM_ANDROID_KEY_PASS           Key password, or env:<VAR> / file:<PATH>
  HM_ANDROID_KEY_PASS_FILE      Path to file containing key password
USAGE
      exit 0
      ;;
    *)
      echo "ERROR: Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

resolve_signing_password() {
  local label="$1"
  local raw_var="$2"
  local file_var="$3"
  local internal_env_var="$4"
  local fallback_arg="${5:-}"
  local fallback_val="${6:-}"

  local pass_file="${!file_var:-}"
  local raw_val="${!raw_var:-}"
  local secret_val=""
  local pass_arg=""

  if [[ -n "$pass_file" ]]; then
    if [[ ! -r "$pass_file" ]]; then
      echo "ERROR: ${file_var} is not readable: $pass_file" >&2
      exit 1
    fi
    IFS= read -r secret_val < "$pass_file" || true
    secret_val="${secret_val%$'\r'}"
    if [[ -z "$secret_val" ]]; then
      echo "ERROR: ${file_var} is empty: $pass_file" >&2
      exit 1
    fi
    pass_arg="file:${pass_file}"
  elif [[ -n "$raw_val" ]]; then
    if [[ "$raw_val" == env:* ]]; then
      local ref_var="${raw_val#env:}"
      if [[ ! "$ref_var" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then
        echo "ERROR: Invalid env: variable reference in ${raw_var}" >&2
        exit 1
      fi
      secret_val="${!ref_var:-}"
      if [[ -z "$secret_val" ]]; then
        echo "ERROR: Referenced signing env var ${ref_var} is empty or unset" >&2
        exit 1
      fi
      export "$ref_var"
      pass_arg="env:${ref_var}"
    elif [[ "$raw_val" == file:* ]]; then
      local ref_file="${raw_val#file:}"
      if [[ ! -r "$ref_file" ]]; then
        echo "ERROR: Referenced signing password file is not readable: $ref_file" >&2
        exit 1
      fi
      IFS= read -r secret_val < "$ref_file" || true
      secret_val="${secret_val%$'\r'}"
      if [[ -z "$secret_val" ]]; then
        echo "ERROR: Referenced signing password file is empty: $ref_file" >&2
        exit 1
      fi
      pass_arg="file:${ref_file}"
    elif [[ "$raw_val" == pass:* ]]; then
      secret_val="${raw_val#pass:}"
      if [[ -z "$secret_val" ]]; then
        echo "ERROR: Empty pass: value in ${raw_var}" >&2
        exit 1
      fi
      printf -v "$internal_env_var" '%s' "$secret_val"
      export "$internal_env_var"
      pass_arg="env:${internal_env_var}"
    else
      secret_val="$raw_val"
      export "$raw_var"
      pass_arg="env:${raw_var}"
    fi
  else
    if [[ "$RELEASE_BUILD" -eq 1 ]]; then
      if [[ -n "$fallback_arg" ]]; then
        pass_arg="$fallback_arg"
        secret_val="$fallback_val"
      else
        echo "ERROR: --release build requires explicit ${label} password via ${raw_var} or ${file_var}." >&2
        exit 1
      fi
    elif [[ -n "$fallback_arg" ]]; then
      pass_arg="$fallback_arg"
      secret_val="$fallback_val"
    else
      secret_val="android"
      printf -v "$internal_env_var" '%s' "$secret_val"
      export "$internal_env_var"
      pass_arg="env:${internal_env_var}"
    fi
  fi

  if [[ "$RELEASE_BUILD" -eq 1 && "$secret_val" == "android" ]]; then
    echo "ERROR: --release build refuses default 'android' ${label} password. Provide a production secret." >&2
    exit 1
  fi

  RESOLVED_PASS_ARG="$pass_arg"
  RESOLVED_PASS_VALUE="$secret_val"
}

if [[ "$RELEASE_BUILD" -eq 1 ]]; then
  KEYSTORE="${HM_ANDROID_KEYSTORE:-}"
  KEY_ALIAS="${HM_ANDROID_KEY_ALIAS:-}"
  if [[ -z "$KEYSTORE" || ! -f "$KEYSTORE" ]]; then
    echo "ERROR: --release build requires an existing HM_ANDROID_KEYSTORE file." >&2
    exit 1
  fi
  if [[ -z "$KEY_ALIAS" ]]; then
    echo "ERROR: --release build requires explicit HM_ANDROID_KEY_ALIAS." >&2
    exit 1
  fi
  KEY_ALIAS_LOWER="$(printf '%s' "$KEY_ALIAS" | tr '[:upper:]' '[:lower:]')"
  if [[ "$KEY_ALIAS_LOWER" == "androiddebugkey" ]]; then
    echo "ERROR: --release build refuses debug alias 'androiddebugkey'. Provide a production key alias." >&2
    exit 1
  fi
  resolve_signing_password "keystore" "HM_ANDROID_KEYSTORE_PASS" "HM_ANDROID_KEYSTORE_PASS_FILE" "_HM_CORE_KS_PASS"
  KS_PASS_ARG="$RESOLVED_PASS_ARG"
  KS_PASS_VAL="$RESOLVED_PASS_VALUE"
  resolve_signing_password "key" "HM_ANDROID_KEY_PASS" "HM_ANDROID_KEY_PASS_FILE" "_HM_CORE_KEY_PASS" "$KS_PASS_ARG" "$KS_PASS_VAL"
  KEY_PASS_ARG="$RESOLVED_PASS_ARG"
  KEY_PASS_VAL="$RESOLVED_PASS_VALUE"
else
  KEYSTORE="${HM_ANDROID_KEYSTORE:-$HOME/.home-mate/android-release.keystore}"
  KEY_ALIAS="${HM_ANDROID_KEY_ALIAS:-androiddebugkey}"
  resolve_signing_password "keystore" "HM_ANDROID_KEYSTORE_PASS" "HM_ANDROID_KEYSTORE_PASS_FILE" "_HM_CORE_DEV_KS_PASS"
  KS_PASS_ARG="$RESOLVED_PASS_ARG"
  KS_PASS_VAL="$RESOLVED_PASS_VALUE"
  resolve_signing_password "key" "HM_ANDROID_KEY_PASS" "HM_ANDROID_KEY_PASS_FILE" "_HM_CORE_DEV_KEY_PASS" "$KS_PASS_ARG" "$KS_PASS_VAL"
  KEY_PASS_ARG="$RESOLVED_PASS_ARG"
  KEY_PASS_VAL="$RESOLVED_PASS_VALUE"
fi

if [[ "$VALIDATE_SIGNING_ONLY" -eq 1 ]]; then
  echo "OK: Companion signing configuration valid (release=${RELEASE_BUILD}, alias=${KEY_ALIAS}, ks_pass=${KS_PASS_ARG}, key_pass=${KEY_PASS_ARG})."
  exit 0
fi

ANDROID_SDK="${ANDROID_HOME:-/opt/homebrew/share/android-commandlinetools}"
BUILD_TOOLS_VERSION="${ANDROID_BUILD_TOOLS_VERSION:-35.0.0}"
PLATFORM_VERSION="${ANDROID_PLATFORM_VERSION:-android-35}"

AAPT2="$ANDROID_SDK/build-tools/$BUILD_TOOLS_VERSION/aapt2"
D8="$ANDROID_SDK/build-tools/$BUILD_TOOLS_VERSION/d8"
ZIPALIGN="$ANDROID_SDK/build-tools/$BUILD_TOOLS_VERSION/zipalign"
APKSIGNER="$ANDROID_SDK/build-tools/$BUILD_TOOLS_VERSION/apksigner"
ANDROID_JAR="$ANDROID_SDK/platforms/$PLATFORM_VERSION/android.jar"

if [[ ! -f "$ANDROID_JAR" ]]; then
  echo "ERROR: android.jar not found at $ANDROID_JAR" >&2
  exit 1
fi

NDK_ROOT="${ANDROID_NDK_HOME:-}"
if [[ -z "$NDK_ROOT" && -d "$ANDROID_SDK/ndk" ]]; then
  NDK_ROOT="$(find "$ANDROID_SDK/ndk" -mindepth 1 -maxdepth 1 -type d | sort | tail -n 1)"
fi
if [[ -z "$NDK_ROOT" || ! -d "$NDK_ROOT/toolchains/llvm/prebuilt" ]]; then
  echo "ERROR: Valid Android NDK not found (checked ANDROID_NDK_HOME and $ANDROID_SDK/ndk/*)" >&2
  exit 1
fi

PREBUILT_DIR="$(find "$NDK_ROOT/toolchains/llvm/prebuilt" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
NDK_BIN="$PREBUILT_DIR/bin"
if [[ ! -x "$NDK_BIN/llvm-ar" ]]; then
  echo "ERROR: NDK llvm-ar not found under $NDK_BIN" >&2
  exit 1
fi

echo "[1/6] Using Android NDK toolchain: $NDK_BIN"

# Space-free symlink & libgcc shim dir so RUSTFLAGS never splits on spaces in workspace path.
SRC_LINK="/tmp/hm-core-android-src"
LIBGCC_SHIM_DIR="/tmp/hm-core-android-libgcc-shim"
rm -rf "$SRC_LINK" "$LIBGCC_SHIM_DIR"
ln -s "$ROOT_DIR" "$SRC_LINK"
mkdir -p "$LIBGCC_SHIM_DIR"
trap 'rm -rf "$SRC_LINK" "$LIBGCC_SHIM_DIR"' EXIT

COMMON_RUSTFLAGS="-C strip=symbols --remap-path-prefix=${SRC_LINK}=/hm-core --remap-path-prefix=${HOME}/.cargo=/cargo"

build_native_target() {
  local rust_target="$1"
  local abi_name="$2"
  local clang_prefix="$3"
  local clang_cc="$NDK_BIN/${clang_prefix}21-clang"
  local clang_cxx="$NDK_BIN/${clang_prefix}21-clang++"

  if [[ ! -x "$clang_cc" ]]; then
    echo "ERROR: NDK compiler not found: $clang_cc" >&2
    exit 1
  fi

  # NDK r23+ replaced libgcc with libunwind; provide a tiny libgcc.a linker script shim
  # so Rust's prebuilt stdlib targeting Android API 21 links cleanly.
  local shim_dir="$LIBGCC_SHIM_DIR/$abi_name"
  mkdir -p "$shim_dir"
  printf 'INPUT(-lunwind)\n' > "$shim_dir/libgcc.a"

  local target_upper
  target_upper="$(printf '%s' "$rust_target" | tr '[:lower:]-' '[:upper:]_')"
  local target_under
  target_under="$(printf '%s' "$rust_target" | tr '-' '_')"

  echo "[2/6] Cross-compiling hm-core (--no-default-features) for $rust_target ($abi_name)..."
  (
    cd "$SRC_LINK"
    export "CARGO_TARGET_${target_upper}_LINKER=$clang_cc"
    export "CC_${target_under}=$clang_cc"
    export "CXX_${target_under}=$clang_cxx"
    export "AR_${target_under}=$NDK_BIN/llvm-ar"
    export "RANLIB_${target_under}=$NDK_BIN/llvm-ranlib"
    export "CFLAGS_${target_under}=-ffile-prefix-map=${SRC_LINK}=/hm-core"
    export RUSTFLAGS="${COMMON_RUSTFLAGS} -L native=${shim_dir}"
    cargo build --release --locked --target "$rust_target" -p hm-core --no-default-features
  )

  local out_bin="$ROOT_DIR/target/$rust_target/release/hm-core"
  if [[ ! -f "$out_bin" ]]; then
    echo "ERROR: Built hm-core binary missing: $out_bin" >&2
    exit 1
  fi

  # Verify zero local username/workspace path leaks in shipped binary (Python scanner avoids pipefail/SIGPIPE bypass)
  python3 "$ROOT_DIR/tools/check_binary_leaks.py" --workspace-root "$ROOT_DIR" "$out_bin"

  local stage_lib="$OUT_BASE/stage/lib/$abi_name"
  mkdir -p "$stage_lib"
  cp "$out_bin" "$stage_lib/libhmcore.so"
  chmod 0755 "$stage_lib/libhmcore.so"
  echo "  -> Staged $abi_name/libhmcore.so ($(wc -c < "$stage_lib/libhmcore.so" | tr -d ' ') bytes, 0 path leaks)"
}

rm -rf "$OUT_BASE/stage" "$OUT_BASE/intermediates" "$OUT_BASE/generated"
mkdir -p "$OUT_BASE/stage" "$OUT_BASE/intermediates" "$OUT_BASE/generated" "$OUT_BASE/apk"

case "$ABI_MODE" in
  armeabi-v7a)
    build_native_target "armv7-linux-androideabi" "armeabi-v7a" "armv7a-linux-androideabi"
    ;;
  arm64-v8a)
    build_native_target "aarch64-linux-android" "arm64-v8a" "aarch64-linux-android"
    ;;
  universal)
    build_native_target "armv7-linux-androideabi" "armeabi-v7a" "armv7a-linux-androideabi"
    build_native_target "aarch64-linux-android" "arm64-v8a" "aarch64-linux-android"
    ;;
  *)
    echo "ERROR: Unsupported --abi value: $ABI_MODE" >&2
    exit 2
    ;;
esac

MANIFEST="$APP_DIR/src/main/AndroidManifest.xml"
VERSION_NAME="$(sed -n 's/.*android:versionName="\([^"]*\)".*/\1/p' "$MANIFEST" | head -n 1)"
VERSION_CODE="$(sed -n 's/.*android:versionCode="\([0-9]*\)".*/\1/p' "$MANIFEST" | head -n 1)"
VERSION_NAME="${VERSION_NAME:-0.7.0}"
VERSION_CODE="${VERSION_CODE:-457}"

RES_ZIP="$OUT_BASE/intermediates/res.zip"
GEN_DIR="$OUT_BASE/generated/r"
CLASSES_DIR="$OUT_BASE/intermediates/classes"
DEX_DIR="$OUT_BASE/intermediates/dex"
UNSIGNED_APK="$OUT_BASE/intermediates/unsigned.apk"
ALIGNED_APK="$OUT_BASE/intermediates/aligned.apk"
FINAL_APK="$OUT_BASE/apk/HomeMate-Core-v${VERSION_NAME}-android-${ABI_MODE}.apk"

mkdir -p "$GEN_DIR" "$CLASSES_DIR" "$DEX_DIR"

echo "[3/6] Compiling Android companion resources & Java sources (API 21+ compatible)..."
"$AAPT2" compile --dir "$APP_DIR/src/main/res" -o "$RES_ZIP"
"$AAPT2" link \
  -I "$ANDROID_JAR" \
  --manifest "$MANIFEST" \
  --java "$GEN_DIR" \
  --min-sdk-version 21 \
  --target-sdk-version 34 \
  -o "$UNSIGNED_APK" \
  "$RES_ZIP"

JAVA_SOURCES=()
while IFS= read -r -d '' f; do
  JAVA_SOURCES+=("$f")
done < <(find "$APP_DIR/src/main/java" "$GEN_DIR" -name "*.java" -print0)

javac --release 11 \
  -encoding UTF-8 \
  -cp "$ANDROID_JAR" \
  -d "$CLASSES_DIR" \
  "${JAVA_SOURCES[@]}"

# API 22 bytecode audit (zero KeySetView / Base64 / java.time / API-26 Process hazards)
python3 - "$CLASSES_DIR" <<'PY'
import glob, os, re, subprocess, sys
classes = sorted(glob.glob(os.path.join(sys.argv[1], "**", "*.class"), recursive=True))
bad = [
    ("ConcurrentHashMap$KeySetView", re.compile(r"ConcurrentHashMap\$KeySetView")),
    ("java.util.Base64", re.compile(r"java/util/Base64")),
    ("java.time", re.compile(r"java/time/")),
    ("java.util.Optional", re.compile(r"java/util/Optional")),
    ("Map.getOrDefault", re.compile(r"Map\.getOrDefault:")),
    ("Process.waitFor(long,TimeUnit)", re.compile(r"java/lang/Process\.waitFor:\(J")),
    ("Process.destroyForcibly", re.compile(r"java/lang/Process\.destroyForcibly")),
    ("Process.isAlive", re.compile(r"java/lang/Process\.isAlive")),
    ("Objects.requireNonNullElse", re.compile(r"java/util/Objects\.requireNonNullElse")),
]
out = subprocess.check_output(["javap", "-c", "-p"] + classes, text=True, stderr=subprocess.DEVNULL)
for name, pat in bad:
    if pat.search(out):
        sys.exit(f"FAIL: API 22 bytecode hazard {name} found in companion APK classes")
print(f"PASS: Android Core companion API 22 bytecode audit clean ({len(classes)} classes).")
PY

echo "[4/6] Converting bytecode to DEX with d8..."
CLASS_FILES=()
while IFS= read -r -d '' f; do
  CLASS_FILES+=("$f")
done < <(find "$CLASSES_DIR" -name "*.class" -print0)
"$D8" --min-api 21 --lib "$ANDROID_JAR" --output "$DEX_DIR" "${CLASS_FILES[@]}"
(cd "$DEX_DIR" && zip -q "$UNSIGNED_APK" classes.dex)

echo "[5/6] Bundling libhmcore.so, adaptive profiles & Web Console assets..."
if [[ -d "$ROOT_DIR/companion/android-core/profiles" ]]; then
  mkdir -p "$OUT_BASE/stage/assets/profiles"
  COPYFILE_DISABLE=1 cp "$ROOT_DIR/companion/android-core/profiles/"*.env "$OUT_BASE/stage/assets/profiles/"
  find "$OUT_BASE/stage/assets/profiles" -name "._*" -delete
fi
if [[ "$SKIP_WEB_CHECK" -eq 0 && -d "$ROOT_DIR/web/dist" ]]; then
  mkdir -p "$OUT_BASE/stage/assets/web"
  COPYFILE_DISABLE=1 cp -R "$ROOT_DIR/web/dist/." "$OUT_BASE/stage/assets/web/"
  find "$OUT_BASE/stage/assets/web" -name "._*" -delete
fi
(cd "$OUT_BASE/stage" && zip -q -r "$UNSIGNED_APK" .)

# Dev-only keystore auto-generation (release credentials were already validated above)
if [[ "$RELEASE_BUILD" -eq 0 && ! -f "$KEYSTORE" ]]; then
  mkdir -p "$(dirname "$KEYSTORE")"
  export _HM_KEYTOOL_SP="$KS_PASS_VAL"
  export _HM_KEYTOOL_KP="$KEY_PASS_VAL"
  keytool -genkeypair -alias "$KEY_ALIAS" -keystore "$KEYSTORE" \
    -storepass:env _HM_KEYTOOL_SP -keypass:env _HM_KEYTOOL_KP \
    -dname "CN=Home Mate Core Android,O=HomeMate,C=CN" \
    -keyalg RSA -keysize 2048 -validity 10000 >/dev/null 2>&1
  unset _HM_KEYTOOL_SP _HM_KEYTOOL_KP
fi

echo "[6/6] Zipalign & signing $FINAL_APK..."
ZIPALIGN_FLAGS=(-f -p 4)
if "$ZIPALIGN" -h 2>&1 | grep -q -- "-P"; then
  ZIPALIGN_FLAGS=(-f -P 16 4)
fi
"$ZIPALIGN" "${ZIPALIGN_FLAGS[@]}" "$UNSIGNED_APK" "$ALIGNED_APK"
"$APKSIGNER" sign \
  --ks "$KEYSTORE" \
  --ks-key-alias "$KEY_ALIAS" \
  --ks-pass "$KS_PASS_ARG" \
  --key-pass "$KEY_PASS_ARG" \
  --out "$FINAL_APK" \
  "$ALIGNED_APK"
"$APKSIGNER" verify "$FINAL_APK" >/dev/null

SHA256_CMD=""
if command -v shasum >/dev/null 2>&1; then
  SHA256_CMD="shasum -a 256"
elif command -v sha256sum >/dev/null 2>&1; then
  SHA256_CMD="sha256sum"
fi
if [[ -n "$SHA256_CMD" ]]; then
  (
    cd "$OUT_BASE/apk"
    SUM_TARGETS=()
    for f in HomeMate-Core-v"${VERSION_NAME}"-android-*.apk; do
      if [[ -f "$f" ]]; then
        SUM_TARGETS+=("$f")
      fi
    done
    if [[ "${#SUM_TARGETS[@]}" -gt 0 ]]; then
      $SHA256_CMD "${SUM_TARGETS[@]}" > SHA256SUMS.txt
      echo "  -> Generated $OUT_BASE/apk/SHA256SUMS.txt (${#SUM_TARGETS[@]} APK(s))"
    fi
  )
fi

echo "SUCCESS: Built $FINAL_APK ($(wc -c < "$FINAL_APK" | tr -d ' ') bytes)"
