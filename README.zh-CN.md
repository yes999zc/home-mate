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
  <img src="docs/assets/architecture-v3-light.png" alt="Home Mate · 小瑞 边缘脑 + 多网关隔离 + 家庭主脑架构图" width="100%" />
</p>

| 设备 / 形态 | 部署方式 | 是否需要 NAS | 上手难度 | 对应仓库 |
| :--- | :--- | :--- | :--- | :--- |
| **NAS / 电脑全量 Docker 中枢** | 全量 Docker 中枢（`hm-core` + Silero VAD + 控制台 `:8930`） | 本机即中枢 | 🟢 小白友好 | [home-mate (v0.7.6)](https://github.com/yes999zc/home-mate/releases/latest) |
| **斐讯 R1** | 零编译一键安装包（`HomeMate-R1-Installer` 自动拉取预编译签名 Core + 网关 APK，也支持连 NAS） | **否**（零 NAS） | 🟢 小白友好 | [home-mate-gateway-android (v2.6.4)](https://github.com/yes999zc/home-mate-gateway-android/releases/latest) |
| **安卓手机 / 平板 / 86 墙面屏** | 自适应零依赖签名 APK（Android 5–16），含小瑞像素桌宠与离线唤醒 | **是** *（或见 3.3 零编译双 APK 免 NAS）* | 🟢 小白友好 | [home-mate-gateway-android (v2.6.4)](https://github.com/yes999zc/home-mate-gateway-android/releases/latest) |
| **ESP32-S3 桌面屏与无屏板** | CHD 3.5 寸 / CubeBox 1.54 寸 / 无屏板（`ESP-IDF 6.1`，**需 16 MB Flash + 8 MB OPI PSRAM**） | **是** | 🟡 中等（USB 烧录） | [home-mate-gateway-esp32 (v0.2.1)](https://github.com/yes999zc/home-mate-gateway-esp32/releases/latest) |
| **小米小爱音箱 Pro（LX06）** | **256 MB**：本机双唤醒独立运行<br/>**128 MB**：实验性 `--thin` 瘦网关 | 256 MB：**否**<br/>128 MB：**是** | 🟡 中等（需解锁 SSH） | [home-mate-gateway-linux (v0.3.2)](https://github.com/yes999zc/home-mate-gateway-linux/releases/latest) |
| **Amazon Echo Dot 2（第二代）** | 512 MB 本机满血独立（`emOS` + 7 麦硬件参考 AEC + A/B OTA） | **否** | 🔴 高阶极客（解锁+编译） | [home-mate-gateway-linux (v0.3.2)](https://github.com/yes999zc/home-mate-gateway-linux/releases/latest) |

> 原独立维护的 `home-mate-gateway-dot2` 与 `home-mate-gateway-lx06` 已统一合并至 **[yes999zc/home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux)**。

---

## 3. 每种机型如何安装（小白指引 + AI 助手话术）

> [!TIP]
> **开始前先做好这 3 项准备（所有机型通用）**
> 1. **同一家用 2.4 GHz Wi-Fi**：斐讯 R1、小米 LX06 与 ESP32-S3 仅支持 **2.4 GHz Wi-Fi**（手机、电脑与音箱连同一路由器，关闭访客网络/AP 隔离）。
> 2. **提前备好 3 组语音/大模型 API Key**（或局域网本地模型）：装完后需在网页 `http://<设备或NAS的IP>:8930` 填写 **LLM**（如 DeepSeek）+ **ASR**（如硅基流动）+ **TTS**（如火山豆包/硅基流动），照抄规则见下方 **3.9 节**。
> 3. **小白优先选零编译路线**：推荐 **安卓 App**、**斐讯 R1 一键安装包（`HomeMate-R1-Installer-v2.6.4.zip`）**、**闲置安卓双 APK（3.3 节）** 或 **NAS Docker**，全程无需编译代码。

下方每种机型均提供清晰的前置条件、上手步骤，并折叠附带可直接复制给 AI 编程助手的一键部署话术。

### 3.1 NAS / 电脑全量 Docker 中枢

1 条命令拉起 linux/amd64 + linux/arm64 全量核心，统一管理 ESP32-S3、安卓手机/平板、128 MB LX06 与全屋多机唤醒仲裁。

- Linux NAS（群晖 / 飞牛 fnOS / 绿联 / 极空间 / Unraid / Ubuntu）推荐 host 网络；macOS / Windows Docker Desktop 请使用下方 -p 端口映射命令（--network host 在桌面版虚拟机里不通局域网）。
- 目录权限（常见坑）：容器内以非 root 用户 UID 1000 / GID 1001 运行；Linux SSH 先 chown 1000:1001 ./data，NAS 图形界面建目录时如遇写库报错请放开该共享文件夹的读写权限。
- 网络提示：镜像托管在 ghcr.io（国内直连若拉取超时，请在 NAS Docker 设置中配置镜像加速或网络代理）。开放 8930/tcp、8932/tcp、8933/udp。

```bash
# 方式 A：Linux NAS / 服务器（群晖 / 飞牛 / Unraid / Ubuntu，推荐）
mkdir -p ./data && sudo chown -R 1000:1001 ./data
docker run -d --name hm-core --restart unless-stopped \
  --network host \
  -e HM_GATEWAY_ALLOW_LAN=1 \
  -v "$PWD/data:/data" \
  ghcr.io/yes999zc/home-mate:latest

# 方式 B：macOS / Windows Docker Desktop（用端口映射替代 --network host）
mkdir -p ./data
docker run -d --name hm-core --restart unless-stopped \
  -p 8930:8930 -p 8932:8932 -p 8933:8933/udp \
  -e HM_GATEWAY_ALLOW_LAN=1 \
  -v "$PWD/data:/data" \
  ghcr.io/yes999zc/home-mate:latest

# 启动后浏览器打开 http://<NAS或电脑IP>:8930 按网页引导设密码并配置 LLM / ASR / TTS
```

<details>
<summary><strong>展开：让 AI 编程助手部署（NAS / 电脑全量 Docker 中枢）</strong></summary>

```text
请帮我在局域网 NAS/电脑（<NAS_IP>）上部署 yes999zc/home-mate 的标准全量版 Docker hm-core（v0.7.6）：
1. 先确认宿主机系统：Linux NAS 用 --network host 且先执行 mkdir -p ./data && sudo chown -R 1000:1001 ./data（容器非 root 用户 1000:1001）；若我是 macOS/Windows Docker Desktop 则改用 -p 8930:8930 -p 8932:8932 -p 8933:8933/udp，不要用 --network host。
2. 拉取 ghcr.io/yes999zc/home-mate:latest 标准全量镜像（切勿 --slim），设置 HM_GATEWAY_ALLOW_LAN=1，挂载 ./data:/data（若国内拉 ghcr.io 超时请帮我检查代理或镜像加速）。
3. 确认容器处于 healthy 状态且 http://<NAS_IP>:8930/ 返回 200。
4. 引导我在浏览器打开 http://<NAS_IP>:8930 按网页首次向导设置家庭管理员密码并妥善保存生成的访问令牌（切勿提交进 Git），再进入「服务」页面配置 LLM / ASR / TTS。
```

</details>

### 3.2 斐讯 R1 · 小白一键装机（单机一体 / 可选连 NAS）

无需编译、无需 Root、无需拆机：下载解压 R1 安装包双击运行，自动拉取预编译签名 Core + 网关 APK，1 秒 ADB 纯 HTTP 装完，后续走 Web-OTA 升级。

- R1 连入 2.4 GHz Wi-Fi：原厂 3448 固件联网后默认已开放 ADB 5555 端口（无需在无屏音箱上手动开启）。如未配网（斐讯官服已停），用微信搜「斐讯R1配网」蓝牙小程序长按顶部键配网。
- 电脑与 R1 同局域网，并装好 Python 3（Windows 勾选 Add Python to PATH）与 ADB（Windows：winget install Google.PlatformTools；macOS：brew install android-platform-tools）。
- Windows 必看：运行向导时若弹出 Windows Defender 防火墙提示，必须勾选专用与公用网络并点「允许访问」，否则 R1 拉取局域网安装包会超时。
- 两种架构任选：向导第 1 步默认 [1] 免 NAS 单机一体机（推荐）；已有 NAS Docker Core 也可在同向导选 [2] 连接 NAS。

```bash
# 小白推荐（零编译）：
# 1. 下载 https://github.com/yes999zc/home-mate-gateway-android/releases/latest 中的 HomeMate-R1-Installer-v2.6.4.zip 并完整解压
# 2. Windows 双击 install_r1_windows.bat（防火墙弹窗点允许）；macOS 右键打开 install_r1_macos.command

# 或命令行一键自动下载预编译签名 APK 并安装（单机免 NAS）：
python3 provision_r1.py --ip <R1_IP> --device-id r1-study --core-host 127.0.0.1 --room "书房" --auto-download

# 若已有 NAS Core，改用分离模式（仅安装网关 APK）：
python3 provision_r1.py --ip <R1_IP> --device-id r1-study --core-host <NAS_IP> --room "书房" --auto-download
```

<details>
<summary><strong>展开：让 AI 编程助手部署（斐讯 R1 · 小白一键装机（单机一体 / 可选连 NAS））</strong></summary>

```text
请帮我把 Home Mate · 小瑞部署到我的斐讯 R1 音箱（<R1_IP>，原厂 3448 固件未 Root，已连 2.4G Wi-Fi）：
1. 从 yes999zc/home-mate-gateway-android Release v2.6.4 下载 HomeMate-R1-Installer-v2.6.4.zip 并完整解压（内含 install_r1_windows.bat、install_r1_macos.command、provision_r1.py 与 firstinstall/hm-dl.dex，勿单独移动 .py）。
2. 确认本机已安装 Python 3 与 adb（Windows 提醒放行 Python 的 Windows Defender 防火墙；若 --discover 因 ARP 缓存为空找不到 IP，请引导我从路由器后台查看 R1 IP）。
3. 运行一键向导（或命令 python3 provision_r1.py --ip <R1_IP> --device-id r1-study --core-host 127.0.0.1 --room "书房" --auto-download），脚本会自动从 yes999zc/home-mate v0.7.6 拉取预编译签名 HomeMate-Core-v0.7.6-android-armeabi-v7a.apk 与 v2.6.4 网关 universal APK 并核验 SHA256SUMS.txt，1 秒 ADB 推送 hm-dl.dex 后立刻断 ADB 改走纯 HTTP 安装（严禁对 R1 跑前台 adb install -r）。如我要连接 NAS，改为 --core-host <NAS_IP> 仅装网关 APK。
4. 确认 exit 0 且 adb devices 无残留；打开 http://<R1_IP>:8930 引导我设管理员密码、填 LLM/ASR/TTS 并喊「你好小瑞」验收。绝不关闭单机回环锁或提交真实令牌。
```

</details>

### 3.3 闲置安卓手机 / 平板 / 86 墙面屏（免 NAS 全合一）

无需电脑编译、无需 NAS、无需 Root：手机上直接下载安装「伴侣核心 APK + 网关 APK」两个官方预编译签名包，旧手机立刻变身完整语音大脑。

- 一台闲置安卓设备（Android 5–16，不 Root，64 位或 32 位均可），连上 Wi-Fi 并插电常开。
- 直接下载两个预编译签名 APK（无需电脑编译）：① Core 伴侣包（yes999zc/home-mate v0.7.6 的 HomeMate-Core-v0.7.6-android-universal.apk）；② 网关包（yes999zc/home-mate-gateway-android v2.6.4 的 universal.apk 或 full-arm64.apk）。
- 系统省电设置：将两个 App 都加入后台白名单 / 关闭电池优化，避免熄屏后系统杀掉后台语音大脑。

```bash
# 零编译 4 步上手（直接在闲置安卓设备上操作即可）：
# 1. 下载伴侣核心 APK：https://github.com/yes999zc/home-mate/releases/tag/v0.7.6
#    -> HomeMate-Core-v0.7.6-android-universal.apk（32 位老设备可选 armeabi-v7a.apk）
# 2. 下载网关端 APK：https://github.com/yes999zc/home-mate-gateway-android/releases/tag/v2.6.4
#    -> HomeMate-Gateway-v2.6.4-full-arm64.apk（不确定选 universal.apk）
# 3. 两个 APK 都安装并关闭系统省电优化；先点开 Home Mate Core 启动本地大脑，再打开网关 App 连 127.0.0.1:8932
# 4. 浏览器打开 http://<设备IP>:8930 配置 LLM / ASR / TTS 并喊「你好小瑞」验收
# （开发者如需自行编译：git clone https://github.com/yes999zc/home-mate && ./tools/build_android_core_apk.sh --abi universal）
```

<details>
<summary><strong>展开：让 AI 编程助手部署（闲置安卓手机 / 平板 / 86 墙面屏（免 NAS 全合一））</strong></summary>

```text
请帮我把我的闲置安卓设备（Android 5–16，不 Root）改造成 Home Mate 免 NAS 全合一节点（零编译）：
1. 下载两个官方预编译签名 APK 并核验 SHA256SUMS.txt：
   - 伴侣核心：https://github.com/yes999zc/home-mate/releases/tag/v0.7.6 中的 HomeMate-Core-v0.7.6-android-universal.apk（32 位老设备也可选更轻量的 armeabi-v7a.apk）
   - 网关端：https://github.com/yes999zc/home-mate-gateway-android/releases/tag/v2.6.4 中的 HomeMate-Gateway-v2.6.4-full-arm64.apk（32 位或不确定选 universal.apk）
2. 两个 APK 都装到设备（允许未知来源安装，两个 App 都关闭系统电池优化）。先打开「Home Mate Core」启动本机大脑（监听 127.0.0.1:8932 与控制台 :8930，默认回环锁安全保护）。
3. 打开「Home Mate 网关」App，授予麦克风权限，核心地址填 127.0.0.1:8932。
4. 用浏览器打开 http://<设备IP>:8930 设管理员密码，配置 LLM / ASR / TTS，状态变绿后喊「你好小瑞」验证。绝不提交真实令牌或 IP。
```

</details>

### 3.4 小米小爱音箱 Pro（LX06）

不触碰原厂只读分区；256 MB 批次一条命令自动拉取 Release 主包与预编译 KWS 直装，128 MB 批次走实验性 --thin 瘦网关对接 NAS Core。

- 仅限黑色圆柱款 LX06（底部标签型号 LX06，非白色 L05C/L09A），且已按 idootop/open-xiaoai 开启 22 端口 Root SSH（通常需拆机接 USB-TTL 串口线解锁，选购前请先了解）。
- 电脑运行环境：安装脚本为 Shell 脚本，macOS / Linux 直接运行；Windows 用户请在 WSL 或 Git Bash 中执行。
- 先通过 SSH 查 MemTotal：>= 180,000 kB（256 MB）一条命令免编译直装体验最佳；< 180,000 kB（128 MB）仅建议配合 NAS 尝鲜 --thin（依赖云端 ASR 唤醒，装完必配 ASR）。

```bash
# 先在 macOS / Linux（Windows 用 WSL 或 Git Bash）确认 LX06 内存大小：
ssh root@<LX06_IP> 'grep MemTotal /proc/meminfo'

# 方案 1：256 MB 批次（零编译推荐：自动拉取并校验最新 Release 主包 + KWS 包）
./deploy/lx06/install-lx06.sh --device-ip <LX06_IP>
# （国内加速可追加 --mirror-prefix https://ghfast.top/；局域网离线托管可传 --kws-url http://<电脑IP>:18089/hm-kws-lx06.tar.xz）

# 方案 2：128 MB 批次（实验性，自动拉取 hm-lx06-thin.tar.xz 对接 NAS）
./deploy/lx06/install-lx06.sh --thin --device-ip <LX06_IP> --core-addr <NAS_IP>:8932
```

<details>
<summary><strong>展开：让 AI 编程助手部署（小米小爱音箱 Pro（LX06））</strong></summary>

```text
请帮我将 Home Mate · 小瑞部署到我的小米小爱音箱 Pro（LX06，设备 IP <LX06_IP>，局域网 NAS IP <NAS_IP>）：
1. 严禁修改原厂只读 SquashFS 分区，仅使用方案 A（/data/hm 与 /data/init.sh）；若我在 Windows 上请引导我用 WSL 或 Git Bash。
2. 克隆 yes999zc/home-mate-gateway-linux（或直接下载 deploy/lx06/install-lx06.sh）。
3. SSH 检查 /proc/meminfo 的 MemTotal 与 /data 剩余空间：
   - 若 MemTotal >= 180000 kB（256 MB）：直接执行 ./deploy/lx06/install-lx06.sh --device-ip <LX06_IP>（自动解析最新 Release 并校验下载 hm-bundle.tar.xz、hm-kws-lx06.tar.xz 与 SHA256SUMS.txt，国内可加 --mirror-prefix https://ghfast.top/，离线/局域网托管可传 --kws-url），验证 hm-core / hm-gateway / hm-kws 在线且 http://<LX06_IP>:8930 返回 200。
   - 若 MemTotal < 180000 kB（128 MB 实验性）：优先在 NAS 运行全量 Docker Core，再执行 ./deploy/lx06/install-lx06.sh --thin --device-ip <LX06_IP> --core-addr <NAS_IP>:8932（自动下载校验 hm-lx06-thin.tar.xz，可选 --core-token），确认仅 hm-gateway 在线并注册到 NAS 控制台，且提醒我必须先在控制台配通 ASR 才能唤醒。
```

</details>

### 3.5 小米小爱音箱 Pro（LX06）· 无 NAS

256 MB 批次本机双唤醒满血运行；128 MB 批次无 NAS 时仅能走实验性 --standalone-asr（约 51 MiB 空闲内存，易卡顿，建议优先配 NAS 或换 R1）。

- 黑色圆柱款 LX06，已通过 idootop/open-xiaoai（通常需拆机接 USB-TTL 串口）开启 22 端口 Root SSH。
- macOS / Linux 直接执行安装脚本；Windows 用户请在 WSL 或 Git Bash 中执行。
- 先查 MemTotal：>= 180,000 kB（256 MB）体验最佳；< 180,000 kB（128 MB）无 NAS 时仅剩 --standalone-asr 试验模式，装完必配 ASR 才能唤醒。

```bash
# 1. 检查 LX06 内存（macOS/Linux，Windows 用 WSL / Git Bash）
ssh root@<LX06_IP> 'grep MemTotal /proc/meminfo'

# 2. 256 MB 批次（零编译推荐：一条命令自动拉取最新 Release 主包与预编译 KWS）
./deploy/lx06/install-lx06.sh --device-ip <LX06_IP>
# （可选 --mirror-prefix https://ghfast.top/，或离线传 --kws-url http://<电脑IP>:18089/hm-kws-lx06.tar.xz）

# 3. 128 MB 无 NAS 试验模式（自动拉取主包，易卡顿仅尝鲜）
./deploy/lx06/install-lx06.sh --standalone-asr --device-ip <LX06_IP>
```

<details>
<summary><strong>展开：让 AI 编程助手部署（小米小爱音箱 Pro（LX06）· 无 NAS）</strong></summary>

```text
请帮我将 Home Mate · 小瑞部署到我的小米小爱音箱 Pro（LX06，设备 IP <LX06_IP>，家里无常开 NAS）：
1. 严禁修改原厂只读 SquashFS 分区，仅使用方案 A（/data/hm 与 /data/init.sh）；若我在 Windows 请引导用 WSL 或 Git Bash。
2. 克隆 yes999zc/home-mate-gateway-linux（或直接下载 deploy/lx06/install-lx06.sh）。
3. SSH 检查 /proc/meminfo 的 MemTotal 与 /data 剩余空间：
   - 若 MemTotal >= 180000 kB（256 MB）：直接执行 ./deploy/lx06/install-lx06.sh --device-ip <LX06_IP>（自动解析最新 Release 并校验下载 hm-bundle.tar.xz 与 hm-kws-lx06.tar.xz，国内可加 --mirror-prefix https://ghfast.top/，离线/局域网托管可传 --kws-url），验证 hm-core / hm-gateway / hm-kws 在线且 :8930 返回 200。
   - 若 MemTotal < 180000 kB（128 MB 实验性）：直接执行 ./deploy/lx06/install-lx06.sh --standalone-asr --device-ip <LX06_IP>（自动下载校验 hm-bundle.tar.xz，约 51 MiB 空闲内存，仅尝鲜），提醒我必须先在 :8930 配通 ASR 才能唤醒。
4. 引导我打开 http://<LX06_IP>:8930 配置 LLM/ASR/TTS 并实测唤醒，绝不提交真实令牌/IP。
```

</details>

### 3.6 Amazon Echo Dot 2（第二代 · 高阶向）

适合熟悉命令行/编译的极客用户：firebreak 底层解锁 + emOS 底座 + Rust/Zig 交叉编译，512 MB 音箱本机满血独立运行（7 麦硬件参考 AEC + 全双工 S2S）。

- 硬件：Echo Dot 2（型号 RS03QR / AEOBC）与支持数据传输的 Micro-USB 数据线；未解锁机器切勿先连 Alexa 升级。
- 电脑环境：需 macOS 或 Linux 主机，安装 uv（用于运行 uvx firebreak@latest）、Rust + cargo-zigbuild、Node.js（编译 Web 控制台）。
- 安全红线：解锁时务必先备份原厂 p10 分区；Ed25519 签名密钥保存在 Git 仓库之外。

```bash
# 1. 安装 uv 并解锁原厂机器（未解锁机器，切记先备份 p10）
curl -LsSf https://astral.sh/uv/install.sh | sh
uvx firebreak@latest

# 2. 在 macOS / Linux 上构建并预演部署到 emOS
./tools/build_core.sh
./tools/hm-provision.sh --device-id dot2-living \
  --seed <SEED_TAR_GZ> --release <RELEASE_TAR> \
  --serial /dev/cu.usbmodem* --ip <DOT2_IP> --dry-run
```

<details>
<summary><strong>展开：让 AI 编程助手部署（Amazon Echo Dot 2（第二代 · 高阶向））</strong></summary>

```text
请帮我将 Home Mate 部署到我的亚马逊 Echo Dot 2（型号 RS03QR / AEOBC，目标节点 dot2-living，高阶开发者路线）：
1. 前置检查（严禁未经确认自动刷写 p10）：如未装 uv 先安装（curl -LsSf https://astral.sh/uv/install.sh | sh），未解锁则引导用 uvx firebreak@latest 解锁并留存原厂 p10；未刷 emOS 则按 wilbowes/EchoMuse 向导刷入 emOS 并联网。
2. 平级克隆 yes999zc/home-mate 与 yes999zc/home-mate-gateway-linux。
3. 在 Git 之外生成 Ed25519 签名密钥，构建全量 hm-core、hm-gateway（board-dot2）与 hm-release。
4. 先执行 ./tools/hm-provision.sh --device-id dot2-living --seed <SEED_TAR_GZ> --release <RELEASE_TAR> --serial <串口路径> --dry-run 预演，确认无误后正式激活 A/B 槽位，验证 :8930 健康、多机仲裁基线与 STFT-ERB 全双工通道。
```

</details>

### 3.7 ESP32-S3 桌面智能屏与无屏终端

一仓三板（CHD 3.5 寸纸墨屏 / CubeBox 1.54 寸 / 无屏板），Chrome/Edge 网页插线一键刷机，硬件参考 AEC 全双工 S2S + DisplayImage 投屏，开机自带配网热点。

- 硬件硬门槛：ESP32-S3 必须为 16 MB QIO Flash + 8 MB OPI PSRAM（常见 4 MB/8 MB Flash 板子会反复重启），配 USB-C 数据线（勿用纯充电线）。
- 零命令行推荐：使用电脑 Chrome 或 Edge 打开 https://harness.fan/flash/ 直接选板型一键刷机（自动保留 0x9000 NVS 与 0x800000 资源分区）；离线命令行可用 pip install esptool。
- 局域网已运行 Core v0.7.0+（开启 HM_GATEWAY_ALLOW_LAN=1，开放 8932/tcp 与 8933/udp；无 NAS 也可用开启「允许局域网网关」的独立安卓 Core）。
- 首次开机配网与唤醒词：全新板子会自动开启 Wi-Fi 热点 HomeMate-Setup-XXXX，手机连上后打开 http://192.168.4.1/ 填 Wi-Fi 与 Core 地址。ESP32 默认 WakeNet9 唤醒词为「你好小智」（与安卓/Linux 默认「你好小瑞」不同）。

```bash
# 方式 A（推荐 · 零命令行）：用 Chrome / Edge 打开 https://harness.fan/flash/ 插线选板型一键刷机

# 方式 B（离线命令行）：安装烧录工具并解压对应板型 Release v0.2.1 压缩包（切勿全片擦除）
pip install esptool

# Windows（把 COM3 换成设备管理器看到的串口号；卡住时按住 BOOT 再按一下 RST）
esptool.py --chip esp32s3 -p COM3 write_flash @flash_args

# macOS / Linux
esptool.py --chip esp32s3 -p /dev/cu.usbmodem* write_flash @flash_args

# 全新板子开机后手机连 Wi-Fi 热点 HomeMate-Setup-XXXX，浏览器打开 http://192.168.4.1/ 配网
```

<details>
<summary><strong>展开：让 AI 编程助手部署（ESP32-S3 桌面智能屏与无屏终端）</strong></summary>

```text
请帮我将 ESP32-S3 设备（16MB QIO Flash + 8MB OPI PSRAM，CHD 3.5 寸 / CubeBox 1.54 寸 / 无屏板）刷入 yes999zc/home-mate-gateway-esp32（v0.2.1）并接入局域网 <NAS_IP> 的 Home Mate Core v0.7.6：
1. 检查 <NAS_IP>:8930/api/v0/status 确认运行 hm-core v0.7.0+ 且开启 HM_GATEWAY_ALLOW_LAN=1。
2. 优先引导我在 Chrome/Edge 打开官网同源网页刷机页 https://harness.fan/flash/ 选对应板型一键刷机；如需离线命令行，则从 Release v0.2.1 下载压缩包并校验 SHA256SUMS.txt，用 esptool.py --chip esp32s3 -p <串口> write_flash @flash_args 烧录（严禁擦除 0x9000 NVS 或 0x800000 资源分区）。
3. 如是全新板子未配网，引导我手机连热点 HomeMate-Setup-XXXX 访问 http://192.168.4.1/ 填 2.4 GHz Wi-Fi、Core IP 与令牌。
4. 核验连上 :8932，并用 ESP32 默认唤醒词「你好小智」实测对话及 Web 控制台 DisplayImage 投屏。
```

</details>

### 3.8 安卓手机 / 平板 / 86 墙面屏（接入 NAS Core）

手机浏览器直接下载装 APK，UDP 一键发现局域网 Core，内置离线唤醒、网关 Silero VAD 与小瑞像素桌宠。

- 局域网已运行 Docker Core v0.7.0+（开启 HM_GATEWAY_ALLOW_LAN=1），手机与 NAS 在同一 Wi-Fi。
- APK 怎么选：近 5 年 64 位手机/平板下 full-arm64.apk；32 位 86 墙面屏/老平板/不确定下 universal.apk；仅遥控无需离线唤醒下 slim.apk。
- 首次打开需授予「麦克风」权限；如需常驻后台唤醒与桌宠，请允许「悬浮窗」并将本 App 设为「不限制后台省电」。

```bash
# 手机/平板 5 步上手（无需电脑命令行）：
# 1. 手机浏览器打开 https://github.com/yes999zc/home-mate-gateway-android/releases/latest
#    下载 HomeMate-Gateway-v2.6.4-full-arm64.apk（老设备/86 屏选 universal.apk）
# 2. 点击安装（按系统提示开启「允许安装未知应用」）
# 3. 打开 App，授予「麦克风」权限；需要小瑞桌宠/熄屏常驻请开启「悬浮窗」并关闭电池优化
# 4. 点击「扫描局域网 Core」（或手动输入 <NAS_IP>:8932），粘贴 http://<NAS_IP>:8930 控制台令牌
# 5. 状态变绿后，直接喊「你好小瑞，今天几号？」测试
```

<details>
<summary><strong>展开：让 AI 编程助手部署（安卓手机 / 平板 / 86 墙面屏（接入 NAS Core））</strong></summary>

```text
请帮我把 Home Mate Android 通用端 v2.6.4（yes999zc/home-mate-gateway-android）连接到我局域网 <NAS_IP> 的 Home Mate Core：
1. 检查 <NAS_IP>:8930/api/v0/status 确认 Core 在线、已开启 HM_GATEWAY_ALLOW_LAN=1 且 UDP :8933 发现可用。
2. 帮我按设备挑选 Release v2.6.4 APK（64 位选 full-arm64，32 位/老设备选 universal，仅遥控选 slim）。
3. 指导我在手机完成授权（允许未知来源安装、麦克风、悬浮窗与关闭省电限制），打开 App 点扫描局域网 Core，从 http://<NAS_IP>:8930 控制台复制家庭配对令牌（或在控制台「安全」里开启局域网网关免密），最后喊「你好小瑞」验证。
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

> **默认唤醒词、验收与排错（3 步点亮）**：
> 1. 首次访问 `http://<Core_IP>:8930` 按页面引导设置管理员密码；进入 **「服务 / Services」** 填完卡片后依次点 **「保存」→「测试连接」**，确认出现绿色 `✓`。
> 2. 进入左侧 **「交互 / Interaction」** 查看或自定义唤醒词：R1 / 安卓 / Linux 默认为 **`你好小瑞`**；**ESP32-S3（WakeNet9）默认为 `你好小智`**。
> 3. 在 **「状态 / Status」** 或 **「设备 / Devices」** 页确认音箱网关在线（绿色），对着音箱说出对应唤醒词即可开始对话！若没反应，优先按序核对：① 状态页设备是否绿色在线；② ASR/LLM/TTS 测试是否全绿（128 MB LX06 必先配通 ASR 才能唤醒）；③ 唤醒词是否与设备匹配，安卓端是否授予麦克风与后台白名单。

---

## 4. 核心功能

- **边缘纯 Rust 语音管线与多网关彻底隔离**：每台设备独立上下文与「退下」归档、分硬件家族独立 KWS 灵敏度（绝不互相覆盖）、一语直达 `wake_dur_ms` 精准切片、关键词分类（唤醒 / 快捷指令 / 退场）与播放自闻否决、仅媒体闪避，以及多房间唤醒仲裁。
- **默认半双工 + 按需全双工 S2S**：日常指令走低延迟、高确定性的半双工链路；语音说「开启全双工」即可无缝切换至实时全双工对话（配合支持硬件的硬件参考 AEC / STFT-ERB 回声抑制）。
- **家庭主脑 Agent 与闭环控家**：内置 Home Assistant 写后回读控家闭环；复杂长任务与全屋节点巡检（`skills/home-mate-fleet`）经 `brain.delegate / status / steer / cancel` 异步委派给家庭主脑 Agent（Hermes / OpenAI 兼容网关），完成后回播至发起房间。
- **内置 Sendspin v1 接收端（Music Assistant 2.11+）**：在控制台「工具」页的 **「Sendspin v1 接收端（Music Assistant）」** 卡片按需开启（默认关闭），基于 `open-cast-rx` 通过加密 Noise（`KKpsk2`）局域网 WebSocket（`ws://`/`wss://`，显式地址、不启用 mDNS 以兼容 Android 5.1 斐讯 R1）直连服务端，将解码后的 PCM 音频直接送入媒体通道，完整支持唤醒闪避、语音暂停/继续/退下、单机音量上限、只写配对密钥（更换服务端源地址自动清理）或局域网免配对 Sentinel 模式、单目标音箱网关绑定以及实时 Kalman 时钟同步遥测（当前为直连播放与双向状态/音量同步；跨音箱时间戳精确多房间同步将在网关帧支持时间戳后启用）。
- **内置 UPnP / DLNA MediaRenderer（`DMR-1.50`，Music Assistant 与局域网投屏）**：在控制台「工具」页一键启用（默认关闭），将所有在线音箱网关（LX06、Echo Dot 2、斐讯 R1、安卓、ESP32-S3）暴露为标准 DLNA `DMR-1.50` 渲染器，并加入启动/上线双发 `ssdp:alive`（`100 ms` 间隔）与 `60 s`（+ `0–5 s` 随机抖动）周期 SSDP 刷新加固，供 **Music Assistant（DLNA Player）** 与局域网音乐 App 推送 FLAC/WAV/MP3/AAC 音频，复用媒体通道完整保留唤醒闪避、语音暂停/续播与单机音量上限（Linux Docker 需 `--network host`）。
- **多服务商网络搜索（自建 SearXNG + 主流云端搜索）**：统一 `web.search` 工具支持 **SearXNG**（支持局域网/公网自建，密钥可选）、**Brave Search**、**Tavily**、**博查（Bocha）**、**Serper（Google）** 与 **DeepSeek**，自动带来源与日期引用，云端接口严守公网 SSRF 边界，切换服务商自动清空旧密钥防泄漏。
- **开放式在线音乐源契约（`music-svc/v1`）**：标准化 `Authorization: Bearer` 鉴权（支持局域网免密钥接入）与不透明 URL 安全曲目 ID；安全跟随最多 3 跳重定向并附带单调 `Public` SSRF/DNS 重绑定闩锁与跨源剥离鉴权头；解码前拦截 `200 OK` 非音频响应（`MUSIC_STREAM_INVALID`）；有界（`<=8 KiB`）解析 7 类规范非 `2xx` JSON 错误码并映射简洁中文语音播报；控制台支持三步并发连接探测（`/health` → `/v1/search` → 有界 4 KiB 音频流魔数嗅探）与失效密钥自动清理；全程纯 Rust Symphonia 原生解码（`mp3`/`flac`/`wav`/`pcm` + faststart `m4a-aac`，零外部 `ffmpeg`，不含 `ogg`/`vorbis`）。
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

- **开源协议**：遵循 **[GNU AGPL v3.0（`AGPL-3.0-only`）](LICENSE)** 开源；北向 v2 网关通信协议规范（`crates/hm-core/src/gateway/frames.rs`、`crates/hm-core/src/gateway/negotiation.rs`）额外遵循 **[Apache-2.0](LICENSE-PROTOCOL-APACHE-2.0)**（详见 [`LICENSING.md`](LICENSING.md)）。
- **官方网站**：**[https://harness.fan](https://harness.fan)**
- **联系作者（自研定制音箱合作 / 商业 OEM 授权）**：**`zhangcong1985@gmail.com`** / **`yes999zc@163.com`**
