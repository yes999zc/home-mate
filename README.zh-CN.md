<p align="center">
  <img src="docs/assets/hero-banner-zh.png" alt="Home Mate · 小瑞 — 纯 Rust 边缘语音大脑、多网关隔离与家庭主脑生态" width="100%" />
</p>

<p align="center">
  <a href="README.md"><strong>English</strong></a> · <strong>简体中文</strong> · <a href="https://harness.fan"><strong>官方网站 (harness.fan)</strong></a>
</p>

<p align="center">
  <a href="https://harness.fan"><img src="https://img.shields.io/badge/Website-harness.fan-1f6b45?style=flat-square" alt="官方网站" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0-2e7d4f?style=flat-square" alt="AGPL-3.0" /></a>
  <a href="LICENSE-PROTOCOL-APACHE-2.0"><img src="https://img.shields.io/badge/Protocol_v2_Spec-Apache--2.0-245a8d?style=flat-square" alt="Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/核心-纯_Rust_%2B_Vue_3-175536?style=flat-square" alt="纯 Rust + Vue 3" />
  <img src="https://img.shields.io/badge/网关生态-Linux_(Dot2%2FLX06)_%7C_ESP32--S3_(3.5寸%2FCube%2F无屏)_%7C_Android_(桌宠%2F86屏%2F带屏音箱)-364239?style=flat-square" alt="全形态四仓网关生态" />
</p>

---

## 1. 项目介绍

**Home Mate（中文名：小瑞）** 是开源项目 [小瑞 · rui](https://github.com/yes999zc/rui) 的下一代纯 Rust 全面演进版，采用 **「边缘主权大脑 + 多形态网关严格隔离 + 家庭主脑 Agent」** 三层架构：

- **边缘主权大脑（`hm-core`）**：既可 **100% 运行在音箱本体**（Echo Dot 2、256 MB 小米 LX06）或免 Root 斐讯 R1 / 闲置安卓设备上（`companion/android-core/`），也可作为 **NAS / 服务器全量 Docker 中枢**（`linux/amd64` + `linux/arm64`）承载全屋终端。
- **多形态网关严格隔离（Northbound Protocol v2）**：单台 `hm-core` 可同时稳定接入 Linux 音箱、ESP32-S3 桌面屏与多台 Android 终端，每台设备独立会话、分硬件家族隔离 KWS 灵敏度、独立音频 EQ 与多房间唤醒仲裁。
- **家庭主脑异步委派（Master Brain）**：边缘端负责毫秒级唤醒、日常快答、音乐/故事/提醒与 Home Assistant 写后回读控家；复杂长任务、跨工具检索与节点巡检通过异步委派交给家庭主脑 Agent 后台执行，不阻塞日常语音对话。

> [!IMPORTANT]
> **硬件研究用途声明与自研定制音箱计划**
> 1. **存量音箱仅作技术研究使用**：本项目对**小米小爱音箱 Pro（`LX06`）**、**亚马逊 Echo Dot 2（`RS03QR`）**与**斐讯 `R1`**三款商业音箱的适配代码与部署脚本，**仅作为端侧纯 Rust 语音架构研究、多房间声学仲裁验证与个人非商业实验用途**。相关品牌与型号商标均归原厂商所有，本项目与小米、亚马逊、斐讯无任何关联，**亦不售卖任何改装版第三方品牌音箱**。
> 2. **正在开发原生定制音箱**：我们正在自主研发**专为 Home Mate · 小瑞 打造的原生定制智能音箱硬件**（开放式远场多麦克风阵列、定制高保真声学腔体、出厂原生搭载主权 Rust 语音系统，无需任何第三方解锁前置步骤），敬请期待。

---

## 2. 支持机型列表

<p align="center">
  <img src="docs/assets/architecture-v3-light.webp" alt="Home Mate · 小瑞 边缘脑 + 多网关隔离 + 家庭主脑架构图" width="100%" />
</p>

| 设备 / 形态 | 部署方式 | 是否需要 NAS | 对应仓库 |
| :--- | :--- | :--- | :--- |
| **NAS / Linux / macOS 服务器** | 全量 Docker 中枢（`hm-core` + 内置 Silero VAD + 控制台 `:8930`） | 本机即中枢 | [home-mate](https://github.com/yes999zc/home-mate/releases/latest) |
| **斐讯 R1 / 闲置安卓** | 单机独立全合一（`companion/android-core` + 网关走回环） | **否**（零 NAS） | [home-mate-gateway-android](https://github.com/yes999zc/home-mate-gateway-android/releases/latest) |
| **小米小爱音箱 Pro（LX06）** | **256 MB**：本机双唤醒独立运行<br/>**128 MB**：实验性 `--thin` 瘦网关 | 256 MB：**否**<br/>128 MB：**是** | [home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux/releases/latest) |
| **Amazon Echo Dot 2（第二代）** | 512 MB 本机满血独立（`emOS` + 7 麦硬件参考 AEC + A/B OTA） | **否** | [home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux/releases/latest) |
| **ESP32-S3 桌面屏与无屏板** | CHD 3.5 寸纸墨屏 / CubeBox 1.54 寸 / 无屏板（`ESP-IDF 6.1`） | **是** | [home-mate-gateway-esp32](https://github.com/yes999zc/home-mate-gateway-esp32/releases/latest) |
| **安卓手机 / 平板 / 86 墙面屏 / 带屏音箱** | 自适应零依赖 APK（Android 5–16），含小瑞像素桌宠与离线唤醒 | **是** *（也可走 3.2 单机独立）* | [home-mate-gateway-android](https://github.com/yes999zc/home-mate-gateway-android/releases/latest) |

> 原独立维护的 `home-mate-gateway-dot2` 与 `home-mate-gateway-lx06` 已统一合并至 **[yes999zc/home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux)**。

---

## 3. 每种机型如何安装（含 AI 编程助手部署话术）

下方每种机型均提供前置条件、快速命令，并折叠附带可直接复制给 AI 编程助手的一键部署话术。

### 3.1 NAS / 服务器全量 Docker 中枢

1 条容器命令拉起 linux/amd64 + linux/arm64 全量核心，承载 ESP32-S3、安卓终端、128 MB LX06 与全屋多机唤醒仲裁。

- 群晖 / 飞牛 / Unraid / Linux / Mac（Docker 或 OrbStack）。
- 开放 8930/tcp（控制台）、8932/tcp（北向 v2 网关）与 8933/udp（局域网发现）。

```bash
docker run -d --name hm-core --restart unless-stopped \
  --network host \
  -e HM_GATEWAY_ALLOW_LAN=1 \
  -v "$PWD/data:/data" \
  ghcr.io/yes999zc/home-mate:latest
```

<details>
<summary><strong>展开：让 AI 编程助手部署（NAS / 服务器全量 Docker 中枢）</strong></summary>

```text
请帮我在局域网 NAS/服务器（<NAS_IP>）上部署 yes999zc/home-mate 的标准全量版 Docker hm-core（v0.6.1）：
1. 使用 ghcr.io/yes999zc/home-mate:latest 标准全量镜像（切勿 --slim），设置 HM_GATEWAY_ALLOW_LAN=1，持久化挂载 ./data:/data，开放 8930/tcp、8932/tcp 与 8933/udp。
2. 验证 <NAS_IP>:8930/ 返回 HTTP 200 且 /api/v0/status 健康。
3. 立即调用 /api/v0/auth/provision 生成家庭管理员令牌并安全保存在 Git 之外，再引导我配置 LLM/ASR/TTS 与可选家庭主脑 Agent。
```

</details>

### 3.2 斐讯 R1 · 单机独立全合一

companion/android-core 伴侣核心 + 网关跑在设备本机，无需 NAS/Docker，后续升级走 Web-OTA 零 ADB。

- 原厂未 Root 斐讯 R1，开启 ADB over Wi-Fi，与电脑在同一局域网。
- 准备伴侣核心 APK（armeabi-v7a）与 Android 网关 v2.6.1 universal APK。
- 严禁对原厂 R1 执行前台 adb install -r 或大包 adb push，全程走 provision_r1.py 纯 HTTP BootInstaller。

```bash
# 1. 构建 R1 紧凑版伴侣核心 APK
./tools/build_android_core_apk.sh --abi armeabi-v7a

# 2. 使用 1 秒 ADB + 纯 HTTP BootInstaller 一键装机（或双击 tools/install_r1_macos.command）
python3 ../home-mate-gateway-android/tools/provision_r1.py \
  --ip <R1_IP> --device-id r1-study --core-host 127.0.0.1 --room "书房" \
  --core-apk build/android-core/apk/HomeMate-Core-v*-android-armeabi-v7a.apk \
  --apk HomeMate-Gateway-v2.6.1-universal.apk
```

<details>
<summary><strong>展开：让 AI 编程助手部署（斐讯 R1 · 单机独立全合一）</strong></summary>

```text
请帮我把 Home Mate 单机独立伴侣核心部署到我的斐讯 R1 音箱（<R1_IP>，原厂固件未 Root，已开启 ADB over Wi-Fi）：
1. 从 yes999zc/home-mate 构建伴侣 APK（./tools/build_android_core_apk.sh --abi armeabi-v7a），并准备 yes999zc/home-mate-gateway-android Release v2.6.1 的 universal APK，核验 SHA256SUMS.txt。
2. 使用新版「1 秒 ADB + 纯 HTTP BootInstaller」一键装机：克隆 yes999zc/home-mate-gateway-android 到平级目录后执行 python3 ../home-mate-gateway-android/tools/provision_r1.py --ip <R1_IP> --device-id r1-study --core-host 127.0.0.1 --room "书房" --core-apk <伴侣APK> --apk <网关APK>（或引导我双击 tools/install_r1_macos.command / tools/install_r1_windows.bat）。脚本在 hm-dl.dex 回调后立即断开 ADB，全程走纯 HTTP 传输与机内独立安装；严禁对 R1 跑前台 adb install -r。
3. 确认命令 exit 0 且本机 adb devices 无残留连接；核验 <R1_IP>:8930/api/v0/status 显示 profile 为 phicomm-r1、网关已连 127.0.0.1:8932 且设备 id 为 r1-study。
4. 引导我在 <R1_IP>:8930 配置 ASR/LLM/TTS，并说明后续升级直接在控制台走 Web-OTA 无需再连 ADB。绝不关闭回环网关锁或提交真实令牌。
```

</details>

### 3.3 闲置安卓手机 / 平板 / 86 墙面屏（免 NAS 全合一）

companion/android-core 伴侣核心（libhmcore.so）与网关 APK 装在同一台设备：hm-core 跑 127.0.0.1:8932、控制台 :8930，零 NAS、零 Docker、不 Root。

- 一台闲置安卓设备（Android 5–16，不 Root，arm64 或 armv7）。
- 一台可构建伴侣 APK 的电脑（Rust + Android SDK/NDK），伴侣核心 APK 无公开预编译产物，需按话术第 2 步从源码构建。

```bash
# 网关 APK：从 GitHub Release v2.6.1 下载后核验 SHA-256
shasum -a 256 -c --ignore-missing SHA256SUMS.txt

# 伴侣核心 APK：从 home-mate 仓源码构建（本地自用签名；如需 --release 需先导出签名环境变量）
git clone https://github.com/yes999zc/home-mate && cd home-mate
./tools/build_android_core_apk.sh --abi universal
# 产物：build/android-core/apk/HomeMate-Core-v*-android-universal.apk + SHA256SUMS.txt
```

<details>
<summary><strong>展开：让 AI 编程助手部署（闲置安卓手机 / 平板 / 86 墙面屏（免 NAS 全合一））</strong></summary>

```text
请帮我把我的闲置安卓设备（Android 5–16，不 Root）改造成 Home Mate 免 NAS 全合一节点：
1. 从 yes999zc/home-mate-gateway-android Release v2.6.1 下载网关 APK（arm64 设备选 HomeMate-Gateway-v2.6.1-full-arm64.apk，32 位或不确定选 universal.apk）并核对 SHA256SUMS.txt。
2. 伴侣核心 APK（内含 libhmcore.so 的 HomeMate-Core-*-android-*.apk）：git clone https://github.com/yes999zc/home-mate 后执行 ./tools/build_android_core_apk.sh --abi universal 构建本地测试签名包（如需 --release 生产签名，需先配置 HM_ANDROID_KEYSTORE / HM_ANDROID_KEY_ALIAS / HM_ANDROID_KEYSTORE_PASS / HM_ANDROID_KEY_PASS，且拒绝 debug 证书）。
3. 两个 APK 都安装到设备（允许未知来源安装）；伴侣核心自动识别 generic-android 配置档（HM_PROFILE），hm-core 监听 127.0.0.1:8932、控制台 :8930，默认回环锁定。
4. 打开网关 App，核心地址填 127.0.0.1:8932；浏览器打开 http://<设备IP>:8930 配置 LLM / ASR / TTS 与唤醒词。
5. 验证 /api/v0/status 健康、实测唤醒词命中。绝不把真实令牌 / IP / 签名密钥提交进 Git。
```

</details>

### 3.4 小米小爱音箱 Pro（LX06）

不触碰原厂只读分区；256 MB 批次本机双唤醒独立运行，128 MB 批次走实验性 --thin 瘦网关对接 NAS Docker Core。

- 黑色圆柱款 LX06，已通过 idootop/open-xiaoai 开启 22 端口 Root SSH。
- 先检查 MemTotal：>= 180,000 kB 走 256 MB 本机双唤醒；< 180,000 kB（128 MB）仅建议配合 NAS 尝鲜 --thin。

```bash
# 256 MB 本机双唤醒（自动打包并安装）
./tools/pack_lx06_bundle.sh
./deploy/lx06/install-lx06.sh --device-ip <LX06_IP> --kws-url <HOST_URL>/hm-kws-lx06.tar.xz

# 128 MB 瘦网关对接 NAS Core（实验性）
./tools/pack_lx06_bundle.sh --thin
./deploy/lx06/install-lx06.sh --thin --device-ip <LX06_IP> --core-addr <NAS_IP>:8932
```

<details>
<summary><strong>展开：让 AI 编程助手部署（小米小爱音箱 Pro（LX06））</strong></summary>

```text
请帮我将 Home Mate · 小瑞部署到我的小米小爱音箱 Pro（LX06，设备 IP <LX06_IP>，局域网 NAS IP <NAS_IP>）：
1. 严禁修改原厂只读 SquashFS 分区，仅使用方案 A（/data/hm 与 /data/init.sh）。
2. 克隆 yes999zc/home-mate-gateway-linux（若需编译或 NAS 部署则平级克隆 yes999zc/home-mate）。
3. 检查 /proc/meminfo 的 MemTotal 与 /data 剩余空间：
   - 若 MemTotal >= 180000 kB（256 MB）：打包 ./tools/pack_lx06_bundle.sh 并运行 ./deploy/lx06/install-lx06.sh --device-ip <LX06_IP> --kws-url http://<电脑IP>:18089/hm-kws-lx06.tar.xz，验证 hm-core / hm-gateway / hm-kws 均在线且 :8930 返回 200。
   - 若 MemTotal < 180000 kB（128 MB 实验性）：优先在 NAS 部署全量 Docker Core，音箱端以 ./tools/pack_lx06_bundle.sh --thin 打包瘦网关，再用 ./deploy/lx06/install-lx06.sh --thin --device-ip <LX06_IP> --core-addr <NAS_IP>:8932（可选 --core-token）直连 NAS，确认 hm-gateway 与 hm-kws 在线并成功注册到 NAS 控制台。
```

</details>

### 3.5 小米小爱音箱 Pro（LX06）· 无 NAS

256 MB 批次本机双唤醒满血运行；128 MB 批次只能走实验性 --standalone-asr（约 51 MiB 空闲内存，易卡顿，仅建议尝鲜）。

- 黑色圆柱款 LX06，已通过 idootop/open-xiaoai 开启 22 端口 Root SSH。
- 先检查 MemTotal：>= 180,000 kB（256 MB）体验最佳；< 180,000 kB（128 MB）无 NAS 时仅剩 --standalone-asr 试验模式。

```bash
# 256 MB 本机双唤醒（无 NAS 同样适用）
./tools/pack_lx06_bundle.sh
./deploy/lx06/install-lx06.sh --device-ip <LX06_IP> --kws-url <HOST_URL>/hm-kws-lx06.tar.xz

# 128 MB 无 NAS 试验模式（先打包再安装）
./tools/pack_lx06_bundle.sh
./deploy/lx06/install-lx06.sh --standalone-asr --device-ip <LX06_IP>
```

<details>
<summary><strong>展开：让 AI 编程助手部署（小米小爱音箱 Pro（LX06）· 无 NAS）</strong></summary>

```text
请帮我将 Home Mate · 小瑞部署到我的小米小爱音箱 Pro（LX06，设备 IP <LX06_IP>，家里无常开 NAS）：
1. 严禁修改原厂只读 SquashFS 分区，仅使用方案 A（/data/hm 与 /data/init.sh）。
2. 克隆 yes999zc/home-mate-gateway-linux。
3. 检查 /proc/meminfo 的 MemTotal 与 /data 剩余空间：
   - 若 MemTotal >= 180000 kB（256 MB）：打包 ./tools/pack_lx06_bundle.sh 并运行 ./deploy/lx06/install-lx06.sh --device-ip <LX06_IP> --kws-url http://<电脑IP>:18089/hm-kws-lx06.tar.xz，验证 hm-core / hm-gateway / hm-kws 均在线且 :8930 返回 200。
   - 若 MemTotal < 180000 kB（128 MB 实验性）：先打包 ./tools/pack_lx06_bundle.sh，再走 ./deploy/lx06/install-lx06.sh --standalone-asr --device-ip <LX06_IP> 单机纯 ASR 模式（约 51 MiB 空闲内存，负载高、易卡顿，仅尝鲜；确认 /tmp 占用 < 45% 且 HM_VOICE_EVENTS=0）。如需完整体验请先准备一台 NAS 或改用其它设备方案。
4. 装完用唤醒词实测（256 MB 双唤醒 / 128 MB 纯 ASR 唤醒），绝不把真实令牌/IP 提交进 Git。
```

</details>

### 3.6 Amazon Echo Dot 2（第二代）

firebreak 解锁 + emOS 底座，全量 hm-core + 7 麦硬件参考 AEC + STFT-ERB 全双工 S2S，100% 音箱本机独立运行。

- Echo Dot 2（型号 RS03QR / AEOBC）与 Micro-USB 数据线。
- 未解锁设备切勿先连 Alexa 升级，先用 yes999zc/firebreak 完成 Bootrom 解锁并妥善保存原厂 p10 备份。

```bash
# 1. 解锁（仅原厂未解锁机器）
uvx firebreak@latest

# 2. 构建并预演部署到 emOS
./tools/build_core.sh
./tools/hm-provision.sh --device-id dot2-living \
  --seed <SEED_TAR_GZ> --release <RELEASE_TAR> \
  --serial /dev/cu.usbmodem* --ip <DOT2_IP> --dry-run
```

<details>
<summary><strong>展开：让 AI 编程助手部署（Amazon Echo Dot 2（第二代））</strong></summary>

```text
请帮我将 Home Mate 部署到我的亚马逊 Echo Dot 2（型号 RS03QR / AEOBC，目标节点 dot2-living）：
1. 前置检查（严禁未经确认自动刷写 p10）：未解锁则引导用 yes999zc/firebreak 解锁并留存原厂 p10；未刷 emOS 则按 wilbowes/EchoMuse 向导刷入 emOS 并联网。
2. 平级克隆 yes999zc/home-mate 与 yes999zc/home-mate-gateway-linux。
3. 在 Git 之外生成 Ed25519 签名密钥，构建全量 hm-core、hm-gateway（board-dot2）与 hm-release。
4. 先执行 ./tools/hm-provision.sh --device-id dot2-living --seed <SEED_TAR_GZ> --release <RELEASE_TAR> --serial /dev/cu.usbmodem* --dry-run 预演，确认无误后正式激活 A/B 槽位，验证 :8930 健康、多机仲裁基线与 STFT-ERB 全双工通道。
```

</details>

### 3.7 ESP32-S3 桌面智能屏与无屏终端

一仓三板（CHD 3.5 寸纸墨屏 / CubeBox 1.54 寸 / 无屏板），硬件参考 AEC 全双工 S2S + DisplayImage 投屏，对接局域网 Core。

- 局域网已部署全量 Docker Core v0.6.1+（开启 HM_GATEWAY_ALLOW_LAN=1，开放 :8932 与 UDP :8933；无 NAS 时也可用一台开启「允许局域网网关」的独立安卓 Core 节点）。
- USB-C 数据线连接 ESP32-S3 开发板；烧录时严禁擦除 0x9000 NVS 与 0x800000 资源分区。

```bash
# 下载对应板型预编译包后烧录（保留 NVS 与 assets）
esptool.py --chip esp32s3 -p /dev/cu.usbmodem* write_flash @flash_args
```

<details>
<summary><strong>展开：让 AI 编程助手部署（ESP32-S3 桌面智能屏与无屏终端）</strong></summary>

```text
请帮我将 ESP32-S3 设备（CHD 3.5 寸纸墨屏 / CubeBox 1.54 寸 / 无屏板）刷入 yes999zc/home-mate-gateway-esp32（v0.1.1）并接入局域网 <NAS_IP> 的 Home Mate Core v0.6.1：
1. 检查 <NAS_IP>:8930/api/v0/status 确认运行 hm-core v0.6.1+ 且开启 HM_GATEWAY_ALLOW_LAN=1。
2. 从 Release v0.1.1 下载对应板型预编译固件并校验 SHA256SUMS.txt（或用 ESP-IDF 6.1 本地编译）。
3. 用 esptool.py --chip esp32s3 -p <串口> write_flash @flash_args 烧录（严禁擦除 0x9000 NVS 或 0x800000 资源分区），核验开机直连 :8932 并测试 DisplayImage 投屏。
```

</details>

### 3.8 安卓手机 / 平板 / 86 墙面屏（接入 NAS Core）

安装 v2.6.1 签名 APK，UDP :8933 一键发现局域网 Core，内置离线 KWS、网关 Silero VAD 与小瑞像素桌宠。

- 局域网已运行全量 Docker Core v0.6.1+（开启 HM_GATEWAY_ALLOW_LAN=1）。
- 64 位手机/平板选 full-arm64；32 位 86 墙面屏/老平板选 universal；仅遥控选 slim。

```bash
# 从 GitHub Release v2.6.1 下载对应 APK 后核验 SHA-256
shasum -a 256 -c --ignore-missing SHA256SUMS.txt
```

<details>
<summary><strong>展开：让 AI 编程助手部署（安卓手机 / 平板 / 86 墙面屏（接入 NAS Core））</strong></summary>

```text
请帮我把 Home Mate Android 通用端 v2.6.1（yes999zc/home-mate-gateway-android）连接到我局域网 <NAS_IP> 的 Home Mate Core：
1. 检查 <NAS_IP>:8930/api/v0/status 确认 Core 在线、已开启 HM_GATEWAY_ALLOW_LAN=1 且 UDP :8933 发现可用。
2. 按我的设备选好 Release v2.6.1 APK（64 位选 full-arm64，32 位 86 屏/老设备选 universal，仅遥控选 slim）并核验 SHA256SUMS.txt。
3. 指导我在 App 中填入家庭配对令牌（或按需开启 lan_gateway_exempt），核对 /api/v0/mode 中设备在线且使用独立 0.22 / 3.00 KWS 基线。
```

</details>

### 3.9 首次控制台配置：LLM / ASR / TTS / S2S 全双工与唤醒词速查

音箱或 NAS Core 启动后，访问 `http://<Core_IP>:8930` 进入 **「服务 / Services」** 页面配齐 LLM / ASR / TTS 三项服务（尤其是 **128 MB LX06 `--thin` / `--standalone-asr`** 模式不跑本地 `hm-kws`，唤醒完全依赖 **VAD → ASR 识别文字 → 匹配唤醒词**，必须先配通 ASR 才能唤醒）；第四张可选卡片用于配置 **S2S 实时语音模型**，解锁按需全双工语音对话：

| 服务卡片 | 允许填写的 `provider` 值 | `base_url` 填写规则（避免 `http 404`） | 可直接照抄示例 |
| :--- | :--- | :--- | :--- |
| **语音识别（ASR）** | **`openai-asr`**（支持任意 OpenAI 兼容 `/v1/audio/transcriptions` 接口）或 `mock` | **必须以 `/v1` 结尾**——后端自动拼接 `/audio/transcriptions`（切勿漏 `/v1`，也不要重复粘 `/audio/transcriptions`） | `provider`：`openai-asr`<br/>`base_url`：`https://api.siliconflow.cn/v1`（硅基流动国内直连；或 OpenAI `https://api.openai.com/v1` / Groq / 本地 oMLX `http://<IP>:<端口>/v1`）<br/>`model`：`FunAudioLLM/SenseVoiceSmall`（或 `whisper-1`） |
| **语音合成（TTS）** | **`volc`**（火山引擎 / 豆包 `seed-tts-2.0`，中文推荐）<br/>**`omni`**（任意 OpenAI 兼容 `/v1/audio/speech` 且支持返回 WAV 的接口，兼容别名 `openai_compat`）<br/>或 `mock` | - 选 `volc`：`base_url` 与 `model` **可留空**（自动用官方 `seed-tts-2.0` 地址）<br/>- 选 `omni`：**必须以 `/v1` 结尾**（后端自动拼 `/audio/speech`） | **火山豆包**：`provider`：`volc`，`base_url`/`model` 留空，`voice`：`zh_female_xiaohe_uranus_bigtts`，`API 密钥` 填火山 `X-Api-Key`<br/>**OpenAI 兼容**：`provider`：`omni`，`base_url`：`https://api.siliconflow.cn/v1`（或 `https://api.openai.com/v1`），`model`：`FunAudioLLM/CosyVoice2-0.5B`（或 `tts-1`），`voice`：`FunAudioLLM/CosyVoice2-0.5B:alex`（或 `alloy`） |
| **对话模型（LLM）** | 任意 OpenAI 兼容标识（如 `deepseek` / `openai` / `siliconflow` / `ollama`） | 填写接口根地址（通常以 `/v1` 结尾），不要重复填写 `/chat/completions` | `provider`：`deepseek`，`base_url`：`https://api.deepseek.com/v1`，`model`：`deepseek-chat` |
| **全双工实时语音对话（`S2S`，可选）** | **火山豆包实时语音 3.0（`1.2.6.1`）**或任意 **OpenAI Realtime 兼容**实时接口 | 按 S2S 卡片字段填写（按需填 `provider` / `base_url` / `model` / `api_key`）：火山豆包实时语音可直接用官方实时接口默认地址；OpenAI Realtime 兼容服务填写自己的 `base_url` + `api_key` | 说 **「开启聊天模式」/「开启全双工」** 进入（或在 Web 控制台 / Android App 切换双工）；用 `system.duplex_reading` 查看实时状态，说 **「退下吧」** 退回——日常语音保持 **默认半双工** |

> **默认唤醒词与验证步骤**：
> 1. 在每张已配置卡片填写完毕后依次点 **「保存」→「测试连接」**，确认出现绿色 `✓`。
> 2. 进入左侧 **「交互 / Interaction」** 页面查看或自定义唤醒词（全新默认唤醒词为 **`你好小瑞`**，可改为 `你好高达` 等）。
> 3. 在 **「状态 / Status」** 或 **「设备 / Devices」** 页确认音箱网关在线，对着音箱说出唤醒词即可开始对话！

---

## 4. 核心功能

- **边缘纯 Rust 语音管线与多网关彻底隔离**：每台设备独立上下文与「退下」归档、分硬件家族独立 KWS 灵敏度（绝不互相覆盖）、一语直达 `wake_dur_ms` 精准切片、关键词分类（唤醒 / 快捷指令 / 退场）与播放自闻否决、仅媒体闪避，以及多房间唤醒仲裁。
- **默认半双工 + 按需全双工 S2S**：日常指令走低延迟、高确定性的半双工链路；语音说「开启全双工」即可无缝切换至实时全双工对话（配合支持硬件的硬件参考 AEC / STFT-ERB 回声抑制）。
- **家庭主脑 Agent 与闭环控家**：内置 Home Assistant 写后回读控家闭环；复杂长任务与全屋节点巡检（`skills/home-mate-fleet`）经 `brain.delegate / status / steer / cancel` 异步委派给家庭主脑 Agent（Hermes / OpenAI 兼容网关），完成后回播至发起房间。
- **Web 控制台、每设备音频 EQ 与可视化终端**：内置 Vue 3 控制台（`:8930`）、诚实的每设备音频 EQ 与配置历史、ESP32-S3 `DisplayImage` 投屏，以及 Android 端**小瑞 48×48 像素桌面精灵**（语音舞台、OLED 息屏伴睡与边缘悬浮探头）。
- **本地安全边界与签名 OTA**：家庭管理员 Bearer Token 鉴权、单机安卓/R1 默认回环网关锁、按需开启局域网免密豁免（`lan_gateway_exempt`）、Linux 音箱 Ed25519 签名 A/B OTA，以及斐讯 R1 零 ADB 的 Web-OTA。

<p align="center">
  <img src="docs/assets/xiaorui-showcase.png" alt="小瑞 48x48 像素桌面精灵（8 种表情动作态）" width="82%" />
  <br />
  <em><strong>「小瑞」48×48 像素桌面精灵</strong>（支持语音主舞台、OLED 息屏伴睡与桌面悬浮边缘探头）。</em>
</p>

---

## 5. 致谢

感谢所有让 Home Mate 成为可能的开源项目与硬件社区（完整许可见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)）：

- **音箱与网关管线**：[idootop/open-xiaoai](https://github.com/idootop/open-xiaoai) & [@coderzc/open-xiaoai](https://github.com/coderzc/open-xiaoai)（MIT）、[k2-fsa/sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx)（Apache-2.0）、[Microsoft ONNX Runtime](https://onnxruntime.ai/)（MIT）、[snakers4/silero-vad](https://github.com/snakers4/silero-vad)（MIT）、[xiph/speexdsp](https://github.com/xiph/speexdsp)（BSD-3-Clause）、[pdeljanov/Symphonia](https://github.com/pdeljanov/Symphonia)（MPL-2.0）、Tokio、Axum、Rusqlite、RustCrypto、Vue 3 与 Lucide。
- **社区贡献致谢**：特别感谢 **[@jiantongzh](https://github.com/jiantongzh)** 实机验证 128 MB 批次 LX06 并贡献瘦网关方案思路。
- **架构渊源与参考**：[yes999zc/rui（小瑞）](https://github.com/yes999zc/rui)、[wilbowes/EchoMuse](https://github.com/wilbowes/EchoMuse)、[Rhasspy](https://github.com/rhasspy/rhasspy) / [Wyoming](https://github.com/rhasspy/wyoming)、[Home Assistant](https://github.com/home-assistant/core) 与 [Navidrome](https://github.com/navidrome/navidrome)。

---

## 6. 开源协议与联系方式

- **开源协议**：遵循 **[GNU AGPL v3.0（`AGPL-3.0-only`）](LICENSE)** 开源；北向 v2 网关通信协议规范（`crates/hm-core/src/gateway/`）额外遵循 **[Apache-2.0](LICENSE-PROTOCOL-APACHE-2.0)**（详见 [`LICENSING.md`](LICENSING.md)）。
- **官方网站**：**[https://harness.fan](https://harness.fan)**
- **联系作者（自研定制音箱合作 / 商业 OEM 授权）**：**`zhangcong1985@gmail.com`** / **`yes999zc@163.com`**
