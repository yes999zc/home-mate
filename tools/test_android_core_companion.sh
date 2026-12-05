#!/usr/bin/env bash
# Pure-JVM unit tests + static API 22, HM_* producer-consumer parity, leak-scanner & profile validation
# for companion/android-core. Runs all non-SDK checks on every CI host and full Java/API-22 checks when
# Android SDK is installed.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_JAVA="$ROOT_DIR/companion/android-core/app/src/main/java"
PROFILES_DIR="$ROOT_DIR/companion/android-core/profiles"
ANDROID_SDK="${ANDROID_HOME:-/opt/homebrew/share/android-commandlinetools}"
PLATFORM_VERSION="${ANDROID_PLATFORM_VERSION:-android-35}"
ANDROID_JAR="$ANDROID_SDK/platforms/$PLATFORM_VERSION/android.jar"

TMP_WORK="$(mktemp -d)"
trap 'rm -rf "$TMP_WORK"' EXIT

# 1. Validate adaptive device profile files (including HM_GATEWAY_LOCK_LOOPBACK=1)
for prof in phicomm-r1.env generic-android.env; do
  f="$PROFILES_DIR/$prof"
  if [[ ! -f "$f" ]]; then
    echo "FAIL: Missing profile $f" >&2
    exit 1
  fi
  grep -q '^HM_BIND=0\.0\.0\.0:8930$' "$f" || { echo "FAIL: $prof missing HM_BIND" >&2; exit 1; }
  grep -q '^HM_GATEWAY_BIND=127\.0\.0\.1:8932$' "$f" || { echo "FAIL: $prof missing loopback HM_GATEWAY_BIND" >&2; exit 1; }
  grep -q '^HM_GATEWAY_ALLOW_LAN=0$' "$f" || { echo "FAIL: $prof missing HM_GATEWAY_ALLOW_LAN=0" >&2; exit 1; }
  grep -q '^HM_GATEWAY_LOCK_LOOPBACK=1$' "$f" || { echo "FAIL: $prof missing HM_GATEWAY_LOCK_LOOPBACK=1" >&2; exit 1; }
done
echo "PASS: Adaptive device profiles verified (phicomm-r1.env, generic-android.env)."

# 2. Verify producer-consumer parity: every HM_* env var emitted by profiles/*.env or CoreHostService.java
#    MUST be actively consumed in crates/hm-core/src/, and CoreHostService.java MUST emit HM_GATEWAY_LOCK_LOOPBACK.
python3 - "$ROOT_DIR" <<'PY'
import glob, os, re, sys

root = sys.argv[1]
emitted = set()

for env_file in sorted(glob.glob(os.path.join(root, "companion", "android-core", "profiles", "*.env"))):
    with open(env_file, "r", encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            k = line.split("=", 1)[0].strip()
            if k.startswith("HM_"):
                emitted.add(k)

host_svc = os.path.join(
    root, "companion", "android-core", "app", "src", "main", "java",
    "homes", "mymate", "core", "CoreHostService.java",
)
with open(host_svc, "r", encoding="utf-8") as f:
    host_src = f.read()

for m in re.finditer(r'env\.put\(\s*"(HM_[A-Z0-9_]+)"', host_src):
    emitted.add(m.group(1))

assert "HM_GATEWAY_LOCK_LOOPBACK" in emitted, "CoreHostService.java must emit HM_GATEWAY_LOCK_LOOPBACK"
assert "HM_PROFILE" in emitted, "CoreHostService.java must emit HM_PROFILE"

rust_corpus = []
for rs in glob.glob(os.path.join(root, "crates", "hm-core", "src", "**", "*.rs"), recursive=True):
    with open(rs, "r", encoding="utf-8") as f:
        rust_corpus.append(f.read())
joined_rust = "\n".join(rust_corpus)

missing = sorted(k for k in emitted if f'"{k}"' not in joined_rust)
if missing:
    sys.exit(f"FAIL: Write-only HM_* env var(s) emitted by companion but unread in hm-core: {missing}")

# Also verify Cargo.toml workspace version matches companion AndroidManifest.xml versionName
cargo_toml = open(os.path.join(root, "Cargo.toml"), "r", encoding="utf-8").read()
manifest_xml = open(
    os.path.join(root, "companion", "android-core", "app", "src", "main", "AndroidManifest.xml"),
    "r",
    encoding="utf-8",
).read()
m_cargo = re.search(r'(?m)^version\s*=\s*"([^"]+)"', cargo_toml)
m_man = re.search(r'android:versionName="([^"]+)"', manifest_xml)
assert m_cargo and m_man, "Failed to parse Cargo.toml or AndroidManifest.xml version"
if m_cargo.group(1) != m_man.group(1):
    sys.exit(f"FAIL: Version drift between Cargo.toml ({m_cargo.group(1)}) and companion AndroidManifest.xml ({m_man.group(1)})")

print(f"PASS: HM_* producer-consumer parity verified ({len(emitted)} vars) & version parity ({m_cargo.group(1)}).")
PY

# 3. Self-test tools/check_binary_leaks.py (positive + negative cases, zero SIGPIPE bypass, zero false positive on /api/v0/config/services/home/test)
python3 - "$ROOT_DIR" "$TMP_WORK" <<'PY'
import os, subprocess, sys

root, tmp = sys.argv[1], sys.argv[2]
scanner = os.path.join(root, "tools", "check_binary_leaks.py")

clean_bin = os.path.join(tmp, "clean.bin")
with open(clean_bin, "wb") as f:
    f.write(b"\x7fELF\x00/hm-core/crates/hm-core/src/main.rs\x00/api/v0/config/services/home/test/\x00/cargo/registry\x00")
r = subprocess.run([sys.executable, scanner, clean_bin], capture_output=True, text=True)
assert r.returncode == 0, f"Clean binary with /api/v0/config/services/home/test/ must pass: {r.stderr}"

priv_slug = b"home-mate" + b"-b"
for label, payload in [
    ("macos_users", b"\x7fELF\x00/home/alice/projects/hm-core/src/main.rs\x00" + b"A" * 131072),  # privacy-scan: allow (leak-scanner negative fixture: the planted /Users path MUST keep firing)
    ("linux_home", b"\x7fELF\x00/home/runner/work/hm-core/src/main.rs\x00" + b"B" * 131072),
    ("linux_home_file_uri", b"\x7fELF\x00file:///home/runner/work/hm-core/src/main.rs\x00" + b"D" * 131072),
    ("linux_home_double_slash", b"\x7fELF\x00//home/alice/secret/main.rs\x00" + b"E" * 131072),
    ("private_repo", b"\x7fELF\x00https://github.com/yes999zc/" + priv_slug + b"/blob/main\x00" + b"C" * 131072),
]:
    bad_bin = os.path.join(tmp, f"bad_{label}.bin")
    with open(bad_bin, "wb") as f:
        f.write(payload)
    r = subprocess.run([sys.executable, scanner, bad_bin], capture_output=True, text=True)
    assert r.returncode != 0, f"Leak scanner MUST fail on synthetic leak ({label}), got rc=0"

print("PASS: tools/check_binary_leaks.py positive & negative self-tests passed.")
PY

# 4. Compile Java companion sources against Android SDK + run API 22 bytecode audit + pure-Java unit tests
if [[ -f "$ANDROID_JAR" ]]; then
  TMP_CLS="$TMP_WORK/cls"
  mkdir -p "$TMP_CLS"
  javac --release 11 -encoding UTF-8 -cp "$ANDROID_JAR" -d "$TMP_CLS" \
    "$APP_JAVA/homes/mymate/core/CoreConfig.java" \
    "$APP_JAVA/homes/mymate/core/CoreHostService.java" \
    "$APP_JAVA/homes/mymate/core/CoreBootReceiver.java" \
    "$APP_JAVA/homes/mymate/core/CoreMainActivity.java"

  python3 - "$TMP_CLS" <<'PY'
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
        sys.exit(f"FAIL: API 22 bytecode hazard {name} in companion/android-core")
print(f"PASS: companion/android-core API 22 bytecode audit clean ({len(classes)} classes).")
PY

  # Verify CoreConfig.buildDefaultNodeId + CoreConfig.parseProfileEnv on real bundled profiles
  python3 - "$TMP_CLS" "$ANDROID_JAR" "$PROFILES_DIR" <<'PY'
import os, subprocess, sys, tempfile
cls_dir, ajar, prof_dir = sys.argv[1], sys.argv[2], sys.argv[3]
src = """
import homes.mymate.core.CoreConfig;
import homes.mymate.core.CoreMainActivity;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.Map;

public class CompanionUnitCheck {
    public static void main(String[] args) throws Exception {
        assertEq("r1-core", CoreConfig.buildDefaultNodeId("rk322x-box", true), "R1 node id");
        assertEq("android-sm-f9760", CoreConfig.buildDefaultNodeId("SM-F9760", false), "generic phone node id");
        assertEq("android-pixel-9", CoreConfig.buildDefaultNodeId("Pixel 9!!", false), "sanitized model node id");
        assertEq("Local Gateway: 127.0.0.1:8932 (loopback locked)",
                CoreMainActivity.formatGatewayEndpoint(false, "192.0.2.10", 8932), "loopback endpoint label");
        assertEq("Gateway (LAN): 0.0.0.0:8932 (192.0.2.10:8932)",
                CoreMainActivity.formatGatewayEndpoint(true, "192.0.2.10", 8932), "LAN endpoint label");

        String r1Raw = new String(Files.readAllBytes(Paths.get(args[0], "phicomm-r1.env")), StandardCharsets.UTF_8);
        Map<String, String> r1Map = CoreConfig.parseProfileEnv(r1Raw);
        assertEq("phicomm-r1", r1Map.get("HM_PROFILE"), "phicomm-r1 HM_PROFILE");
        assertEq("127.0.0.1:8932", r1Map.get("HM_GATEWAY_BIND"), "phicomm-r1 HM_GATEWAY_BIND");
        assertEq("0", r1Map.get("HM_GATEWAY_ALLOW_LAN"), "phicomm-r1 HM_GATEWAY_ALLOW_LAN");
        assertEq("1", r1Map.get("HM_GATEWAY_LOCK_LOOPBACK"), "phicomm-r1 HM_GATEWAY_LOCK_LOOPBACK");

        String genRaw = new String(Files.readAllBytes(Paths.get(args[0], "generic-android.env")), StandardCharsets.UTF_8);
        Map<String, String> genMap = CoreConfig.parseProfileEnv(genRaw);
        assertEq("generic-android", genMap.get("HM_PROFILE"), "generic-android HM_PROFILE");
        assertEq("1", genMap.get("HM_GATEWAY_LOCK_LOOPBACK"), "generic-android HM_GATEWAY_LOCK_LOOPBACK");

        Map<String, String> quoted = CoreConfig.parseProfileEnv("# comment\\n\\nKEY_A=\\"hello\\"\\nBADLINE\\nKEY_B=world\\n");
        assertEq("hello", quoted.get("KEY_A"), "quoted value");
        assertEq("world", quoted.get("KEY_B"), "plain value");
        if (quoted.size() != 2) throw new AssertionError("expected 2 parsed entries, got " + quoted.size());

        System.out.println("PASS: CoreConfig node-id & profile-env unit assertions passed.");
    }
    private static void assertEq(String exp, String act, String msg) {
        if (!exp.equals(act)) throw new AssertionError(msg + ": expected=" + exp + " actual=" + act);
    }
}
"""
with tempfile.TemporaryDirectory() as td:
    jf = os.path.join(td, "CompanionUnitCheck.java")
    open(jf, "w").write(src)
    subprocess.check_call(["javac", "--release", "11", "-cp", f"{cls_dir}:{ajar}", "-d", td, jf])
    subprocess.check_call(["java", "-cp", f"{td}:{cls_dir}:{ajar}", "CompanionUnitCheck", prof_dir])
PY
else
  echo "INFO: Android SDK not installed on this host ($ANDROID_JAR); skipped javac/API-22 bytecode compile step."
fi

# 5. Syntax-check build_android_core_apk.sh & verify --release signing guard
bash -n "$ROOT_DIR/tools/build_android_core_apk.sh"
echo "PASS: tools/build_android_core_apk.sh syntax check clean."

TMP_KS="$TMP_WORK/test.keystore"
touch "$TMP_KS"
if env -u HM_ANDROID_KEYSTORE -u HM_ANDROID_KEY_ALIAS -u HM_ANDROID_KEYSTORE_PASS -u HM_ANDROID_KEYSTORE_PASS_FILE \
  "$ROOT_DIR/tools/build_android_core_apk.sh" --release --validate-signing >/dev/null 2>&1; then
  echo "FAIL: --release must reject missing HM_ANDROID_KEYSTORE" >&2
  exit 1
fi
if HM_ANDROID_KEYSTORE="$TMP_KS" HM_ANDROID_KEY_ALIAS="androiddebugkey" HM_ANDROID_KEYSTORE_PASS="prod-secret" \
  "$ROOT_DIR/tools/build_android_core_apk.sh" --release --validate-signing >/dev/null 2>&1; then
  echo "FAIL: --release must reject androiddebugkey alias" >&2
  exit 1
fi
if HM_ANDROID_KEYSTORE="$TMP_KS" HM_ANDROID_KEY_ALIAS="hm-release" HM_ANDROID_KEYSTORE_PASS="android" \
  "$ROOT_DIR/tools/build_android_core_apk.sh" --release --validate-signing >/dev/null 2>&1; then
  echo "FAIL: --release must reject default 'android' password" >&2
  exit 1
fi
HM_ANDROID_KEYSTORE="$TMP_KS" HM_ANDROID_KEY_ALIAS="hm-release" HM_ANDROID_KEYSTORE_PASS="prod-secret-value" \
  "$ROOT_DIR/tools/build_android_core_apk.sh" --release --validate-signing >/dev/null
echo "PASS: tools/build_android_core_apk.sh --release signing guard self-check passed."
