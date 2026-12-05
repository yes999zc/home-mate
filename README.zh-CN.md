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
  <img src="https://img.shields.io/badge/核心-纯_Rust_%2B_Vue_3_(v0.6.0)-175536?style=flat-square" alt="纯 Rust + Vue 3 v0.6.0" />
  <img src="https://img.shields.io/badge/网关生态-Linux_(Dot2%2FLX06)_%7C_ESP32--S3_(3.5寸%2FCube%2F无屏)_%7C_Android_(桌宠%2F86屏%2F带屏音箱)-364239?style=flat-square" alt="全形态四仓网关生态" />
</p>

---

## 这是什么？从「小瑞 · rui」到三层主权家庭语音生态

**Home Mate（中文名：小瑞）** 是开源项目 [小瑞 · rui](https://github.com/yes999zc/rui) 的下一代纯 Rust 全面演进版，现已升级为 **「边缘主权大脑 + 多形态网关彻底隔离 + 家庭主脑 Agent」** 三层架构：

1. **边缘大脑（`hm-core`）：可 100% 跑在音箱本体，也可作为 NAS 全屋中枢**
   - 告别第一代 `rui` 必须依赖常开外部 Python 服务器的限制：在 **Echo Dot 2** 与 **256 MB 小米小爱 Pro（`LX06`）** 上，`hm-core`、Vue 3 控制台（`:8930`）、`hm-gateway` 与离线热词/VAD 引擎（`hm-kws`）**100% 运行在音箱本体**，插电即独立工作。
   - 同一套 `hm-core` 也原生提供 **NAS / 服务器全量 Docker 镜像**（`linux/amd64` + `linux/arm64`，含内置 Silero VAD），统一接入 **128 MB 小内存版 LX06 瘦网关**、**ESP32-S3 桌面带屏/无屏语音终端**与 **全屋安卓终端（带屏音箱、86 墙面屏、斐讯 R1、平板与废旧手机）**；同时提供独立安卓核心伴侣包 **`companion/android-core/`**（详见 [`docs/android-standalone-core.zh-CN.md`](docs/android-standalone-core.zh-CN.md)），让斐讯 R1 或旧安卓设备免 NAS 单机独立运行。
2. **主脑 / 家庭 Agent 编排（Master Brain）**
   - 边缘音箱负责毫秒级唤醒、日常快答、音乐/故事/提醒与 Home Assistant 写后回读控家；
   - 复杂长任务、深度多工具检索、家庭汇报与全屋节点巡检（内置 `skills/home-mate-fleet`）通过 `brain.delegate / status / steer / cancel` **异步委派给家庭主脑 Agent**（兼容 Hermes / OpenAI-Compatible Agent 网关）后台执行，绝不阻塞日常语音对话，完成后自动回播到发起房间。
3. **边缘脑 + 多 Gateway 彻底隔离（Northbound Protocol v2）**
   - 单台 `hm-core` 可同时稳定承载多台异构网关接入（Echo Dot 2、LX06 256 MB / 128 MB、ESP32-S3 终端及多台 Android 设备）：
     - **每设备会话与音频完全隔离**：独立上下文、「退下」自动归档历史、统一一键清空当前与归档记录（`DELETE /api/v0/devices/{id}/conversation`）、独立播控与打断路由；
     - **分硬件家族独立 KWS 灵敏度**：Dot2（`0.32 / 2.50`）、LX06（`0.20 / 2.50`）、Android（`0.22 / 3.00`）按硬件类型自动隔离，并原生接纳 **ESP32-S3 WakeNet9** 唤醒词与 ASR 切片，绝不互相覆盖污染，单设备手动调优优先；
     - **更自然的低延迟交互**：一语直达 `wake_dur_ms` 精准切片、唤醒应答尾音桥接、本地退出词毫秒级打断；安全边界支持家庭 Bearer Token 与局域网私网免密豁免（`lan_gateway_exempt`）。
     - **`v0.6.0` 四仓生态更新：关键词类别与自闻证据、诚实的每设备音频 EQ、媒体期唤醒切片、Sidecar VAD 块对齐、斐讯 R1 语音前端与全新独立伴侣核心**：
       - **关键词类别与自闻证据（`hm-core v0.6.0`）**：`Keyword` 帧携带关键词类别（wake / shortcut / retreat），KWS 部署表携带意图；播放中的自闻唤醒按录证否决；每次唤醒后强制推送 `assistant_state`；`/mode` 暴露实际生效的 `kws_gain`。
       - **诚实的每设备音频 EQ（`hm-core v0.6.0`，契约 v0.35）**：EQ 曲线从「每核心一份」变为「每设备一份」，设备声明默认随开机下发，所有变更记入 `config_history`；无 EQ 能力设备保存返回 `saved_not_applied` + `reason: "no_eq_capable_device"`——控制台不再虚报 `applied`。
       - **媒体期唤醒切片与 `wake_unheard`（`hm-core v0.6.0`）**：可选的每设备切片（默认关）让播放音乐期间的唤醒保持音乐继续（网关侧闪避）、以房间灯光作为应答并静默收口；`wake_unheard` 对静默关闭的关键词窗口播一次本地短提示音（默认开）。故事自动连播持久化进度，接管暂停窗口干净关闭后自动续播（显式暂停 / 「退下」永不自动续播）。
       - **Linux 网关 `v0.3.0`**：Sidecar VAD 块对齐（每 80 ms 块携带唯一因果 `vad_speech` 判定，语音起止不再随侧车时序错位）+ 仅媒体闪避增益（`media_duck_db`：语音逐位不变，只压低媒体路径）+ LX06 环形 360° 唤醒修复（软限幅 `--kws-gain`，LX06 为 `2.5`，Dot2 保持 `1.0` 逐位直通）。
       - **Android 网关 `v2.6.0`**：按类关键词处理（直达指令词不再打开唤醒窗口）、退场自闻守卫、块对齐网关 Silero VAD（`gateway_vad` 能力）、诚实的核心 `audio_eq` 落地回执，以及斐讯 R1 的稳定预配设备 id（`provision_r1.py --device-id`）。
       - **全新独立伴侣核心（`companion/android-core/`，AGPL-3.0-only）**：一个伴侣 APK（`libhmcore.so` + 控制台静态资源）让免 Root 的**斐讯 R1 音箱、闲置安卓手机、平板或 4 寸 86 墙面屏**变成自包含的全合一 Home Mate 节点——`hm-core` 与 Android 网关走回环 `:8932`、控制台 `:8930`，**零 NAS、零 Docker**（见**轨道 F**与[`docs/android-standalone-core.zh-CN.md`](docs/android-standalone-core.zh-CN.md)）。

> [!IMPORTANT]
> **硬件研究用途声明与自研定制音箱计划**
> 1. **存量音箱仅作技术研究使用**：本项目对**小米小爱音箱 Pro（`LX06`）**与**亚马逊 Echo Dot 2（`RS03QR`）**两款商业音箱的适配代码与部署脚本，**仅作为端侧纯 Rust 语音架构研究、多房间声学仲裁验证与个人非商业实验用途**。相关品牌与型号商标均归原厂商所有，本项目与小米、亚马逊无任何关联，**亦不售卖任何改装版第三方品牌音箱**。
> 2. **正在开发原生定制音箱**：我们正在自主研发**专为 Home Mate · 小瑞 打造的原生定制智能音箱硬件**（开放式远场多麦克风阵列、定制高保真声学腔体、出厂原生搭载主权 Rust 语音系统，无需任何第三方解锁前置步骤），敬请期待。

---

## 机型支持列表：统一四仓开源生态矩阵（Core + Linux + 新增 ESP32-S3 + Android）

<p align="center">
  <img src="docs/assets/architecture-v3-light.png" alt="Home Mate · 小瑞 边缘脑 + 多网关隔离 + 家庭主脑架构图" width="100%" />
</p>

我们现已全面升级并公开 **Home Mate 四仓完整生态**：

| 仓库 | 最新版本 | 定位与核心能力 | 开源协议 |
| :--- | :--- | :--- | :--- |
| **[yes999zc/home-mate](https://github.com/yes999zc/home-mate)** *（本仓）* | [`v0.6.0`](https://github.com/yes999zc/home-mate/releases/tag/v0.6.0) | **边缘大脑与控制台**：`hm-core`（NAS 全量版 & 音箱 `--slim` 精简版）、关键词类别与自闻证据、诚实的每设备音频 EQ（契约 v0.35）、媒体期唤醒切片与 `wake_unheard` 提示音、`DisplayImage` 投屏接口与控制台推送卡片、ESP32 WakeNet9 唤醒词接入、家庭主脑 Agent 委派、多网关隔离、独立 `companion/android-core/` 伴侣 APK、`hm-release` Ed25519 签名 OTA、Vue 3 控制台（`web/`）与北向 v2 协议契约 | `AGPL-3.0`（北向 v2 协议规范 `Apache-2.0`） |
| **[yes999zc/home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux)** *（统一 Linux 网关仓）* | [`v0.3.0`](https://github.com/yes999zc/home-mate-gateway-linux/releases/tag/v0.3.0) | **统一 Linux 智能音箱网关**：一套特征门控 Rust 代码支持 **Echo Dot 2（`board-dot2`）** 与 **小米 LX06（`board-lx06`，256 MB 本机双唤醒 / 128 MB 瘦网关）**，内置 Issue #13 播歌唤醒/退场根因修复、STFT-ERB RES 全双工 S2S、Sidecar VAD 块对齐、仅媒体闪避（`media_duck_db`）与 LX06 环形 360° 唤醒修复（`--kws-gain`） | `AGPL-3.0` |
| **[yes999zc/home-mate-gateway-esp32](https://github.com/yes999zc/home-mate-gateway-esp32)** *（新增 ESP32-S3 网关仓）* | [`v0.1.1`](https://github.com/yes999zc/home-mate-gateway-esp32/releases/tag/v0.1.1) | **全新 ESP-IDF 6.1 一仓三板网关**：原生支持 **CHD 3.5 寸纸墨桌面终端**（全双工 S2S + ES7210 硬件参考 AEC + 0°/180° 自动旋转 + `DisplayImage` 投屏）、**Xingzhi Cube 1.54 寸伙伴屏**（240×240 + `DisplayImage`）与 **无屏通用 ESP32-S3**（零 LVGL），UDP `:8933` 自动发现直连 `hm-core v0.6.0+` | `AGPL-3.0`（北向 v2 编解码 `Apache-2.0`） |
| **[yes999zc/home-mate-gateway-android](https://github.com/yes999zc/home-mate-gateway-android)** *（Android 通用网关仓）* | [`v2.6.0`](https://github.com/yes999zc/home-mate-gateway-android/releases/tag/v2.6.0) | **一个自适应零依赖 APK**（Android 5–16），适配带屏音箱、4 寸 86 墙面屏、平板与废旧手机，支持离线唤醒、全双工 S2S 回声门控、GitHub Releases 自动更新与**小瑞像素桌宠**（星云球 ↔ 像素小瑞、息屏待机与边缘悬浮探头），原生支持**斐讯 R1（`device/r1/` 自适应模块）**；`v2.6.0` 语音前端新增：按类关键词处理、退场自闻守卫、Silero VAD（`gateway_vad` 能力）、硬件 AEC 测量工具、诚实的核心 `audio_eq` 落地回执，以及斐讯 R1 的稳定预配设备 id（`provision_r1.py --device-id`）。 | `AGPL-3.0` |

<p align="center">
  <img src="docs/assets/xiaorui-showcase.png" alt="小瑞 48x48 像素桌面精灵 — Android v2.5.0（8 种表情动作态）" width="82%" />
  <br />
  <em><strong>「小瑞」48×48 像素桌面精灵</strong> 现已随 <a href="https://github.com/yes999zc/home-mate-gateway-android/releases/tag/v2.5.0">Android 通用网关 v2.5.0</a> 正式发布（支持语音主舞台、OLED 息屏伴睡与桌面悬浮边缘探头）。</em>
</p>

> **旧仓迁移提示**：原独立维护的 `home-mate-gateway-dot2` 与 `home-mate-gateway-lx06` 现已合并至统一的 **[yes999zc/home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux)**，后续所有 Linux 音箱新特性与修复均在统一仓发布。

所有受支持的设备形态——**亚马逊 Echo Dot 2**、**小米 LX06（256 MB / 128 MB）**、**ESP32-S3（CHD 3.5 寸 / CubeBox 1.54 寸 / 无屏）**、**安卓（带屏音箱 / 86 墙面屏 / 平板 / 手机）**、**斐讯 R1（单机独立全合一）**与**闲置手机 / 平板独立节点**——都有专属安装轨道；下一节的**速查表**同时就是完整的分设备支持清单。

---

## 按设备快速上手

- **NAS / 服务器全量中枢**：见下方 [NAS / 服务器全量 Docker 部署](#nas--服务器全量-docker-部署esp32-s3128-mb-lx06-与全屋安卓终端中枢)。
- **斐讯 R1 / 闲置安卓（零 NAS 单机独立）**：见下方 [轨道 F](#轨道-f斐讯-r1--安卓单机独立伴侣核心companionandroid-core--零-nas-全合一节点)。
- **小米 LX06 与 Amazon Echo Dot 2**：见 `home-mate-gateway-linux` 仓库 README。
- **安卓手机 / 平板 / 86 墙面屏**：见 `home-mate-gateway-android` 仓库 README。
- **ESP32-S3 桌面屏 / 无屏板**：见 `home-mate-gateway-esp32` 仓库 README。

---

## NAS / 服务器全量 Docker 部署（ESP32-S3、128 MB LX06 与全屋安卓终端中枢）

支持群晖、飞牛 fnOS、绿联、Unraid、树莓派与 Linux/macOS 服务器（`linux/amd64` + `linux/arm64` 多架构镜像），**`v0.6.0` 镜像开箱内置 Silero VAD v4 神经端点检测、`DisplayImage` 控制台推送卡片与诚实的每设备音频 EQ**，务必部署标准全量版（切勿在 NAS 使用 LX06 专用 `--slim`）：

```bash
# Linux NAS / 服务器请先赋予 ./data 容器 UID 1000:1001 权限，并使用 --network host
# 确保局域网 UDP :8933 一键发现与真实内网来源 IP 透传正常工作：
mkdir -p ./data && sudo chown -R 1000:1001 ./data
docker run -d \
  --name home-mate-core \
  --restart unless-stopped \
  --network host \
  -e TZ=Asia/Shanghai \
  -e HM_GATEWAY_ALLOW_LAN=1 \
  -v "$(pwd)/data:/data" \
  ghcr.io/yes999zc/home-mate:latest
```
*（macOS Docker Desktop 用户可将 `--network host` 替换为 `-p 8930:8930 -p 8932:8932 -p 8933:8933/udp`；也可直接下载 Release 附件 `docker-compose.yml` 执行 `docker compose up -d`，默认直拉 GHCR 镜像零编译。首次启动后请立即访问 `http://<NAS_IP>:8930` 配对家庭管理员令牌。）*

#### 让 AI 编程助手一键部署 NAS 全量 Core 与家庭主脑
```text
请帮我在局域网 NAS/服务器（192.168.1.10）上部署 https://github.com/yes999zc/home-mate 的标准全量版 Docker `hm-core`：
1. 使用标准全量镜像（切勿使用 `--slim`），开启 `HM_GATEWAY_ALLOW_LAN=1`，持久化挂载 `./data:/data`，并开放 8930/tcp（Web 控制台）、8932/tcp（北向 v2 多网关接入）与 8933/udp（局域网一键发现）。
2. 验证 `http://192.168.1.10:8930/` 返回 200 且 `/api/v0/status` 健康。
3. 立即调用 `/api/v0/auth/provision` 生成家庭管理员令牌并保存到本机 `~/.home-mate/nas.token`（chmod 600），再引导我配置 LLM/ASR/TTS、可选家庭主脑（`master_brain`）及是否启用局域网可信设备免密豁免（`lan_gateway_exempt`）。
4. 安全规则：绝不把 Core 暴露到公网，绝不把真实令牌或 IP 提交到 Git，绝不跨音箱复用声学标定参数。
```

---

---

## 轨道 F：斐讯 R1 / 安卓单机独立伴侣核心（`companion/android-core/`） —— 零 NAS 全合一节点

不需要 NAS、不需要 Docker、也不需要解锁任何音箱：**单机独立伴侣核心** APK 把一份 Android NDK 精简编译的 `hm-core`（`libhmcore.so`）与 Web 控制台静态资源打包进一个伴侣 APK，让免 Root 的**斐讯 R1 智能音箱、闲置安卓手机、平板或 4 寸 86 墙面屏**变成自包含的全合一 Home Mate 节点——`hm-core` 与 Android 网关经回环 `127.0.0.1:8932` 互联，控制台监听 `:8930`（详见[`docs/android-standalone-core.zh-CN.md`](docs/android-standalone-core.zh-CN.md) / [English](docs/android-standalone-core.md)）：

1. **挑选伴侣 APK**（在本仓通过 `./tools/build_android_core_apk.sh` 构建）：
   - **`universal`（armeabi-v7a + arm64-v8a）**：双 ABI 通用构建，任意闲置安卓设备通用。
   - **`armeabi-v7a`**：为 32 位斐讯 R1（RK3229，512 MB 内存）定制的紧凑构建；内置 `phicomm-r1.env` 档案自动生效真实低内存调优（SQLite 小缓存/禁 mmap、2 个 Tokio 工作线程），经 `HM_PROFILE` 自动探测并在 `/api/v0/status` 暴露。
2. **1 秒 ADB + 纯 HTTP `BootInstaller` 一键装机（推荐）**：直接双击 **[yes999zc/home-mate-gateway-android](https://github.com/yes999zc/home-mate-gateway-android)** 的 `tools/install_r1_macos.command`（macOS）/ `tools/install_r1_windows.bat`（Windows）向导，或运行 `tools/provision_r1.py`：
   - **仅 1 秒 ADB，告别大包 `adb push` 卡死**：推送约 25 KB 的微型引导器 `hm-dl.dex`，收到 HTTP `phase=hello` 回调后**立即断开 ADB**，后续断点续传下载 APK、SHA-256 校验、机内独立 `pm install -r`、启动 `CoreMainActivity` 与网关配对均 100% 走局域网纯 HTTP。
   - **后续升级走 Web-OTA，零 ADB**：首次装机完成后，在 `http://<R1_IP>:8930/` 控制台直接上传新 APK 即可自主完成下载、校验、安装与重启自愈（`OtaUpgradeManager` 内置回环 `adbd` 复位重试）。
   - **稳定设备 id 与回环锁**：`--device-id r1-study` 持久化写入系统 settings（重装不产生孤儿设备行）；伴侣默认 `HM_GATEWAY_BIND=127.0.0.1:8932`、`HM_GATEWAY_ALLOW_LAN=0` + `HM_GATEWAY_LOCK_LOOPBACK=1`（如需局域网接入可在控制台显式开启「允许局域网网关」）。
3. **配置与开机自启**：浏览器打开 `http://<R1_IP>:8930/` 配置 ASR / LLM / TTS；前台 `CoreHostService` + `CoreBootReceiver` 开机自动拉起 `libhmcore.so` 并守护运行，`rustls` + `webpki-roots` 确保 Android 5.1 过期系统 CA 下现代 TLS 依然可用。

#### 让 AI 编程助手部署 R1 单机独立伴侣核心
```text
请帮我把 Home Mate 单机独立伴侣核心部署到我的斐讯 R1 音箱：
【请先替换下方示例信息为你的实际情况】
- R1 局域网 IP：192.168.1.60（原厂固件，未 Root，已在 R1 设置里开启 ADB over Wi-Fi）
- adb：电脑已装 Android platform-tools（`adb version` 可用），电脑与 R1 同一局域网
- APK 文件：伴侣核心 APK（companion/android-core，armeabi-v7a，用 `./tools/build_android_core_apk.sh --abi armeabi-v7a` 构建）+ Android 网关 APK（`home-mate-gateway-android` Release v2.6.0 `universal`）
- 期望设备 id 与房间：r1-study / "书房"
- 部署形态：单机独立全合一——网关经回环 127.0.0.1:8932 配对设备本体的 Core

请严格按以下全流程安全执行：
1. 预检：核验本地两个 APK 与 `SHA256SUMS.txt`；严禁刷机、解锁、Root，且严禁对原厂 R1 执行前台 `adb install -r` 或大文件 `adb push`（原厂单线程 `adbd` 极易卡死或断连杀进程）。
2. 使用官方「1 秒 ADB + 纯 HTTP BootInstaller」一键装机：执行 `python3 ../home-mate-gateway-android/tools/provision_r1.py --ip 192.168.1.60 --device-id r1-study --core-host 127.0.0.1 --room "书房" --core-apk <伴侣APK路径> --apk <网关APK路径>`（或引导我双击 `tools/install_r1_macos.command` / `tools/install_r1_windows.bat` 向导）。脚本会在 `hm-dl.dex` 回调后立即断开 ADB，全程经局域网纯 HTTP 完成传输、SHA-256 校验、机内独立安装与启动校验；若遇旧包签名冲突，追加 `--uninstall-on-sig-mismatch`。
3. 核验上线与身份：确认命令退出码为 0 且本机 `adb devices` 无残留连接（避免占用 R1 单线程 `adbd` 阻塞后续 Web-OTA）；访问 `curl http://192.168.1.60:8930/api/v0/status` 确认 `"profile":"phicomm-r1"`、网关已连上 `127.0.0.1:8932` 且设备 id 为 `r1-study`。
4. 引导我在 `http://192.168.1.60:8930` 完成首次配置（ASR/LLM/TTS、可选 S2S 全双工、Home Assistant），配对家庭管理员令牌（保存在 Git 之外，chmod 600），并说明后续网关升级直接在控制台走 Web-OTA 无需再连 ADB。
5. 安全规则：绝不关闭回环网关锁（`HM_GATEWAY_LOCK_LOOPBACK=1`）或擅自开启「允许局域网网关」；绝不把真实 IP、令牌或签名证书提交到 Git；绝不跨不同 R1 硬件复制声学标定参数。
```

---

---

## 首次控制台配置：LLM / ASR / TTS / S2S 全双工与唤醒词速查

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

## 致谢

感谢所有让 Home Mate 成为可能的开源项目与硬件社区（完整许可见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)）：

- **音箱与网关管线**：[idootop/open-xiaoai](https://github.com/idootop/open-xiaoai) & [@coderzc/open-xiaoai](https://github.com/coderzc/open-xiaoai)（MIT）、[k2-fsa/sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx)（Apache-2.0）、[Microsoft ONNX Runtime](https://onnxruntime.ai/)（MIT）、[snakers4/silero-vad](https://github.com/snakers4/silero-vad)（MIT）、[xiph/speexdsp](https://github.com/xiph/speexdsp)（BSD-3-Clause）、[pdeljanov/Symphonia](https://github.com/pdeljanov/Symphonia)（MPL-2.0）、Tokio、Axum、Rusqlite、RustCrypto、Vue 3 与 Lucide。
- **社区贡献致谢**：特别感谢 **[@jiantongzh](https://github.com/jiantongzh)** 实机验证 128 MB 批次 LX06 并贡献瘦网关方案思路。
- **架构渊源与参考**：[yes999zc/rui（小瑞）](https://github.com/yes999zc/rui)、[wilbowes/EchoMuse](https://github.com/wilbowes/EchoMuse)、[Rhasspy](https://github.com/rhasspy/rhasspy) / [Wyoming](https://github.com/rhasspy/wyoming)、[Home Assistant](https://github.com/home-assistant/core) 与 [Navidrome](https://github.com/navidrome/navidrome)。

---

## 开源协议与联系方式

- **开源协议**：遵循 **[GNU AGPL v3.0（`AGPL-3.0-only`）](LICENSE)** 开源；北向 v2 网关通信协议规范（`crates/hm-core/src/gateway/`）额外遵循 **[Apache-2.0](LICENSE-PROTOCOL-APACHE-2.0)**（详见 [`LICENSING.md`](LICENSING.md)）。
- **官方网站**：**[https://harness.fan](https://harness.fan)**
- **联系作者（自研定制音箱合作 / 商业 OEM 授权）**：**`zhangcong1985@gmail.com`** / **`yes999zc@163.com`**
