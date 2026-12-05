# Home Mate 独立安卓核心伴侣包（Android Standalone Core）

`companion/android-core/` 是位于 Home Mate Core 主仓库内的**独立伴侣 APK（`homes.mymate.core`）**，通过 Android NDK 将精简版 `hm-core`（`--no-default-features`）编译为原生 Bionic `libhmcore.so`，并随包携带 Web 控制台静态资源。

安装该伴侣包后，**斐讯 R1、闲置旧手机、平板或 86 墙面屏**无需外部 NAS 或 Docker，即可在单机上同时运行 `hm-core` 与 `home-mate-gateway-android`（通过本机回环 `127.0.0.1:8932` 通信），同时在 `http://<设备IP>:8930/` 对外提供完整 Web 控制台。

## 架构特点

- **独立解耦**：属于 Core 主仓的设备自适应形态，不增加普通手机网关 APK 体积。
- **原生 Android DNS 解析**：通过 NDK Clang 链接系统 Bionic `libc.so`，原生调用系统 `getaddrinfo`，彻底规避无 `/etc/resolv.conf` 导致的公网域名解析失败，并内置 `rustls` + `webpki-roots` 根证书（不受 Android 5.1 过期根证书影响）。
- **免 Root 运行与开机自启**：借助 `android:extractNativeLibs="true"` 从 `nativeLibraryDir` 直接拉起 `libhmcore.so`，由前台服务 `CoreHostService` 与 `CoreBootReceiver` 托管进程生命周期及 SQLite 数据目录（`getFilesDir()/data`）。
- **设备自适应配置（`HM_PROFILE`）**：APK 内置打包 `companion/android-core/profiles/{phicomm-r1,generic-android}.env`（`assets/profiles/`），启动时自动识别斐讯 R1（`phicomm-r1`）与通用安卓设备（`generic-android`）。`hm-core` 实际读取 `HM_PROFILE`，在 `/api/v0/status` 中回显 `"profile"` 字段，并对 `phicomm-r1` 启用低内存调优（SQLite `PRAGMA cache_size=-1024`、`PRAGMA mmap_size=0`、`PRAGMA temp_store=FILE` 以及 2 线程 Tokio 运行时）。
- **默认回环锁定安全边界（`HM_GATEWAY_LOCK_LOOPBACK`）**：默认注入 `HM_GATEWAY_BIND=127.0.0.1:8932`、`HM_GATEWAY_ALLOW_LAN=0` 与 `HM_GATEWAY_LOCK_LOOPBACK=1`，即使完成配对鉴权后也严格锁定在本机回环；仅当用户在界面主动勾选「允许局域网其他网关接入 (:8932)」时，才切换为 `0.0.0.0:8932`（`HM_GATEWAY_ALLOW_LAN=1`、`HM_GATEWAY_LOCK_LOOPBACK=0`）并在后台线程平滑重启核心。

## 本地构建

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

```bash
# 1. 安装独立 Core 伴侣包并启动（原厂 R1 adbd 会拦截直接 pm install，改用 app_process 调用 Pm）
adb -s <R1_LAN_IP>:5555 push build/android-core/apk/HomeMate-Core-v*-android-armeabi-v7a.apk /data/local/tmp/hm-core.apk
adb -s <R1_LAN_IP>:5555 shell "CLASSPATH=/system/framework/pm.jar app_process /system/bin com.android.commands.pm.Pm install -r /data/local/tmp/hm-core.apk && rm -f /data/local/tmp/hm-core.apk"
adb -s <R1_LAN_IP>:5555 shell "am start -n homes.mymate.core/.CoreMainActivity"

# 2. 将 R1 网关指向本机回环 127.0.0.1
python3 ../home-mate-gateway-android/tools/provision_r1.py \
  --ip <R1_LAN_IP> --skip-install --skip-prep --no-verify \
  --core-host 127.0.0.1 --room "书房"

# 3. 浏览器打开 http://<R1_LAN_IP>:8930/ 完成 ASR / LLM / TTS 配置
```
