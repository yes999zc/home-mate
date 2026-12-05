# Home Mate Standalone Android Core Companion (`homes.mymate.core`)

`companion/android-core/` is an **independent companion APK** hosted inside the main Home Mate Core repository. It packages a slim Android NDK build of `hm-core` (`--no-default-features`) as `libhmcore.so` alongside the Web Console static assets.

Installing this companion APK turns a **Phicomm R1 speaker, spare Android phone, tablet, or 86 wall panel** into a self-contained all-in-one Home Mate node (running `hm-core` + `home-mate-gateway-android` over `127.0.0.1:8932` with the Web Console on `:8930`) — zero NAS or Docker required.

## Key Design Properties

- **Decoupled Companion Form Factor**: Lives in the HM Core repo as an adaptive device configuration so regular Android gateway APKs remain compact.
- **Native Android DNS & Modern TLS**: Cross-compiled against Android NDK Bionic (`armv7a-linux-androideabi21-clang` / `aarch64-linux-android21-clang`) so `getaddrinfo` natively resolves Android DNS without `/etc/resolv.conf`, paired with `rustls` + `webpki-roots` so Android 5.1's expired system CA store is never an issue.
- **Unrooted Supervision & Boot Auto-Start**: Uses `android:extractNativeLibs="true"` to execute `libhmcore.so` directly from `nativeLibraryDir`, supervised by foreground `CoreHostService` + `CoreBootReceiver` with app-private SQLite storage (`getFilesDir()/data`).
- **Adaptive Device Profiles (`HM_PROFILE`)**: Bundles `companion/android-core/profiles/{phicomm-r1,generic-android}.env` into APK `assets/profiles/` and auto-detects Phicomm R1 (`phicomm-r1`) vs generic Android (`generic-android`). `hm-core` consumes `HM_PROFILE` at startup — exposing `"profile"` in `/api/v0/status` and applying real low-RAM tuning on `phicomm-r1` (`PRAGMA cache_size=-1024`, `PRAGMA mmap_size=0`, `PRAGMA temp_store=FILE`, 2 Tokio worker threads).
- **Loopback-Locked Gateway Security Default (`HM_GATEWAY_LOCK_LOOPBACK`)**: Defaults to `HM_GATEWAY_BIND=127.0.0.1:8932` with `HM_GATEWAY_ALLOW_LAN=0` and `HM_GATEWAY_LOCK_LOOPBACK=1` so the gateway stays strictly bound to `127.0.0.1:8932` even after household token pairing. Enabling the **Allow LAN gateways (:8932)** toggle switches to `HM_GATEWAY_BIND=0.0.0.0:8932`, `HM_GATEWAY_ALLOW_LAN=1`, `HM_GATEWAY_LOCK_LOOPBACK=0` and restarts Core off the UI thread.

## Building Locally

Prerequisites: Rust targets `armv7-linux-androideabi` / `aarch64-linux-android`, Android SDK (`android-35`, `build-tools 35.0.0`), and Android NDK.

> **Linux developers: set `ANDROID_HOME` before building.** The script reads the SDK root from `ANDROID_HOME` and otherwise falls back to a macOS-only default (`/opt/homebrew/share/android-commandlinetools`), so on Linux it will fail to find the SDK/NDK until you export it (e.g. `export ANDROID_HOME=/opt/android-sdk`). `ANDROID_NDK_HOME` is optional — the NDK is auto-detected under `$ANDROID_HOME/ndk/*` when unset.

```bash
# Dev build: universal dual-ABI companion APK (armeabi-v7a + arm64-v8a)
./tools/build_android_core_apk.sh --abi universal

# Dev build: compact 32-bit Phicomm R1 companion APK (armeabi-v7a only)
./tools/build_android_core_apk.sh --abi armeabi-v7a

# Production signed release build (refuses debug alias / default 'android' passwords)
HM_ANDROID_KEYSTORE=/path/to/prod.keystore \
HM_ANDROID_KEY_ALIAS=homemate-release \
HM_ANDROID_KEYSTORE_PASS_FILE=/path/to/keystore.pass \
HM_ANDROID_KEY_PASS_FILE=/path/to/key.pass \
  ./tools/build_android_core_apk.sh --abi universal --release
```

`--release` requires explicit `HM_ANDROID_KEYSTORE`, non-debug `HM_ANDROID_KEY_ALIAS`, and non-default passwords via `HM_ANDROID_KEYSTORE_PASS` / `HM_ANDROID_KEYSTORE_PASS_FILE` (and optional `HM_ANDROID_KEY_PASS` / `HM_ANDROID_KEY_PASS_FILE`, supporting `env:<VAR>` and `file:<PATH>`).

Artifact output: `build/android-core/apk/HomeMate-Core-v<VER>-android-<abi>.apk` + `SHA256SUMS.txt`.

## Deploying All-in-One Mode on Phicomm R1

```bash
# 1. Install and launch the companion Core APK (stock R1 adbd blocks bare `pm install`, so invoke Pm via app_process)
adb -s <R1_LAN_IP>:5555 push build/android-core/apk/HomeMate-Core-v*-android-armeabi-v7a.apk /data/local/tmp/hm-core.apk
adb -s <R1_LAN_IP>:5555 shell "CLASSPATH=/system/framework/pm.jar app_process /system/bin com.android.commands.pm.Pm install -r /data/local/tmp/hm-core.apk && rm -f /data/local/tmp/hm-core.apk"
adb -s <R1_LAN_IP>:5555 shell "am start -n homes.mymate.core/.CoreMainActivity"

# 2. Point the Android gateway on R1 to loopback 127.0.0.1
python3 ../home-mate-gateway-android/tools/provision_r1.py \
  --ip <R1_LAN_IP> --skip-install --skip-prep --no-verify \
  --core-host 127.0.0.1 --room "Study"

# 3. Open http://<R1_LAN_IP>:8930/ in a browser to configure ASR / LLM / TTS
```
