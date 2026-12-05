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
     - **`v0.5.1` 四仓生态更新（往期）：多房间唤醒主权仲裁彻底修复、全四仓安全审计加固与 Android 小瑞像素桌宠正式版（`v2.5.0`）**：
       - **多房间唤醒主权仲裁加固（`v0.5.1`）**：空闲 KWS 节点（`proactive_asr_wake = false`）不再发送被动存在声明误否决邻屋真实唤醒导致双静默（兼容混合版本集群）；彻底消除 `passive_presence` 与 `mic_levels` 峰值时间戳棘轮及削波标记丢失；混合硬件集群（Dot2 + LX06）按同硬件簇声学剪枝；响度差值精准对比真实次高房间；`tools/calibrate_mic_offset.py` 改为采集原始 `keyword_source` 电平并支持 `--token-file` / `--since-minutes` 与异常串音告警。
       - **能力门控 `DisplayImage` / `DismissImage` 投屏 + Web 控制台推送卡片**：支持通过 `POST/DELETE /api/v0/devices/{id}/display/image` 或控制台界面向 ESP32-S3 桌面屏（3.5 寸 480×320 纸墨屏 / 1.54 寸 240×240 CubeBox）推送经过严格校验的 PNG / Baseline JPEG（`SOF0`）图片，内置防解压炸弹、尺寸校验与多设备隔离。
       - **播歌期间唤醒与退场根因修复（Issue #13）**：搭配 Linux 网关 `v0.2.1`（半双工放歌期间启用双输出 STFT-ERB RES 残余回声抑制、LX06 高频辅音保护、静默参考看门狗与纯音乐场景即时本地退场）及 `hm-core v0.5.1` 媒体提示音重叠优化，显著提升播放音乐时的唤醒与打断响应率。
       - **按需全双工实时语音聊天（S2S）+ 频域 RES 连续上行 + 小脑桥接**：日常默认稳定半双工，说 **“开启聊天模式” / “开启全双工”**（或控制台/App 切换）即进入全双工实时语音（火山豆包实时语音 3.0 `1.2.6.1` 或 OpenAI Realtime 兼容本地服务），在 Echo Dot 2、小米 LX06 256 MB、ESP32-S3 CHD 3.5 寸屏与 Android 四端实机验收（60–71 dB 总 ERLE、`-74 ~ -78.5 dBFS` 残余底噪、240 ms 上行低延迟队列），并通过 `dispatch_home_command` 无缝回连控家、音乐、提醒与家庭主脑。
     - **即将发布的 `v0.6.0` 四仓生态更新（发布前预告——预编译产物随即将发布的 `v0.6.0` / `v2.6.0` 提供；以下能力均已可在本仓源码构建）——斐讯 R1 语音前端与独立伴侣核心**：
       - **Android 网关的斐讯 R1 支持（`device/r1/`，随即将发布的 `v2.6.0` 提供）**：按类关键词处理（Core 下发的直达指令词不再打开唤醒窗口）、退场自闻守卫、块对齐网关 Silero VAD（`gateway_vad` 能力）、诚实的核心 `audio_eq` 落地回执、硬件 AEC 测量工具，以及斐讯 R1 的稳定预配设备 id（`provision_r1.py --device-id`）。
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

## 怎么通过自己的机器选择固件与部署方案（决策导图 + 速查表）

### 从零到开口对话：设备选型与部署思维导图（新手从这里看！）

设备与模式比较多？顺着下面这张决策导图找到你手里的设备，直接看对应前提、流程与 AI 提示词：

```mermaid
flowchart TD
    Root["第 0 步：你手里是什么设备？"]

    Root --> Dot2["① Amazon Echo Dot 2 (RS03QR / AEOBC)<br/>100% 音箱本机独立运行 · 无需 NAS"]
    Root --> LX06["② 小米小爱音箱 Pro (LX06)<br/>零变砖方案 A · 按内存自动分流"]
    Root --> ESP32["③ ESP32-S3 终端（CHD 3.5 寸纸墨屏 / CubeBox 1.54 寸 / 无屏）<br/>全新 v0.1.1 · USB 烧录 · 原生 WakeNet9 与 DisplayImage 投屏"]
    Root --> Android["④ Android 全系（带屏音箱 / 86 墙面屏 / 平板 / 废旧手机 / 斐讯 R1）<br/>零硬件刷机 · 3 分钟上手 · 小瑞像素桌宠"]
    Root --> R1s["④b 斐讯 R1 / 闲置安卓——单机独立<br/>全新 companion/android-core · 零 NAS · 全合一节点"]

    Dot2 --> D0["前提 1：用 yes999zc/firebreak 解锁 Bootrom 并备份原厂 p10"]
    D0 --> D1["前提 2：从上游 wilbowes/EchoMuse (emos/) 刷入 emOS 底座 + 串口 em-wifi 联网"]
    D1 --> D2["构建：编译 core v0.6.0 / gateway v0.3.0 / 自签 hm-release → 打出 release.tar 与种子包"]
    D2 --> D3["部署：./tools/hm-provision.sh (--dry-run → 正式激活) → :8930 配对<br/>👉 走轨道 B &amp; Dot 2 端到端 AI 提示词"]

    LX06 --> L0["前提：open-xiaoai 开 Root SSH → 查 MemTotal"]
    L0 -->|"≥ 180,000 kB (256 MB · 已实机验收)"| L256["本机满血双唤醒（无需 NAS）<br/>👉 轨道 A1 &amp; LX06 AI 提示词"]
    L0 -->|"< 180,000 kB (128 MB · 实验性)"| L128{"实验性支持：家里有常开 NAS 吗？"}
    L128 -->|"有（实验性 --thin）"| LThin["轨道 C 全量 Docker Core + v0.3.0 --thin（实验性）<br/>👉 轨道 A2 &amp; LX06 AI 提示词"]
    L128 -->|"无（不推荐日常使用）"| LAsr["v0.2.1 --standalone-asr（内存极紧·仅作实验参考）<br/>👉 轨道 A3（更推荐 ESP32-S3 / 256 MB / 安卓终端）"]

    ESP32 --> E1["前提：轨道 C 在 NAS/电脑跑全量 Docker Core v0.6.0（或连已有音箱 Core）"]
    E1 --> E2["USB 烧录 v0.1.1 固件（CHD 3.5 寸 / CubeBox 1.54 寸 / 无屏）"]
    E2 --> E3["SoftAP 配网 → UDP :8933 自动发现直连 → 语音交互 + DisplayImage 投屏<br/>👉 轨道 C (Docker) + 轨道 E (ESP32-S3)"]

    Android --> A1["前提：轨道 C 在 NAS/电脑跑全量 Docker Core v0.6.0（或连已有音箱 Core 做管理）"]
    A1 --> A2["安装签名 APK（v2.6.0+：64位手机 full-arm64 / 32位86屏·R1 universal / 遥控 slim）"]
    A2 --> A3["UDP :8933 一键发现配对 → 语音对话 &amp; 小瑞桌宠<br/>👉 轨道 C (Docker) + 轨道 D (Android)"]

    R1s --> R1s0["安装伴侣核心 APK（companion/android-core，AGPL-3.0）<br/>hm-core + Android 网关回环 :8932 + Web 控制台 :8930"]
    R1s0 --> R1s1["provision_r1.py 配机指向回环 127.0.0.1 → 配置 ASR/LLM/TTS<br/>👉 轨道 F &amp; R1 单机独立 AI 提示词"]
```

### 我该选择哪种部署组合？（速查表）

| 你手头的设备 | 前置条件 | 推荐架构组合 | 是否需要常开 NAS / 服务器？ | 直达教程 |
| :--- | :--- | :--- | :--- | :--- |
| **亚马逊 Echo Dot 2 (`RS03QR` / `AEOBC`)** | `firebreak` 解锁（备 `p10`）+ 上游 **EchoMuse `emOS`** + `em-wifi` | 音箱本体全量 `hm-core v0.6.0` + `hm-gateway v0.3.0` + `hm-kws`（7 麦 + 160ms AEC + 12 颗灯环） | **不需要**（100% 音箱本体运行） | [轨道 B (Dot 2)](#轨道-b亚马逊-echo-dot-2-rs03qr--aeobc--从原厂到开口对话完整指南) |
| **小米小爱 Pro (`LX06`, 256 MB · 已实机验收)** | `open-xiaoai` 开 Root SSH，`MemTotal ≥ 180,000 kB` | 音箱本体 `hm-core v0.6.0 --slim` + `hm-gateway v0.3.0` + `hm-kws`（免刷机双系统 + 播歌唤醒修复） | **不需要**（100% 音箱本体运行） | [轨道 A (LX06)](#轨道-a小米小爱音箱-pro-lx06--256-mb--128-mb-自适应免刷机部署) |
| **小米小爱 Pro (`LX06`, 128 MB · 实验性有 NAS)** | `open-xiaoai` 开 Root SSH + 局域网 NAS 全量 Docker Core | 实验性 **瘦网关**（`v0.3.0 --thin`）→ **NAS 全量 Docker `hm-core`** *(维护者暂未在 128 MB 真机验收，请降低预期)* | **需要** | [轨道 A](#轨道-a小米小爱音箱-pro-lx06--256-mb--128-mb-自适应免刷机部署) + [轨道 C](#轨道-cnas--服务器全量-docker-部署esp32-s3128-mb-lx06-与全屋安卓终端中枢) |
| **小米小爱 Pro (`LX06`, 128 MB · 无 NAS 不推荐)** | `open-xiaoai` 开 Root SSH，`/data ≥ 5.5 MiB` | 实验性 **纯 ASR 模式**（`--standalone-asr`）：开机仅剩 ~51 MiB 内存，极易高负载卡顿与唤醒困难 | **不需要** *(不推荐日常折腾)* | [轨道 A (LX06)](#轨道-a小米小爱音箱-pro-lx06--256-mb--128-mb-自适应免刷机部署) |
| **ESP32-S3（CHD 3.5 寸 / CubeBox 1.54 寸 / 无屏）** | USB-C 数据线 + ESP-IDF 6.1 *（或直接下载 `v0.1.1` 预编译固件）* | **NAS 全量 Docker `hm-core v0.6.0`** + **ESP32-S3 网关 `v0.1.1`**（CHD 3.5 寸支持全双工 S2S 与 `DisplayImage` 投屏） | **需要** *（或连已有音箱 Core）* | [轨道 C](#轨道-cnas--服务器全量-docker-部署esp32-s3128-mb-lx06-与全屋安卓终端中枢) + [轨道 E](#轨道-eesp32-s3-桌面智能屏与语音终端chd-35-寸--cubebox--无屏) |
| **安卓带屏音箱 / 86 屏 / 平板 / 废旧手机 / 斐讯 R1** | Android 5–16（零硬件刷机！） | **NAS / 电脑全量 Docker `hm-core v0.6.0`** + **Android 通用 APK**（`v2.6.0`：小瑞像素桌宠 + R1 按类关键词、Silero VAD `gateway_vad`、AEC 测量工具与稳定预配 R1 设备 id） | **需要** *(或仅管理模式连音箱 Core)* | [轨道 C](#轨道-cnas--服务器全量-docker-部署esp32-s3128-mb-lx06-与全屋安卓终端中枢) + [轨道 D](#轨道-dandroid-通用终端带屏音箱--86-墙面屏--平板--废旧安卓手机) |
| **斐讯 R1（单机独立 · 零 NAS）** | 原厂 R1 开 ADB over Wi-Fi + 伴侣 APK | **全合一节点**：`companion/android-core` 伴侣 APK——`libhmcore.so`（`hm-core`）+ Android 网关回环 `:8932` + Web 控制台 `:8930`，自动套用 `phicomm-r1` 低内存档案 | **不需要**（100% 设备本机运行） | [轨道 F (R1 / 安卓单机独立)](#轨道-f斐讯-r1--安卓单机独立伴侣核心companionandroid-core--零-nas-全合一节点) |
| **闲置安卓手机 / 平板 / 86 屏（单机独立 · 零 NAS）** | Android 5.1+ 与伴侣 APK | **全合一节点**：同一 `companion/android-core` 伴侣 APK（`generic-android` 档案） | **不需要**（100% 设备本机运行） | [轨道 F](#轨道-f斐讯-r1--安卓单机独立伴侣核心companionandroid-core--零-nas-全合一节点) |

> [!WARNING]
> **关于 128 MB 批次小米 LX06（`MemTotal < 180,000 kB`）的如实说明（请降低预期）**：
> 维护者手头目前只有并长期验收了 **256 MB 批次 LX06**，**所有 128 MB 模式目前均属实验性支持，尚未经过 128 MB 真机压测与验收**。128 MB 批次跑完原厂小爱服务后可用内存仅剩约 **51 MiB**；已有 128 MB 真机社区用户反馈，在保留原厂小爱共存的情况下容易出现 **卡顿、CPU load 严重过载、内存吃紧、唤醒困难（甚至连原厂“小爱同学”都变难唤醒）**。
> - **无 NAS 单机模式（`--standalone-asr`）不推荐日常使用**：`/tmp` 是内存盘，解包 `hm-core`（~13.6 MiB）+ 运行态会把剩余内存压到极限，容易触发闪存反复换页导致卡死；仅保留作实验参考。
> - **有 NAS 瘦网关模式（`--thin`）属实验性**：虽然音箱端内存占用低得多，但当前网关仍与原厂小爱共用麦克风且待机期默认运行实时采音/AEC、缺少本机 KWS，流畅度与唤醒体验仍明显不如 256 MB 批次。
> - **务实建议**：想体验稳定顺滑的 LX06 双唤醒，**强烈建议使用 256 MB 批次**；如果手头只有 128 MB 且不想折腾调优，用闲置安卓手机 / 平板 / 86 墙面屏跑 **Android APK（`v2.5.0`）+ NAS Docker Core** 体验会好得多（已装到 128 MB LX06 随时可执行 `rm -rf /data/hm /data/init.sh && reboot` 一键恢复纯原厂）。

---

## 小米小爱音箱 Pro (`LX06`) 核心亮点（256 MB / 128 MB 自适应）

通过 **[yes999zc/home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux)** 部署时，守护进程自动读取 `/proc/meminfo` 的 `MemTotal` 内存容量，自动适配小米出厂的两种硬件批次：

1. **已实机验收的 256 MB 独立全本体 / 实验性 128 MB 双方案**
   - **256 MB 批次（`MemTotal >= 180,000 kB`，主力已验收型号）**：主包（`<= 6.0 MiB`）存放于 `/data/hm`，开机自动解压进 `120.9 MiB` `/tmp` 内存盘，本机独立运行 `hm-core --slim`、`:8930` 控制台、`hm-gateway` 与离线 `hm-kws`（自动采用实机标定的 `0.20 / 2.50` 灵敏度）。
   - **128 MB 小内存批次（`MemTotal < 180,000 kB`，`/tmp` 约 59 MB — 实验性，请降低预期）**：
     - **有 NAS 瘦网关（`--thin`，实验性）**：默认自动进入瘦网关模式（`hm-lx06-thin.tar.xz` 仅 ~607 KB），连接局域网 **NAS / 服务器全量 Docker `hm-core`**。无本机 KWS 且尚未在 128 MB 真机完成负载优化，共存期可能与原厂小爱争抢 CPU 或影响唤醒。
     - **无 NAS 单机纯 ASR（`--standalone-asr`，实验性 / 不推荐日常使用）**：跳过本地 `hm-kws`，在本机跑 `hm-core --slim`（`HM_VOICE_EVENTS=0`）+ `hm-gateway` 走能量 VAD + 云端 ASR 唤醒。因 `/tmp` 占物理内存且原厂小爱后仅剩 ~51 MiB 可用，真机极易内存吃紧、load 过载和唤醒困难，仅作实验尝鲜，不建议当作主力。
2. **不伤害原厂系统（双系统无损共存，零变砖风险）**
   - 原厂只读 SquashFS 分区 `mtd4 / mtd5` **0 字节修改**；随时执行 `rm -rf /data/hm /data/init.sh && reboot` 一键恢复纯原厂小爱。
3. **唤醒词直切双系统（256 MB 双唤醒）**
   - 喊 **“小爱同学”** → 原厂小爱应答（米家蓝牙网关、原厂闹钟照常可用）；
   - 喊 **自定义唤醒词（默认“你好小瑞”，也可改为“你好高达”等）** → 小瑞 Home Mate 大模型与 Home Assistant 状态回读应答；
   - 说 **“切换小爱”** 或长按播放/暂停键 1.5 秒 → 立即退场交还或切换原厂独占模式。

---

## 实机界面展示：Android 通用端 + Web 控制台

### Android 通用客户端与语音网关（`v2.3.10+` · 4:3 与 1:1 自适应实机截图）

同一个 APK 自动适配手机、废旧手机改造、4 寸 86 墙面屏（`1:1`）及带屏音箱/平板（`4:3`），内置 Sherpa-ONNX JNI 离线唤醒、播中 PBFDAF 回声消除打断、右上角完整对话历史与首页底部字幕条同步一键清空、全屋多房间切控、后台防杀与 GitHub Releases 自动更新：

<table>
  <tr>
    <td width="50%">
      <img src="docs/assets/android-zh-voice-history-4x3.png" alt="Android 语音首页与统一对话历史清空 (4:3)" />
      <p align="center"><strong>1. 语音主页与统一对话记录清空（手机端 · 4:3）</strong><br>3D 粒子星云球、底部实时字幕条与右上角完整历史面板联动，一键清空当前与归档记录</p>
    </td>
    <td width="50%">
      <img src="docs/assets/android-zh-rooms-settings-4x3.png" alt="Android 全屋设备管理与设置页 (4:3)" />
      <p align="center"><strong>2. 全屋多房间控播与系统设置（手机端 · 4:3）</strong><br>多核心自由切换、86 墙面屏 Kiosk 桌面常驻、后台防杀管理与 GitHub 自动更新</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/assets/android-zh-display-4x3.png" alt="Android 带屏音箱与平板自适应布局 (4:3)" />
      <p align="center"><strong>3. 带屏音箱 / 平板横屏自适应（原生 4:3）</strong><br>自动切换左侧导航栏，适配安卓带屏音箱、桌面支架平板与床头时钟形态</p>
    </td>
    <td width="50%">
      <img src="docs/assets/android-zh-panel86-1x1.png" alt="Android 4寸86墙面控制面板自适应布局 (1:1)" />
      <p align="center"><strong>4. 4 寸 86 墙面控制面板自适应（原生 1:1）</strong><br>紧凑方屏排布 + 可选 Kiosk Launcher 常驻，闲置墙面屏一秒接入全屋语音</p>
    </td>
  </tr>
</table>

### 内置 Web 管理控制台（默认浅色主题 · `http://<核心IP>:8930`）

每台音箱或 NAS Docker Core 均在 `:8930` 提供响应式 Vue 3 控制台（支持浅/深主题与中英双语切换）：

<table>
  <tr>
    <td width="50%">
      <img src="docs/assets/lx06-status-light.png" alt="状态总览 (/status)" />
      <p align="center"><strong>1. 状态总览 (<code>/status</code>)</strong><br>三大服务就绪检查、设备在线代次、麦克风收音状态与朗读节目进度</p>
    </td>
    <td width="50%">
      <img src="docs/assets/lx06-interaction-light.png" alt="唤醒与连续对话 (/interaction)" />
      <p align="center"><strong>2. 唤醒与连续对话 (<code>/interaction</code>)</strong><br>自定义唤醒词、分家族灵敏度、9 秒免唤醒追问窗口与本地退出词</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/assets/lx06-devices-light.png" alt="硬件与音频门控 (/devices)" />
      <p align="center"><strong>3. 硬件与音频门控 (<code>/devices</code>)</strong><br>硬件状态、房间分组、Silero VAD 门限与播后盲窗</p>
    </td>
    <td width="50%">
      <img src="docs/assets/lx06-eq-vad-light.png" alt="硬件声学均衡曲线 (/devices)" />
      <p align="center"><strong>4. 硬件声学均衡曲线 (<code>/devices</code>)</strong><br>LX06 专属 3 段低音防破音 EQ 与 Dot2 专属 EchoMuse 曲线</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/assets/console-services-light.png" alt="对话模型与家庭主脑 (/services)" />
      <p align="center"><strong>5. 对话模型、语音服务与家庭主脑 (<code>/services</code>)</strong><br>主备大模型（DeepSeek / GLM）、Qwen3-ASR、火山 TTS 与家庭主脑 Agent 配置</p>
    </td>
    <td width="50%">
      <img src="docs/assets/console-ha-readback-light.png" alt="Home Assistant 状态回读闭环 (/tools)" />
      <p align="center"><strong>6. Home Assistant 状态回读闭环 (<code>/tools</code>)</strong><br>自动发现暴露实体，每次控家强制写后真实状态回读</p>
    </td>
  </tr>
</table>

---

## 分机型安装方案 & AI 编程助手部署话术（六大轨道）

### 轨道 A：小米小爱音箱 Pro (`LX06`) — 256 MB / 128 MB 自适应免刷机部署

#### 前置条件
1. **确认型号与内存批次**：黑色圆柱款**小米小爱音箱 Pro（底部铭牌 `LX06`，A113X `aarch64`）**，部署前务必通过 SSH 执行 `grep ^MemTotal /proc/meminfo` 区分 **256 MB（`>= 180,000 kB`）** 与 **128 MB（`< 180,000 kB`）**。
2. **自行开启 Root SSH**：参考社区项目 [idootop/open-xiaoai](https://github.com/idootop/open-xiaoai) 开启 22 端口 SSH 登录。
3. **如为 128 MB 批次**：有 NAS/电脑优先按下方 **轨道 C** 部署**全量 Docker `hm-core`** 配合 `--thin` 瘦网关；如**无 NAS**，可直接选用 `--standalone-asr` 单机纯 ASR 尝鲜模式（`v0.2.1` Release 已提供免编译预编译包）。

#### 手工命令（`v0.2.1` 支持免 Rust 编译直接下载成品包，含 Issue #13 播歌唤醒修复）
```bash
git clone https://github.com/yes999zc/home-mate-gateway-linux.git
cd home-mate-gateway-linux

# 情况 A1：256 MB 批次（100% 音箱本体双唤醒）
./tools/pack_lx06_bundle.sh
python3 -m http.server 18089 --directory build/lx06 &
./deploy/lx06/install-lx06.sh --device-ip 192.168.1.50 --kws-url http://192.168.1.10:18089/hm-kws-lx06.tar.xz

# 情况 A2：128 MB 小内存批次 + 有 NAS（推荐，免编译下载瘦网关包直连 NAS 全量 Docker Core）
mkdir -p build/lx06 && for f in hm-lx06-thin.tar.xz hm-lx06-thin.sha256 init.sh unxz SHA256SUMS.txt; do
  curl -fL "https://github.com/yes999zc/home-mate-gateway-linux/releases/download/v0.2.1/$f" -o "build/lx06/$f"
done && chmod +x build/lx06/init.sh build/lx06/unxz
./deploy/lx06/install-lx06.sh --thin --device-ip 192.168.1.50 --core-addr 192.168.1.10:8932 --device-id lx06-living --core-token "<TOKEN>"

# 情况 A3：128 MB 小内存批次 + 无 NAS（单机纯 ASR 尝鲜，免编译下载主包，不跑本地 KWS）
mkdir -p build/lx06 && for f in hm-bundle.tar.xz hm-bundle.sha256 init.sh unxz SHA256SUMS.txt; do
  curl -fL "https://github.com/yes999zc/home-mate-gateway-linux/releases/download/v0.2.1/$f" -o "build/lx06/$f"
done && chmod +x build/lx06/init.sh build/lx06/unxz
./deploy/lx06/install-lx06.sh --standalone-asr --device-ip 192.168.1.50 --device-id lx06-standalone
```

#### 让 AI 编程助手一键自适应部署 LX06（自动判断 256 MB / 128 MB 三模式）
复制以下话术给 **Claude Code / Cursor / Codex / Antigravity**（**请先将示例 IP `192.168.1.50` 和 `192.168.1.10` 替换为你家真实局域网 IP；如果没有 NAS 可注明“无 NAS”**）：
```text
请帮我将 Home Mate · 小瑞部署到我的小米小爱音箱 Pro（型号 LX06，已通过 open-xiaoai 开启 root SSH）：
【请先替换下方示例 IP 为你的真实局域网 IP】
- 音箱 SSH 地址：root@192.168.1.50
- 局域网 NAS / 电脑 IP：192.168.1.10（如果我没有常开 NAS，请改走 128 MB 无 NAS 单机纯 ASR 模式）

请严格遵守以下安全与自适应步骤：
1. 严禁修改原厂只读 SquashFS 分区（mtd4 / mtd5），仅使用方案 A（/data/hm 与 /data/init.sh）。
2. 克隆 https://github.com/yes999zc/home-mate-gateway-linux.git（如部署 256 MB 自行编译或 NAS Docker，请平级克隆 https://github.com/yes999zc/home-mate.git）。
3. SSH 登录 root@<音箱IP> 检查 `uname -m`、`grep ^MemTotal /proc/meminfo` 与 `df -k /data /tmp`，根据实测内存自动分流：
   - 若 MemTotal >= 180000 kB（256 MB 批次 → 音箱本体双唤醒）：
     a) 确认 /data 剩余 >= 6000 KB，执行 `./tools/pack_lx06_bundle.sh` 打包，并用 HTTP 在 <托管机IP>:18089 托管 build/lx06/（验证 hm-kws-lx06.tar.xz 返回 200）。
     b) 执行 `./deploy/lx06/install-lx06.sh --device-ip <音箱IP> --kws-url http://<托管机IP>:18089/hm-kws-lx06.tar.xz`。
     c) 验证音箱 `hm-core`、`hm-gateway`、`hm-kws` 运行正常、`http://<音箱IP>:8930` 返回 200、`/api/v0/mode` 中 LX06 灵敏度为 `0.20 / 2.50`。
   - 若 MemTotal < 180000 kB（128 MB 批次，可直接从 `home-mate-gateway-linux` 最新 Release `v0.0.54+` 下载免编译成品包到 `build/lx06/` 并校验 `SHA256SUMS.txt`）：
     * 【优先·有 NAS → 瘦网关模式】：
       a) 先在 NAS（<托管机IP>）部署 `yes999zc/home-mate` 的**标准全量版 Docker `hm-core`**（不要用 `--slim`，开启 `HM_GATEWAY_ALLOW_LAN=1` 并配对管理员令牌）。
       b) 下载 `hm-lx06-thin.tar.xz`、`hm-lx06-thin.sha256`、`init.sh`、`unxz`，执行 `./deploy/lx06/install-lx06.sh --thin --device-ip <音箱IP> --core-addr <托管机IP>:8932 --core-token "<令牌>"`。
       c) 验证音箱上**只运行 `hm-gateway`** 且在 `http://<托管机IP>:8930` 显示在线。
     * 【无 NAS 尝鲜 → 本机纯 ASR 模式】：
       a) 确认 /data 剩余 >= 5500 KB，下载 `hm-bundle.tar.xz`、`hm-bundle.sha256`、`init.sh`、`unxz`。
       b) 执行 `./deploy/lx06/install-lx06.sh --standalone-asr --device-ip <音箱IP>`。
       c) 验证音箱仅运行 `hm-core`（含 `HM_VOICE_EVENTS=0`）与 `hm-gateway`（无 `hm-kws`）、`/tmp` 占用 < 45%、且 `http://<音箱IP>:8930` 返回 200。
     * 【可选进阶（128 MB 无 KWS 模式下“喊小爱同学打断放歌”）】：默认版本为保 256 MB 稳定会在小瑞放歌时暂停原厂 `pns`；若我希望无 KWS 模式下喊“小爱同学”即可直接打断小瑞播放，可帮我在 `home-mate-gateway-linux` 的 `crates/gateway/src/firmware/lx06_vendor.rs`（`wants_pns` 的 `!local_kws_enabled` 分支及 `instruction.log` 原厂唤醒触发停播）做本地定制并用 `./tools/build_firmware_lx06.sh` 重编。
4. 严禁将任何真实 IP、Token 或密钥提交到 Git；生成的家庭令牌请保存至 `~/.home-mate/`（权限 0600）。
```

---

### 轨道 B：亚马逊 Echo Dot 2 (`RS03QR` / `AEOBC`) — 从原厂到开口对话完整指南

#### 前置三步（`emOS` 到底从哪里来？）
Home Mate 在 Echo Dot 2 上 **100% 本机独立运行**，底层依托的是上游开源项目 **[`wilbowes/EchoMuse`](https://github.com/wilbowes/EchoMuse)** 打造的 **`emOS`** 轻量 Linux 系统层——它完整保留了 Dot 2 原厂的 MediaTek 3.18 内核与 7 麦/3.5mm 音频驱动，同时彻底剥离了臃肿的亚马逊 FireOS/Android 用户态。

1. **步骤 0 — 通过 `firebreak` (`amonet`) 解锁 Bootrom**：
   - **切记：原厂未解锁的 Echo Dot 2 解锁前切勿在 Alexa App 里联网升级高版本固件！**
   - 用 Micro-USB 数据线连接电脑，按 **[`yes999zc/firebreak`](https://github.com/yes999zc/firebreak)** 执行 `uvx firebreak@latest` 完成一次性 Bootrom 解锁，并**妥善留存备份下来的原厂 `p10` 分区镜像**。
2. **步骤 1 — 从上游 `wilbowes/EchoMuse` 刷入 `emOS` 音频底座**：
   - 克隆上游 **[`wilbowes/EchoMuse`](https://github.com/wilbowes/EchoMuse)**，按照仓库根目录 **[`SETUP.md`](https://github.com/wilbowes/EchoMuse/blob/main/SETUP.md)** 与 **[`emos/`](https://github.com/wilbowes/EchoMuse/tree/main/emos)** 的向导（`emos-v0.10+`），用你这台音箱自己的原厂内核/DTB 打包并刷入 **`emOS`**。*（`emOS` 并非单行道，在串口执行 `/init recovery` 随时可退回 TWRP。）*
3. **步骤 2 — USB 串口执行 `em-wifi` 连上家庭 Wi-Fi**：
   - 用 Micro-USB 线连上电脑，打开串口控制台（macOS 为 `/dev/cu.usbmodem*`，Linux 为 `/dev/ttyACM*`），确认 `cat /etc/os-release` 返回 `ID=emos`，执行 **`em-wifi`** 选好家里 Wi-Fi 并记下分配到的局域网 IP。

#### 步骤 3 — 首次构建、生成自签名 Release 包与 Bootstrap 种子包
> **宿主机交叉编译前置依赖（macOS / Linux 均支持）**：Rust（`rustup target add aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf` 与 `rustup component add llvm-tools` / `rust-lld`）、`zig` + `cargo-zigbuild`、Node.js 20+、Python 3 + `pyserial`，以及通过 `home-mate-gateway-linux/kws/build.sh` + `kws/assemble.sh` 准备好的 Sherpa-ONNX aarch64 KWS 侧车包（`~/.home-mate/kws-build/bundle`）。

将两个仓库克隆到**平级目录**（`hm-provision.sh` 与 `build_bootstrap.py` 会自动探测同级的 `../home-mate-gateway-linux`）：
```bash
git clone https://github.com/yes999zc/home-mate.git
git clone https://github.com/yes999zc/home-mate-gateway-linux.git
cd home-mate

# 1. 生成你自己的 Ed25519 签名密钥对（存于 Git 之外），并将你的公钥编入 hm-release：
cargo build -p hm-release
./target/debug/hm-release keygen --out ~/.home-mate/signing/release-signing-key.hex
./target/debug/hm-release pubkey --key ~/.home-mate/signing/release-signing-key.hex > deploy/release/release-pubkey.hex
./tools/build_release.sh             # 编译内置你公钥的 aarch64 静态 hm-release
cargo build -p hm-release            # 同步更新宿主机验签工具

# 2. 编译全量 hm-core (aarch64)、Vue 3 控制台与 Dot 2 网关 (armv7，切勿直接手打裸 cargo zigbuild！)：
./tools/build_core.sh
(cd web && npm install && npm run build)
(cd ../home-mate-gateway-linux && ./tools/build_firmware.sh)

# 3. 组装并签名 home-mate-release.tar（完整细则见 deploy/release/README.md）：
VER=$(date +%Y.%m.%d)-1
REL="build/release-$VER"
mkdir -p "$REL/components/model"
cp target/aarch64-unknown-linux-musl/release/hm-core "$REL/components/core-aarch64"
cp ../home-mate-gateway-linux/target/armv7-unknown-linux-musleabihf/release/home-mate-device-gateway "$REL/components/firmware-armv7"
cp -a web/dist "$REL/components/web"
# 下载经过 SHA-256 锁定审计的 Silero VAD v4 16 kHz 模型（643,854 B）：
curl -fL https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx \
  -o "$REL/components/model/silero_vad.onnx"
./target/debug/hm-release pack --dir "$REL" --out "build/release/home-mate-release-$VER" \
  --serial 1 --version "$VER" --key ~/.home-mate/signing/release-signing-key.hex \
  --model AEOBC --profile dot2d-emos --firmware-min 0.0.44 --firmware-max 0.9.99

# 4. 生成单机 bootstrap 种子包（需准备好 ~/.home-mate/kws-build/bundle 下的 Sherpa-ONNX KWS 侧车；
#    家里第一台全新 Dot 2 尚未配 TTS 时，附加 --allow-empty-wake-acks）：
python3 tools/build_bootstrap.py \
  --device-id dot2-living \
  --release "build/release/home-mate-release-$VER.tar" \
  --allow-empty-wake-acks
```

#### 步骤 4 — 一键串口刷入与激活（`tools/hm-provision.sh`）
```bash
# 1. 只读预检（不写入设备任何字节）：
./tools/hm-provision.sh --device-id dot2-living \
  --seed "build/bootstrap/home-mate-bootstrap-dot2-living-$VER.tar.gz" \
  --release "build/release/home-mate-release-$VER.tar" \
  --serial /dev/cu.usbmodem8401 --ip 192.168.1.73 \
  --wake-word 你好小智 --dry-run

# 2. 去掉 --dry-run 正式执行安装、Ed25519 签名激活（健康自检）与令牌配对：
./tools/hm-provision.sh --device-id dot2-living \
  --seed "build/bootstrap/home-mate-bootstrap-dot2-living-$VER.tar.gz" \
  --release "build/release/home-mate-release-$VER.tar" \
  --serial /dev/cu.usbmodem8401 --ip 192.168.1.73 \
  --wake-word 你好小智
```
*（完成后打开 `http://<Dot2_IP>:8930` 填入 LLM / ASR / TTS 与 Home Assistant，`hm-core` 会在保存 TTS 后自动合成唤醒应答音；多台 Dot 2 声学参数请单台独立标定，切勿跨机复制。）*

#### 让 AI 编程助手端到端代你完成 Echo Dot 2 部署（从原厂解锁 / emOS 到开口对话）
```text
请帮我将 Home Mate 部署到我的亚马逊 Echo Dot 2（第二代，型号 RS03QR / AEOBC）：
【请先替换下方示例信息为你的实际情况】
- 当前音箱状态：<原厂未解锁 / 已用 firebreak 解锁 / 已刷好 emOS 并联网>
- USB 串口设备：/dev/cu.usbmodem8401（或让 AI 执行 `ls /dev/cu.usbmodem* /dev/ttyACM*` 自动查找）
- 音箱局域网 IP：192.168.1.73（emOS 执行 em-wifi 后获得的 IP）
- 期望节点 ID 与唤醒词：dot2-living / 你好小智（可按需改为任意中/英文唤醒词）
- （可选）家里已配好的参考节点 IP：无

请严格按以下全流程安全执行：
1. 前置检查（需人工交互确认，严禁未经我允许自动刷写 p10）：
   - 若尚未解锁：先引导我用 `https://github.com/yes999zc/firebreak`（`uvx firebreak@latest`）通过 Micro-USB 解锁 Bootrom，并妥善保存原厂 `p10` 备份。
   - 若尚未刷入 emOS：引导我克隆上游 `https://github.com/wilbowes/EchoMuse`，按其 `emos/` 目录向导（`emos-v0.10+`）用本机内核刷入 emOS 底座，并在 USB 串口运行 `em-wifi` 联网，直到 `cat /etc/os-release` 返回 `ID=emos` 且拿到局域网 IP。
2. 将 `https://github.com/yes999zc/home-mate.git` 与 `https://github.com/yes999zc/home-mate-gateway-linux.git` 克隆到平级目录（`hm-provision.sh` 与 `build_bootstrap.py` 会自动探测同级的 `../home-mate-gateway-linux`）。
3. 构建与自签名打包（参考 `deploy/release/README.md`）：
   - 在 Git 之外生成我自己的 Ed25519 密钥 `~/.home-mate/signing/release-signing-key.hex`（chmod 600），将公钥写入 `deploy/release/release-pubkey.hex` 后编译 `hm-release`（`./tools/build_release.sh` + `cargo build -p hm-release`）。
   - 编译全量 `hm-core`（`./tools/build_core.sh`）、前端 `web/dist`，以及在 `home-mate-gateway-linux` 里用 `./tools/build_firmware.sh` 编译 Dot 2 网关（严禁直接跑裸 `cargo zigbuild`！）。
   - 用 `hm-release pack` 打出签名 `home-mate-release.tar`，准备好 `~/.home-mate/kws-build/bundle` 侧车包后，运行 `python3 tools/build_bootstrap.py --device-id dot2-living --release <tar> --allow-empty-wake-acks` 生成种子包。
4. 串口安全部署：
   - 先加 `--dry-run` 预检 `./tools/hm-provision.sh`，向我展示串口 `ID=emos`、`/data/emos/sockets` 与将要执行的操作。
   - 经我确认后去掉 `--dry-run` 正式刷入激活，验证健康自检、将令牌保存至 `~/.home-mate/dot2-living.token`（chmod 600），并确认 `http://<音箱IP>:8930` 返回 HTTP 200。
5. 严禁将任何真实 IP、Token 或签名私钥提交到 Git；切勿跨机复制其他 Dot 2 的声学标定参数。
```

---

### 轨道 C：NAS / 服务器全量 Docker 部署（ESP32-S3、128 MB LX06 与全屋安卓终端中枢）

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

### 轨道 D：Android 通用终端（带屏音箱 / 86 墙面屏 / 平板 / 废旧安卓手机）

零刷机、3 分钟把安卓带屏音箱、4 寸 86 墙面控制面板、平板、主力机或吃灰的废旧安卓手机变成 **Home Mate 远场语音终端 + 全屋中控**：

1. **按机型挑选 APK**（前往 **[yes999zc/home-mate-gateway-android](https://github.com/yes999zc/home-mate-gateway-android/releases)** 下载，`v2.6.0`）：
   - **`full-arm64`（~15 MB）**：**现代 64 位手机/平板首选**，含完整离线语音唤醒（Sherpa-ONNX JNI）。
   - **`universal`（~23 MB）**：同时内置 **64 位 + 32 位** 离线唤醒库，**32 位 86 墙面屏 / 老旧平板 / 斐讯 R1 / 不确定架构时直接选它**。
   - **`slim`（~365 KB）**：超轻量纯控端，不含本地离线唤醒库（适合纯全屋遥控、文字对话与点击语音）。
2. **连接 Core**：打开 APP 点击 **「扫描局域网」**（UDP `:8933` 自动发现）或手动输入 `<Core_IP>:8930` 与家庭令牌，即可语音互动并控制全屋房间。
3. **自动更新**：默认直连 **GitHub Releases** 按 CPU 架构自动匹配对应安装包（同时支持自定义局域网 `version.json` 更新源）。

> **没有 NAS / 不想跑 Docker？** 改用**单机独立伴侣核心**——`companion/android-core/` APK 直接在设备本体运行 `hm-core`（斐讯 R1、闲置手机、平板或 86 屏均可）。见**[轨道 F](#轨道-f斐讯-r1--安卓单机独立伴侣核心companionandroid-core--零-nas-全合一节点)**与[`docs/android-standalone-core.zh-CN.md`](docs/android-standalone-core.zh-CN.md)。

#### 让 AI 编程助手协助配置或本地编译 Android 端
```text
请帮我把 Home Mate Android 通用端（https://github.com/yes999zc/home-mate-gateway-android）接入到我局域网 192.168.1.10 的 Home Mate Core：
1. 检查 `http://192.168.1.10:8930/api/v0/auth`、确认 Core 已开启 `HM_GATEWAY_ALLOW_LAN=1` 监听 `:8932` 且开放 UDP `:8933` 发现广播。
2. 按我的设备形态推荐对应 APK（64 位手机选 `full-arm64`，32 位 86 墙面屏/老平板选 `universal`，仅遥控选 `slim`）。
3. 若需要从源码本地编译，请执行 `./tools/test_jvm.sh` 与 `./tools/build_apk.sh`（对外发布时请务必配置独立正式签名 Keystore 环境变量，不要使用调试口令证书）。
4. 安装完成后验证：App 扫描/连接到 `http://192.168.1.10:8930`（设备页显示本 Core 在线）、说一次唤醒词能触发应答、一条 Home Assistant 指令完成后有真实状态回读。绝不把真实令牌或 IP 提交到 Git。
```

---

### 轨道 E：ESP32-S3 桌面智能屏与语音终端（CHD 3.5 寸 / CubeBox / 无屏）

通过全新开源仓库 **[yes999zc/home-mate-gateway-esp32](https://github.com/yes999zc/home-mate-gateway-esp32)**（`v0.1.1`，纯 **ESP-IDF 6.1**），让 ESP32-S3 桌面终端经 Northbound v2 原生接入 `hm-core v0.6.0+`：

1. **按板型选择固件**（预编译包与 `SHA256SUMS.txt` 见 **[Releases](https://github.com/yes999zc/home-mate-gateway-esp32/releases/tag/v0.1.1)**）：
   - **`chd-esp32s3-box-lcd35`**：3.5 寸 480×320 纸墨风格桌面终端，ES7210 硬件参考 AEC、**全双工 S2S 实时语音**、WakeNet9 离线唤醒、0°/180° 自动旋转与 `DisplayImage` 投屏。
   - **`xingzhi-cube-1.54tft`**：1.54 寸 240×240 CubeBox 桌面伙伴屏，支持半双工语音与 `DisplayImage` 投屏。
   - **`esp32s3-headless`**：无屏通用 ESP32-S3 节点（编译期零 LVGL），Kconfig 可配 I2S 引脚与状态灯。
2. **编译或烧录**：
   ```bash
   git clone https://github.com/yes999zc/home-mate-gateway-esp32.git
   cd home-mate-gateway-esp32
   # 编译 CHD 3.5 寸横屏全双工终端（需 ESP-IDF 6.1）：
   idf.py -B build-chd -DSDKCONFIG=build-chd/sdkconfig \
     -DSDKCONFIG_DEFAULTS="sdkconfig.defaults;boards/chd-esp32s3-box-lcd35.defaults" \
     set-target esp32s3 build
   # 仅烧录应用与引导（保留 0x9000 NVS 配网与 0x800000 资源分区）：
   esptool.py --chip esp32s3 -p /dev/cu.usbmodem* write_flash @build-chd/flash_args
   ```
3. **配网与投屏**：首次启动通过 SoftAP 配网，开机即通过 UDP `:8933` 自动发现局域网 `hm-core v0.6.0+` 并直连 `:8932`；可在 Web 控制台 **DisplayImage** 卡片或调用 `POST /api/v0/devices/{id}/display/image` 直接向屏幕推送 PNG / Baseline JPEG 预览图。

#### 让 AI 编程助手协助烧录与接入 ESP32-S3 终端
```text
请帮我将我的 ESP32-S3 设备（CHD 3.5 寸屏 / Xingzhi Cube 1.54 寸 / 无屏板）刷入 https://github.com/yes999zc/home-mate-gateway-esp32（`v0.1.1`）并接入局域网 192.168.1.10 的 Home Mate Core `v0.6.0`：
1. 检查 `http://192.168.1.10:8930/api/v0/status` 确认运行 `hm-core v0.6.0+` 且开启 `HM_GATEWAY_ALLOW_LAN=1`（`:8932` 与 UDP `:8933`）。
2. 从 `yes999zc/home-mate-gateway-esp32` Release `v0.1.1` 下载对应板型的预编译固件（校验 `SHA256SUMS.txt`）或使用 ESP-IDF 6.1 按 `boards/*.defaults` 本地编译。
3. 通过 USB 烧录（切勿擦除 `0x9000` NVS 分区与 `0x800000` 资源分区），核验串口开机并连入 `192.168.1.10:8932`、CHD 3.5 寸音量上限 ≤ 65，并测试 Web 控制台 `DisplayImage` 投屏。
```

---

### 轨道 F：斐讯 R1 / 安卓单机独立伴侣核心（`companion/android-core/`） —— 零 NAS 全合一节点

不需要 NAS、不需要 Docker、也不需要解锁任何音箱：**单机独立伴侣核心** APK 把一份 Android NDK 精简编译的 `hm-core`（`libhmcore.so`）与 Web 控制台静态资源打包进一个伴侣 APK，让免 Root 的**斐讯 R1 智能音箱、闲置安卓手机、平板或 4 寸 86 墙面屏**变成自包含的全合一 Home Mate 节点——`hm-core` 与 Android 网关经回环 `127.0.0.1:8932` 互联，控制台监听 `:8930`（详见[`docs/android-standalone-core.zh-CN.md`](docs/android-standalone-core.zh-CN.md) / [English](docs/android-standalone-core.md)）：

1. **挑选伴侣 APK**（在本仓通过 `./tools/build_android_core_apk.sh` 构建）：
   - **`universal`（armeabi-v7a + arm64-v8a）**：双 ABI 开发构建，任意闲置安卓设备通用。
   - **`armeabi-v7a`**：为 32 位斐讯 R1（RK3229，512 MB 内存）定制的紧凑构建；内置 `phicomm-r1.env` 档案自动生效真实低内存调优（SQLite 小缓存/禁 mmap、2 个 Tokio 工作线程），经 `HM_PROFILE` 自动探测并在 `/api/v0/status` 暴露。
2. **安装并启动**：R1 上按文档用 `app_process` 调用 `pm install`（原厂 adbd 禁止裸 `pm install`），闲置安卓设备按普通 APK 安装即可。
3. **把内置 Android 网关指向回环**（`provision_r1.py --core-host 127.0.0.1`）：伴侣默认 `HM_GATEWAY_BIND=127.0.0.1:8932`、`HM_GATEWAY_ALLOW_LAN=0` + `HM_GATEWAY_LOCK_LOOPBACK=1`——即便配对家庭令牌后网关仍严格锁定回环（如需局域网接入可用「允许局域网网关」开关显式放开）。
4. **配置**：浏览器打开 `http://<R1_IP>:8930/` 配置 ASR / LLM / TTS——节点即可独立完成唤醒、对话与 Home Assistant 控家。
5. **开机自启**：前台 `CoreHostService` + `CoreBootReceiver` 从 `nativeLibraryDir` 直接执行 `libhmcore.so` 并监督守护，数据存应用私有目录；`rustls` + `webpki-roots` 保证 Android 5.1 过期系统 CA 下现代 TLS 依旧可用。

#### 让 AI 编程助手部署 R1 单机独立伴侣核心
```text
请帮我把 Home Mate 单机独立伴侣核心（https://github.com/yes999zc/home-mate 的 companion/android-core/）部署到我的斐讯 R1 音箱（192.168.1.60，ADB over Wi-Fi 可达，原厂固件，未 Root）：
1. 从 https://github.com/yes999zc/home-mate 克隆源码构建伴侣 APK：`./tools/build_android_core_apk.sh --abi armeabi-v7a`（闲置手机/平板用 --abi universal），并核验输出的 SHA256SUMS.txt。
2. 在 R1 上安装 APK（按 docs/android-standalone-core.zh-CN.md 的 app_process `pm install` 变通方式），并启动 homes.mymate.core/.CoreMainActivity。
3. 把设备内置 Android 网关指向回环：python3 ../home-mate-gateway-android/tools/provision_r1.py --ip <R1_IP> --skip-install --skip-prep --no-verify --core-host 127.0.0.1 --room "书房"。
4. 验证 http://<R1_IP>:8930/ 可打开、/api/v0/status 显示 "profile":"phicomm-r1" 且网关已连上 127.0.0.1:8932，然后引导我配置 ASR/LLM/TTS。
5. 绝不解锁回环网关锁、绝不提交真实令牌/签名证书；除非我明确要求开启「允许局域网网关」，伴侣核心保持本地全合一节点形态。
```

---

## 首次控制台配置：LLM / ASR / TTS 与唤醒词速查

不需要 NAS、不需要 Docker、也不需要解锁任何音箱：**单机独立伴侣核心** APK 把一份 Android NDK 精简编译的 `hm-core`（`libhmcore.so`）与 Web 控制台静态资源打包进一个伴侣 APK，让免 Root 的**斐讯 R1 智能音箱、闲置安卓手机、平板或 4 寸 86 墙面屏**变成自包含的全合一 Home Mate 节点——`hm-core` 与 Android 网关经回环 `127.0.0.1:8932` 互联，控制台监听 `:8930`（详见[`docs/android-standalone-core.zh-CN.md`](docs/android-standalone-core.zh-CN.md) / [English](docs/android-standalone-core.md)）：

1. **挑选伴侣 APK**（预编译伴侣 APK 随即将发布的 `v0.6.0` 提供；`./tools/build_android_core_apk.sh` 构建脚本随 `v0.6.0` 一并发布，`companion/android-core/` 源码现已在本仓）：
   - **`universal`（armeabi-v7a + arm64-v8a）**：双 ABI 开发构建，任意闲置安卓设备通用。
   - **`armeabi-v7a`**：为 32 位斐讯 R1（RK3229，512 MB 内存）定制的紧凑构建；内置 `phicomm-r1.env` 档案自动生效真实低内存调优（SQLite 小缓存/禁 mmap、2 个 Tokio 工作线程），经 `HM_PROFILE` 自动探测并在 `/api/v0/status` 暴露。
2. **安装并启动**：R1 首次安装走 **ADB over Wi-Fi**，并按文档用 `app_process` 调用 `pm install`（原厂 adbd 禁止裸 `pm install`），闲置安卓设备按普通 APK 安装即可。
3. **把内置 Android 网关指向回环**（`provision_r1.py --core-host 127.0.0.1`，该工具由网关仓随即将发布的 `v2.6.0` 提供）：伴侣默认 `HM_GATEWAY_BIND=127.0.0.1:8932`、`HM_GATEWAY_ALLOW_LAN=0` + `HM_GATEWAY_LOCK_LOOPBACK=1`——即便配对家庭令牌后网关仍严格锁定回环（如需局域网接入可用「允许局域网网关」开关显式放开）。
4. **配置**：浏览器打开 `http://<R1_IP>:8930/` 配置 ASR / LLM / TTS——节点即可独立完成唤醒、对话与 Home Assistant 控家。
5. **开机自启**：前台 `CoreHostService` + `CoreBootReceiver` 从 `nativeLibraryDir` 直接执行 `libhmcore.so` 并监督守护，数据存应用私有目录；`rustls` + `webpki-roots` 保证 Android 5.1 过期系统 CA 下现代 TLS 依旧可用。

#### R1 常规安装全流程（端到端，`tools/provision_r1.py`）

R1 的常规安装只需一条命令脚本：**[yes999zc/home-mate-gateway-android](https://github.com/yes999zc/home-mate-gateway-android)** 仓库的 `tools/provision_r1.py`（随即将发布的 `v2.6.0` 提供——在此之前请按 [`docs/android-standalone-core.zh-CN.md`](docs/android-standalone-core.zh-CN.md) 中的手动 `app_process` 步骤操作）。脚本会安装**两个 APK**——单机伴侣核心（`homes.mymate.core`）与 Android 网关（`homes.mymate.gateway`）——并把网关配对到设备本体的 Core：

1. **前置条件**：
   - 一台**原厂、未 Root 的斐讯 R1**，已在 R1 设置（网络/开发者选项）里开启 **ADB over Wi-Fi**，并与电脑同一局域网。
   - 一台装有 `adb`（Android platform-tools）的 Mac/PC，`adb version` 可用。
   - 本地准备好两个 APK 文件：**伴侣核心**（`companion/android-core/`，`armeabi-v7a`，用 `./tools/build_android_core_apk.sh --abi armeabi-v7a` 自行编译；源码已在本仓，构建脚本与预编译 APK 随即将发布的 `v0.6.0` 提供）与 **Android 网关**（`universal`，从网关仓下载或自行编译）。
2. **连接**：`adb connect <R1_IP>:5555`（R1 的 ADB over Wi-Fi 端口），用 `adb devices -l` 确认设备在线。
3. **执行脚本**：`python3 tools/provision_r1.py --ip <R1_IP> --device-id r1-study --core-host 127.0.0.1 --room "书房"`（按 `v2.6.0` 的 R1 指南把脚本指向你的两个 APK 文件）。脚本随后按顺序执行：
   - **装前卫生检查**：清理 `/data/local/tmp` 里的旧版 Home Mate APK、强制停止 `homes.mymate.core` 与 `homes.mymate.gateway`，并检查 `/data` 剩余空间（`df`）。
   - **局域网 HTTP 拉取 APK——不做大文件 `adb push`**：脚本把两个 APK 通过局域网 HTTP 提供下载，并推送一个内置的小体积 **downloader DEX** 到 R1，由它自行拉取 APK（原厂 R1 `adbd` 处理大文件推送容易失败）。
   - **后台分离式安装 + 轮询结果**：经 `app_process` 调用 `pm install`（原厂 R1 `adbd` 禁止裸 `pm install`）后台执行，并轮询直到拿到安装结果。**上一次安装仍在进行时，绝不重复下发 `pm install`。**
   - **开机自启**：`CoreBootReceiver` + 前台 `CoreHostService` 立即拉起节点，并在每次重启后自动运行。
   - **版本回读**：查询两个包（`homes.mymate.core` / `homes.mymate.gateway`）并校验已安装版本与你提供的 APK 一致。
   - **稳定设备 id**：`--device-id r1-study` 写入系统 settings 存储，重装也不丢（不再产生孤儿 `android-rk322x-box-*` 设备行）。
4. **验证与配置**：浏览器打开 `http://<R1_IP>:8930/`——`/api/v0/status` 应显示 `"profile":"phicomm-r1"` 且网关已连上回环 `127.0.0.1:8932`——然后按下文**首次控制台配置**完成 ASR / LLM / TTS（与 Home Assistant）配置。

#### 让 AI 编程助手部署 R1 单机独立伴侣核心
```text
请帮我把 Home Mate 单机独立伴侣核心部署到我的斐讯 R1 音箱：
【请先替换下方示例信息为你的实际情况】
- R1 局域网 IP：192.168.1.60（原厂固件，未 Root，已在 R1 设置里开启 ADB over Wi-Fi）
- adb：电脑已装 Android platform-tools（`adb version` 可用），电脑与 R1 同一局域网
- APK 文件：伴侣核心 APK（companion/android-core，armeabi-v7a）+ Android 网关 APK（universal），从源码编译或下载 Release 产物（预编译 APK 随即将发布的 Core v0.6.0 / 网关 v2.6.0 提供）
- 期望设备 id 与房间：r1-study / "书房"
- 部署形态：单机独立全合一——网关经回环 127.0.0.1:8932 配对设备本体的 Core

请严格按以下全流程安全执行：
1. 预检：执行 `adb connect 192.168.1.60:5555`，确认 `adb devices -l` 里出现该设备（斐讯 R1 / RK3229），并用 `adb -s 192.168.1.60:5555 shell df -k /data` 检查剩余空间。严禁刷机、解锁、Root——本流程只安装普通 APK。
2. 用官方脚本安装与配机：执行 `python3 ../home-mate-gateway-android/tools/provision_r1.py --ip 192.168.1.60 --device-id r1-study --core-host 127.0.0.1 --room "书房"`（按 v2.6.0 的 R1 指南把脚本指向我的两个 APK 文件；provision_r1.py 随即将发布的网关 v2.6.0 提供——在此之前请按 docs/android-standalone-core.zh-CN.md 的手动 app_process 步骤操作）。让脚本完成装前卫生检查（清理旧 APK、强制停止 homes.mymate.core/.gateway、df /data 检查）、经内置 downloader DEX 走局域网 HTTP 拉取 APK（不做大文件 adb push）、后台 app_process `pm install` 并轮询结果。上一次 `pm install` 仍在进行时，绝不重复下发安装指令——必须先等到轮询结果。
3. 验证安装与自启：回读两个包的版本（`adb -s 192.168.1.60:5555 shell dumpsys package homes.mymate.core | grep versionName`，再对 homes.mymate.gateway 执行同样命令），确认与我提供的 APK 版本一致；将 R1 重启一次，确认节点自动拉起（CoreBootReceiver）且 `http://192.168.1.60:8930` 重新返回 HTTP 200。
4. 验证配对与身份：`curl http://192.168.1.60:8930/api/v0/status` 必须显示 `"profile":"phicomm-r1"`、网关已连上 127.0.0.1:8932、设备 id 为 `r1-study`（该 id 必须跨重装保持——绝不留下孤儿 `android-rk322x-box-*` 设备行）。
5. 引导我在 `http://192.168.1.60:8930` 完成首次配置（ASR/LLM/TTS、可选 S2S 全双工卡片、Home Assistant），并配对家庭管理员令牌（保存在 Git 之外，chmod 600）。安全规则：绝不关闭回环网关锁（`HM_GATEWAY_LOCK_LOOPBACK=1`）、绝不擅自开启「允许局域网网关」；绝不把真实 IP、令牌或签名证书提交到 Git；绝不跨 R1 复制声学标定参数；绝不刷写任何分区。
```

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
