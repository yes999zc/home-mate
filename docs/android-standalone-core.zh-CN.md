# Home Mate 独立安卓核心伴侣包（Android Standalone Core）

`companion/android-core/` 是位于 Home Mate Core 主仓库内的**独立伴侣 APK（`homes.mymate.core`）**，通过 Android NDK 将精简版 `hm-core`（`--no-default-features`）编译为原生 Bionic `libhmcore.so`，并随包携带 Web 控制台静态资源。

安装该伴侣包后，**斐讯 R1、闲置旧手机、平板或 86 墙面屏**无需外部 NAS 或 Docker，即可在单机上同时运行 `hm-core` 与 `home-mate-gateway-android`（通过本机回环 `127.0.0.1:8932` 通信），同时在 `http://<设备IP>:8930/` 对外提供完整 Web 控制台。

## 架构特点

- **独立解耦**：属于 Core 主仓的设备自适应形态，不增加普通手机网关 APK 体积。
- **原生 Android DNS 解析**：通过 NDK Clang 链接系统 Bionic `libc.so`，原生调用系统 `getaddrinfo`，彻底规避无 `/etc/resolv.conf` 导致的公网域名解析失败，并内置 `rustls` + `webpki-roots` 根证书（不受 Android 5.1 过期根证书影响）。
- **免 Root 运行与开机自启**：借助 `android:extractNativeLibs="true"` 从 `nativeLibraryDir` 直接拉起 `libhmcore.so`，由前台服务 `CoreHostService` 与 `CoreBootReceiver` 托管进程生命周期及 SQLite 数据目录（`getFilesDir()/data`）。
- **设备自适应配置（`HM_PROFILE`）**：APK 内置打包 `companion/android-core/profiles/{phicomm-r1,generic-android}.env`（`assets/profiles/`），启动时自动识别斐讯 R1（`phicomm-r1`）与通用安卓设备（`generic-android`）。`hm-core` 实际读取 `HM_PROFILE`，在 `/api/v0/status` 中回显 `"profile"` 字段，并对 `phicomm-r1` 启用低内存调优（SQLite `PRAGMA cache_size=-1024`、`PRAGMA mmap_size=0`、`PRAGMA temp_store=FILE` 以及 2 线程 Tokio 运行时）。
- **默认回环锁定安全边界（`HM_GATEWAY_LOCK_LOOPBACK`）**：默认注入 `HM_GATEWAY_BIND=127.0.0.1:8932`、`HM_GATEWAY_ALLOW_LAN=0` 与 `HM_GATEWAY_LOCK_LOOPBACK=1`，即使完成配对鉴权后也严格锁定在本机回环；仅当用户在界面主动勾选「允许局域网其他网关接入 (:8932)」时，才切换为 `0.0.0.0:8932`（`HM_GATEWAY_ALLOW_LAN=1`、`HM_GATEWAY_LOCK_LOOPBACK=0`）并在后台线程平滑重启核心。

## 直接下载预编译签名 APK（推荐，免编译）

自 **`v0.6.2`** 起，每次 Release 均直接附带官方正式签名的预编译伴侣包与 `SHA256SUMS.txt`（[前往 Releases 下载](https://github.com/yes999zc/home-mate/releases/latest)），小白用户**无需本地编译**：

- **斐讯 R1（32 位 ARMv7）**：`HomeMate-Core-v0.6.2-android-armeabi-v7a.apk`（约 6.9 MB；使用 R1 一键安装包 `HomeMate-R1-Installer-v2.6.2.zip` 时向导会自动下载并校验）。
- **闲置安卓手机 / 平板 / 86 墙面屏**：`HomeMate-Core-v0.6.2-android-universal.apk`（同时含 `arm64-v8a + armeabi-v7a`，直接安装到设备，再配对安装 `HomeMate-Gateway-v2.6.2-*.apk` 即可）。

## 本地构建（仅开发者自定义需要）

前置依赖：已安装 Rust `armv7-linux-androideabi` / `aarch64-linux-android` 目标、Android SDK (`android-35`, `build-tools 35.0.0`) 与 Android NDK。

> **Linux 开发者：构建前必须先设置 `ANDROID_HOME`。** 构建脚本从 `ANDROID_HOME` 读取 SDK 根目录，未设置时只会回退到 macOS Homebrew 专有默认路径（`/opt/homebrew/share/android-commandlinetools`），在 Linux 上会找不到 SDK/NDK，需先导出（例如 `export ANDROID_HOME=/opt/android-sdk`）。`ANDROID_NDK_HOME` 可不设——未设置时会在 `$ANDROID_HOME/ndk/*` 下自动探测 NDK。

```bash
# 开发构建：通用双架构伴侣包（armeabi-v7a + arm64-v8a）
./tools/build_android_core_apk.sh --abi universal

# 开发构建：斐讯 R1 专用 32 位伴侣包（armeabi-v7a）
./tools/build_android_core_apk.sh --abi armeabi-v7a

# 正式签名发布构建（强制校验生产签名凭证，拒绝 androiddebugkey 与默认 android 密码）
HM_ANDROID_KEYSTORE=/path/to/prod.keystore \
HM_ANDROID_KEY_ALIAS=homemate-release \
HM_ANDROID_KEYSTORE_PASS_FILE=/path/to/keystore.pass \
HM_ANDROID_KEY_PASS_FILE=/path/to/key.pass \
  ./tools/build_android_core_apk.sh --abi universal --release
```

`--release` 模式必须提供 `HM_ANDROID_KEYSTORE`、非调试别名 `HM_ANDROID_KEY_ALIAS` 以及非默认密码（`HM_ANDROID_KEYSTORE_PASS` / `HM_ANDROID_KEYSTORE_PASS_FILE`，可选 `HM_ANDROID_KEY_PASS` / `HM_ANDROID_KEY_PASS_FILE`，均支持 `env:<VAR>` 与 `file:<PATH>`）。

产出路径：`build/android-core/apk/HomeMate-Core-v<VER>-android-<abi>.apk` 与 `SHA256SUMS.txt`。

## 斐讯 R1 单机一体化部署

### 推荐方式：一键双击向导 / `provision_r1.py`（1 秒 ADB + 纯 HTTP `BootInstaller`）

新手可直接使用 `home-mate-gateway-android` 中的双击向导（macOS 双击 `tools/install_r1_macos.command`，Windows 双击 `tools/install_r1_windows.bat`），或在终端运行一条命令完成 Core + Gateway 双包安装、配置回环 `127.0.0.1` 与自动断开 ADB：

```bash
# 1. 自动从 GitHub Releases 下载并校验最新 Core + Gateway APK（--core-host 自动默认 127.0.0.1）
python3 ../home-mate-gateway-android/tools/provision_r1.py \
  --discover --auto-download --room "书房"

# 2. 或使用本地刚构建好的 APK（传入 --core-apk 时 --core-host 自动默认 127.0.0.1）
python3 ../home-mate-gateway-android/tools/provision_r1.py \
  --ip <R1_LAN_IP> \
  --core-apk build/android-core/apk/HomeMate-Core-v*-android-armeabi-v7a.apk \
  --gateway-apk ../home-mate-gateway-android/build/outputs/apk/HomeMate-Gateway-*-universal.apk \
  --room "书房"

# 3. 浏览器打开 http://<R1_LAN_IP>:8930/ 完成 ASR / LLM / TTS 配置
```

`provision_r1.py` 仅用 1 秒 ADB 推送约 25 KB 的微型引导器 `hm-dl.dex`，收到 HTTP `phase=hello` 后立即 `adb disconnect`，后续断点续传下载、SHA-256 校验、顺序 `pm install -r`、启动 `CoreMainActivity` 与网关配对均 100% 走局域网纯 HTTP，彻底避开原厂 R1 单线程 `adbd` 推送大包卡死问题；若旧包签名冲突，追加 `--uninstall-on-sig-mismatch` 即可自动恢复。

### 手动兜底方案（仅用于无 `provision_r1.py` 的排障场景）

> **重要（原厂 R1 `adbd` 可靠性）**：请勿在原厂 R1（Android 5.1.1）上使用前台 `adb install -r` 或 `nohup`。`adbd` 为单线程事件循环且会在断连时杀死随会话启动的子进程（`nohup` 无法存活，前台 `adb install -r` 极易卡死超过 5 分钟）。手动排障时请始终采用 `trap '' HUP` 脱机 `pm install` + `pm.rc` 轮询模式；若 `adbd` 出现间歇 `error: closed`，循环执行 `adb disconnect <R1_LAN_IP>:5555 && adb connect <R1_LAN_IP>:5555` + `adb shell echo alive` 探测，通常 30–60 秒内自愈，结束后务必执行 `adb disconnect <R1_LAN_IP>:5555` 以免阻塞 Web-OTA。

```bash
# 1. 推包并以 trap '' HUP 脱机安装独立 Core 伴侣包（轮询 pm.rc）
adb -s <R1_LAN_IP>:5555 shell "mkdir -p /data/local/tmp/hm-ota && rm -f /data/local/tmp/hm-ota/hm-core.apk /data/local/tmp/hm-ota/pm.out /data/local/tmp/hm-ota/pm.rc"
adb -s <R1_LAN_IP>:5555 push build/android-core/apk/HomeMate-Core-v*-android-armeabi-v7a.apk /data/local/tmp/hm-ota/hm-core.apk
adb -s <R1_LAN_IP>:5555 shell "trap '' HUP; ( CLASSPATH=/system/framework/pm.jar app_process /system/bin com.android.commands.pm.Pm install -r /data/local/tmp/hm-ota/hm-core.apk > /data/local/tmp/hm-ota/pm.out 2>&1; echo \$? > /data/local/tmp/hm-ota/pm.rc ) </dev/null >/dev/null 2>&1 &"
# 每 3 秒轮询直到 pm.rc 出现（0 且 pm.out 含 Success），再清理并启动：
adb -s <R1_LAN_IP>:5555 shell "cat /data/local/tmp/hm-ota/pm.rc 2>/dev/null; cat /data/local/tmp/hm-ota/pm.out 2>/dev/null"
adb -s <R1_LAN_IP>:5555 shell "rm -f /data/local/tmp/hm-ota/hm-core.apk /data/local/tmp/hm-ota/pm.out /data/local/tmp/hm-ota/pm.rc && am start -n homes.mymate.core/.CoreMainActivity"
adb disconnect <R1_LAN_IP>:5555
```
