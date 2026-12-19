<p align="center">
  <img src="docs/assets/hero-banner-en.png" alt="Home Mate · XiaoRui (小瑞) — Pure-Rust Edge Voice Brain, Multi-Gateway Ecosystem & Master Family Agent" width="100%" />
</p>

<p align="center">
  <strong>English</strong> · <a href="README.zh-CN.md"><strong>简体中文</strong></a> · <a href="https://harness.fan"><strong>Official Website (harness.fan)</strong></a>
</p>

<p align="center">
  <a href="https://harness.fan"><img src="https://img.shields.io/badge/Website-harness.fan-1f6b45?style=flat-square" alt="Website" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0-2e7d4f?style=flat-square" alt="AGPL-3.0" /></a>
  <a href="LICENSE-PROTOCOL-APACHE-2.0"><img src="https://img.shields.io/badge/Protocol_v2_Spec-Apache--2.0-245a8d?style=flat-square" alt="Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/Core-Pure_Rust_%2B_Vue_3-175536?style=flat-square" alt="Pure Rust + Vue 3" />
  <img src="https://img.shields.io/badge/Gateways-Linux_(Dot2%2FLX06)_%7C_ESP32--S3_(3.5%22%2FCube%2FHeadless)_%7C_Android_(Pet%2FPanel%2FDisplay)-364239?style=flat-square" alt="Supported Gateways" />
</p>

---

## 1. Project Overview

**Home Mate (小瑞)** is the pure-Rust successor to [rui (小瑞)](https://github.com/yes999zc/rui), built around a three-layer sovereign household voice architecture:

- **Sovereign Edge Brain (`hm-core`)**: Runs **100% on-speaker** inside ARM64 smart speakers (Echo Dot 2, 256 MB Xiaomi LX06) or unrooted Phicomm R1 / spare Android devices (`companion/android-core/`), and also runs as a **multi-room Docker hub** on a NAS or home server (`linux/amd64` + `linux/arm64`).
- **Multi-Gateway Isolation (`Northbound Protocol v2`)**: A single `hm-core` concurrently manages heterogeneous Linux, ESP32-S3, and Android endpoints with isolated sessions, per-hardware-family wake-word sensitivity, per-device audio EQ, and multi-room wake arbitration.
- **Household Master Brain Delegation (`Master Brain`)**: Fast everyday turns (wake, Q&A, music, stories, reminders, closed-loop Home Assistant control) stay at the edge; long-horizon research, briefings, and fleet checks delegate asynchronously to an optional Household Master Agent without blocking voice turns.

> [!IMPORTANT]
> **Hardware Research Disclaimer & Custom Speaker Roadmap**
> 1. **For Research & Personal Experimentation Only**: Adaptation of third-party commercial speakers (**Xiaomi AI Speaker Pro `LX06`**, **Amazon Echo Dot 2 `RS03QR`**, and **Phicomm `R1`**) in this project is provided **strictly for edge-AI architectural research, acoustic arbitration validation, and personal non-commercial experimentation**. All trademarks belong to their respective owners. This project is not affiliated with Xiaomi, Amazon, or Phicomm and **does not sell modified third-party brand-name speakers**.
> 2. **First-Party Custom Speaker Under Active Development**: We are actively engineering a **dedicated custom Home Mate (小瑞) smart speaker hardware platform** featuring an open far-field microphone array, tuned acoustic enclosure, and native sovereign Rust firmware out of the box—requiring zero third-party unlock steps.

---

## 2. Supported Devices

<p align="center">
  <img src="docs/assets/architecture-v3-en-light.png" alt="Home Mate Edge Brain, Multi-Gateway Isolation & Master Family Agent Architecture" width="100%" />
</p>

| Device / Form Factor | Deployment Mode | NAS Required? | Difficulty | Repository |
| :--- | :--- | :--- | :--- | :--- |
| **NAS / Linux / macOS / Windows Docker** | Full Docker Hub (`hm-core` + Silero VAD + Web Console `:8930`) | Self-hosted Hub | Beginner | [home-mate (v0.7.6)](https://github.com/yes999zc/home-mate/releases/latest) |
| **Phicomm R1** | Zero-compile one-click installer (`HomeMate-R1-Installer` + signed Core & Gateway APKs; or NAS split) | **No** (Zero NAS) | Beginner | [home-mate-gateway-android (v2.6.4)](https://github.com/yes999zc/home-mate-gateway-android/releases/latest) |
| **Android Phone / Tablet / 86 Wall Panel** | Zero-dependency signed APK (Android 5–16) with Pixel Pet & offline KWS | **Yes** *(or Zero-NAS dual-APK via 3.3)* | Beginner | [home-mate-gateway-android (v2.6.4)](https://github.com/yes999zc/home-mate-gateway-android/releases/latest) |
| **ESP32-S3 Displays & Headless** | CHD 3.5" / CubeBox 1.54" / Headless (`ESP-IDF 6.1`, **16 MB Flash + 8 MB OPI PSRAM**) | **Yes** | Moderate (USB flash) | [home-mate-gateway-esp32 (v0.2.1)](https://github.com/yes999zc/home-mate-gateway-esp32/releases/latest) |
| **Xiaomi AI Speaker Pro (LX06)** | **256 MB**: On-speaker dual-wake standalone<br/>**128 MB**: Experimental `--thin` gateway | 256 MB: **No**<br/>128 MB: **Yes** | Moderate (SSH unlock) | [home-mate-gateway-linux (v0.3.2)](https://github.com/yes999zc/home-mate-gateway-linux/releases/latest) |
| **Amazon Echo Dot 2 (RS03QR)** | On-speaker 512 MB standalone (`emOS` + 7-mic HW-ref AEC + A/B OTA) | **No** | Advanced (Bootrom + build) | [home-mate-gateway-linux (v0.3.2)](https://github.com/yes999zc/home-mate-gateway-linux/releases/latest) |

> Legacy single-board repos (`home-mate-gateway-dot2` and `home-mate-gateway-lx06`) have been unified into **[yes999zc/home-mate-gateway-linux](https://github.com/yes999zc/home-mate-gateway-linux)**.

---

## 3. Installation by Device (Beginner Guide + AI Assistant Setup)

> [!TIP]
> **Before You Start (3 Prerequisites for All Devices)**
> 1. **Same 2.4 GHz Home Wi-Fi**: Phicomm R1, Xiaomi LX06, and ESP32-S3 only connect to **2.4 GHz Wi-Fi** (keep PC, phone, and speakers on the same router with AP isolation disabled).
> 2. **3 Cloud API Keys Ready (or local OpenAI-compatible services)**: After installing, you will enter **LLM** (e.g. DeepSeek / OpenAI) + **ASR** (e.g. SiliconFlow / OpenAI) + **TTS** (e.g. Volcengine / SiliconFlow) in `http://<CORE_IP>:8930` (see **Section 3.9** below).
> 3. **Pick a Zero-Compile Track First**: For the smoothest start, use **Android App**, **Phicomm R1 One-Click Installer (`HomeMate-R1-Installer-v2.6.4.zip`)**, **Spare Android Dual-APK**, or **NAS Docker**.

Every supported device below includes prerequisites, step-by-step instructions, and a collapsible copy-paste guide for AI coding assistants.

### 3.1 NAS / Computer Full Docker Hub

One command starts multi-arch hm-core for ESP32-S3, Android clients, 128 MB LX06 thin nodes, and whole-home wake arbitration.

- Linux NAS (Synology / fnOS / Unraid / Ubuntu) uses --network host; macOS & Windows Docker Desktop must use explicit -p 8930/8932/8933 port mappings below (--network host stays inside the VM).
- Data folder permissions: container runs as non-root UID 1000 / GID 1001 — run chown 1000:1001 ./data on Linux (or grant read/write in NAS GUI if SQLite open fails).
- Expose 8930/tcp (Web Console), 8932/tcp (Northbound v2 gateway), and 8933/udp (LAN auto-discovery).

```bash
# Option A: Linux NAS / Server (Synology / Unraid / Ubuntu, recommended)
mkdir -p ./data && sudo chown -R 1000:1001 ./data
docker run -d --name hm-core --restart unless-stopped \
  --network host \
  -e HM_GATEWAY_ALLOW_LAN=1 \
  -v "$PWD/data:/data" \
  ghcr.io/yes999zc/home-mate:latest

# Option B: macOS / Windows Docker Desktop (port mappings instead of --network host)
mkdir -p ./data
docker run -d --name hm-core --restart unless-stopped \
  -p 8930:8930 -p 8932:8932 -p 8933:8933/udp \
  -e HM_GATEWAY_ALLOW_LAN=1 \
  -v "$PWD/data:/data" \
  ghcr.io/yes999zc/home-mate:latest

# Then open http://<HOST_IP>:8930 in your browser to set the admin password and LLM / ASR / TTS
```

<details>
<summary><strong>AI Coding Assistant Guide — NAS / Computer Full Docker Hub</strong></summary>

```text
Help me deploy the standard FULL Docker hm-core (v0.7.6) from yes999zc/home-mate on my LAN NAS/computer (<NAS_IP>):
1. Match host OS: on Linux NAS use --network host after mkdir -p ./data && sudo chown -R 1000:1001 ./data (non-root UID/GID 1000:1001); on macOS/Windows Docker Desktop use -p 8930:8930 -p 8932:8932 -p 8933:8933/udp instead of --network host.
2. Run ghcr.io/yes999zc/home-mate:latest (NEVER --slim) with HM_GATEWAY_ALLOW_LAN=1 and ./data:/data volume.
3. Verify container health and http://<NAS_IP>:8930/ returns HTTP 200.
4. Guide me to open http://<NAS_IP>:8930 in a browser, complete the first-time admin password setup, save the token outside Git, and configure LLM / ASR / TTS on the Services page.
```

</details>

### 3.2 Phicomm R1 — One-Click Setup (Standalone or NAS Split)

Zero compile, zero root, zero disassembly: unzip the R1 Installer, double-click to auto-download signed Core + Gateway APKs via 1-sec ADB pure-HTTP, with future Web-OTA upgrades.

- Connect R1 to 2.4 GHz Wi-Fi: stock 3448 firmware exposes Wi-Fi ADB :5555 automatically once online (no screen needed). If unpaired, use a Bluetooth R1 Wi-Fi provisioning mini-program while R1 blinks orange.
- PC on the same LAN with Python 3 (check Add Python to PATH on Windows) and ADB (Windows: winget install Google.PlatformTools; macOS: brew install android-platform-tools).
- Windows Firewall note: when Windows Defender prompts for Python network access, click Allow on Private & Public networks so R1 can fetch APKs over LAN HTTP.
- Two modes in one wizard: pick [1] Zero-NAS Standalone All-in-One (recommended, auto-downloads prebuilt signed APKs) or [2] Pair to existing NAS Docker Core.

```bash
# Beginner zero-compile flow:
# 1. Download & extract HomeMate-R1-Installer-v2.6.4.zip from yes999zc/home-mate-gateway-android Release v2.6.4
# 2. Windows: double-click install_r1_windows.bat (Allow Firewall); macOS: right-click -> Open install_r1_macos.command

# Or run directly via CLI (auto-downloads signed Core + Gateway APKs, zero NAS):
python3 provision_r1.py --ip <R1_IP> --device-id r1-study --core-host 127.0.0.1 --room "Study" --auto-download

# Or pair R1 to an existing NAS Docker Core (split mode):
python3 provision_r1.py --ip <R1_IP> --device-id r1-study --core-host <NAS_IP> --room "Study" --auto-download
```

<details>
<summary><strong>AI Coding Assistant Guide — Phicomm R1 — One-Click Setup (Standalone or NAS Split)</strong></summary>

```text
Help me deploy Home Mate onto my Phicomm R1 speaker (<R1_IP>, stock 3448 unrooted firmware already on 2.4 GHz Wi-Fi):
1. Download and extract HomeMate-R1-Installer-v2.6.4.zip from yes999zc/home-mate-gateway-android Release v2.6.4 (keep provision_r1.py together with firstinstall/hm-dl.dex).
2. Verify Python 3 and adb are installed (on Windows remind me to allow Python through Windows Defender Firewall; if --discover misses due to cold ARP cache, guide me to check the router client list).
3. Run the wizard (or python3 provision_r1.py --ip <R1_IP> --device-id r1-study --core-host 127.0.0.1 --room "Study" --auto-download): it auto-downloads signed HomeMate-Core-v0.7.6-android-armeabi-v7a.apk from yes999zc/home-mate v0.7.6 plus the v2.6.4 universal gateway APK, verifies SHA256SUMS.txt, pushes 25 KB hm-dl.dex, disconnects ADB on HTTP hello, and finishes over pure HTTP (never run foreground adb install -r on stock R1). For NAS split mode, pass --core-host <NAS_IP> instead.
4. Confirm exit 0 and empty adb devices; open http://<R1_IP>:8930 to set the admin password, configure LLM/ASR/TTS, and test wake-up. Never disable loopback lock or commit real tokens.
```

</details>

### 3.3 Spare Android Phone / Tablet / 86 Wall Panel (No-NAS All-in-One)

Zero compile, zero NAS, zero root: install two prebuilt signed APKs (Companion Core + Gateway) right on a spare Android phone or tablet.

- A spare Android device (Android 5–16, unrooted, 64-bit or 32-bit) plugged in on Wi-Fi.
- Download two prebuilt signed APKs directly (no compiling): (1) HomeMate-Core-v0.7.6-android-universal.apk from yes999zc/home-mate v0.7.6; (2) HomeMate-Gateway-v2.6.4-universal.apk (or full-arm64.apk) from yes999zc/home-mate-gateway-android v2.6.4.
- Whitelist both apps from Android Battery Optimization so the OS does not sleep the local voice brain.

```bash
# Zero-compile 4-step setup (directly on your spare Android device):
# 1. Download Companion Core APK from https://github.com/yes999zc/home-mate/releases/tag/v0.7.6
#    -> HomeMate-Core-v0.7.6-android-universal.apk (or armeabi-v7a.apk for 32-bit)
# 2. Download Gateway APK from https://github.com/yes999zc/home-mate-gateway-android/releases/tag/v2.6.4
#    -> HomeMate-Gateway-v2.6.4-full-arm64.apk (or universal.apk if unsure)
# 3. Install both APKs & whitelist from battery optimization; open Core first, then Gateway -> 127.0.0.1:8932
# 4. Browse http://<DEVICE_IP>:8930 to configure LLM / ASR / TTS and test wake-up
# (Developers building from source: ./tools/build_android_core_apk.sh --abi universal)
```

<details>
<summary><strong>AI Coding Assistant Guide — Spare Android Phone / Tablet / 86 Wall Panel (No-NAS All-in-One)</strong></summary>

```text
Help me turn my spare Android device (Android 5-16, unrooted) into a zero-compile, No-NAS Home Mate all-in-one node:
1. Download both prebuilt signed APKs and verify SHA256SUMS.txt:
   - Companion Core: HomeMate-Core-v0.7.6-android-universal.apk (or compact armeabi-v7a.apk for 32-bit) from yes999zc/home-mate Release v0.7.6
   - Gateway App: HomeMate-Gateway-v2.6.4-full-arm64.apk (or universal.apk for 32-bit / unsure) from yes999zc/home-mate-gateway-android Release v2.6.4
2. Install BOTH APKs on the device (allow unknown sources and disable Battery Optimization for both). Launch Home Mate Core first (binds 127.0.0.1:8932 + Console :8930, loopback-locked by default).
3. Launch Home Mate Gateway, grant Microphone permission, and point Core address to 127.0.0.1:8932.
4. Browse http://<DEVICE_IP>:8930 to set the admin password, configure LLM / ASR / TTS, and test wake-up. Never commit real tokens or IPs.
```

</details>

### 3.4 Xiaomi AI Speaker Pro (LX06)

Zero bytes touched on stock SquashFS; 256 MB auto-downloads prebuilt Release + KWS bundle in one command, 128 MB uses experimental --thin mode with NAS Core.

- Black cylinder LX06 only (check bottom label; not white L05C/L09A), with port-22 Root SSH unlocked via idootop/open-xiaoai (typically requires opening the chassis + USB-TTL UART cable).
- Host OS: install-lx06.sh is a POSIX shell script — run natively on macOS/Linux, or inside WSL / Git Bash on Windows.
- Check MemTotal over SSH: >= 180,000 kB (256 MB) is the smooth zero-compile 1-command path; < 180,000 kB (128 MB) is experimental (--thin + NAS Core; requires ASR configured to wake).

```bash
# Check LX06 RAM first (macOS/Linux, or WSL / Git Bash on Windows):
ssh root@<LX06_IP> 'grep MemTotal /proc/meminfo'

# Option 1: 256 MB batch (zero-compile: auto-downloads & verifies latest Release + KWS bundle)
./deploy/lx06/install-lx06.sh --device-ip <LX06_IP>
# (Optional: --mirror-prefix <URL>, or --kws-url http://<PC_IP>:18089/hm-kws-lx06.tar.xz for LAN hosting)

# Option 2: 128 MB batch (experimental, auto-downloads hm-lx06-thin.tar.xz -> NAS Core)
./deploy/lx06/install-lx06.sh --thin --device-ip <LX06_IP> --core-addr <NAS_IP>:8932
```

<details>
<summary><strong>AI Coding Assistant Guide — Xiaomi AI Speaker Pro (LX06)</strong></summary>

```text
Help me deploy Home Mate onto my Xiaomi AI Speaker Pro (LX06, IP <LX06_IP>, LAN NAS <NAS_IP>):
1. NEVER modify stock read-only SquashFS partitions; use Scheme A (/data/hm + /data/init.sh) only. On Windows, guide me through WSL or Git Bash.
2. Clone yes999zc/home-mate-gateway-linux (or fetch deploy/lx06/install-lx06.sh).
3. Check MemTotal in /proc/meminfo and /data free space over SSH:
   - MemTotal >= 180000 kB (256 MB): run ./deploy/lx06/install-lx06.sh --device-ip <LX06_IP> (auto-downloads & verifies latest Release hm-bundle.tar.xz, hm-kws-lx06.tar.xz & SHA256SUMS.txt; optional --mirror-prefix or --kws-url override); verify hm-core, hm-gateway, hm-kws and :8930 HTTP 200.
   - MemTotal < 180000 kB (128 MB experimental): run Full Docker Core on NAS, then run ./deploy/lx06/install-lx06.sh --thin --device-ip <LX06_IP> --core-addr <NAS_IP>:8932 (auto-downloads verified hm-lx06-thin.tar.xz), verify registration on NAS Console, and remind me ASR must be configured before wake works.
```

</details>

### 3.5 Xiaomi AI Speaker Pro (LX06) · No NAS

256 MB batch runs full standalone dual-wake; 128 MB with no NAS can only try experimental --standalone-asr (~51 MiB free RAM, expect lag; NAS or R1 recommended).

- Black cylinder LX06 with port-22 Root SSH unlocked via idootop/open-xiaoai (typically requires chassis disassembly + USB-TTL UART).
- Run install-lx06.sh natively on macOS/Linux, or inside WSL / Git Bash on Windows.
- Check MemTotal: >= 180,000 kB (256 MB) is smooth; < 180,000 kB (128 MB) with no NAS leaves only experimental --standalone-asr (requires ASR configured before wake works).

```bash
# 1. Check LX06 RAM (macOS/Linux, or WSL / Git Bash on Windows)
ssh root@<LX06_IP> 'grep MemTotal /proc/meminfo'

# 2. 256 MB batch (zero-compile 1-command auto-download of Release + KWS)
./deploy/lx06/install-lx06.sh --device-ip <LX06_IP>
# (Optional: --mirror-prefix <URL>, or --kws-url http://<PC_IP>:18089/hm-kws-lx06.tar.xz)

# 3. 128 MB no-NAS experimental mode (auto-downloads main bundle; high load, trial only)
./deploy/lx06/install-lx06.sh --standalone-asr --device-ip <LX06_IP>
```

<details>
<summary><strong>AI Coding Assistant Guide — Xiaomi AI Speaker Pro (LX06) · No NAS</strong></summary>

```text
Help me deploy Home Mate onto my Xiaomi AI Speaker Pro (LX06, IP <LX06_IP>, no always-on NAS at home):
1. NEVER modify stock read-only SquashFS partitions; use Scheme A (/data/hm + /data/init.sh) only. On Windows, guide me through WSL or Git Bash.
2. Clone yes999zc/home-mate-gateway-linux (or fetch deploy/lx06/install-lx06.sh).
3. Check MemTotal in /proc/meminfo and /data free space over SSH:
   - MemTotal >= 180000 kB (256 MB): run ./deploy/lx06/install-lx06.sh --device-ip <LX06_IP> (auto-downloads & verifies latest Release hm-bundle.tar.xz + hm-kws-lx06.tar.xz; optional --mirror-prefix or --kws-url); verify hm-core, hm-gateway, hm-kws and :8930 HTTP 200.
   - MemTotal < 180000 kB (128 MB experimental): run ./deploy/lx06/install-lx06.sh --standalone-asr --device-ip <LX06_IP> (auto-downloads verified hm-bundle.tar.xz; ~51 MiB free RAM, trial only; remind me ASR must be configured in :8930 before wake works).
4. Guide me through http://<LX06_IP>:8930 LLM/ASR/TTS setup and live wake verification. Never commit real tokens or IPs.
```

</details>

### 3.6 Amazon Echo Dot 2 (2nd Gen · Advanced)

For experienced CLI/developer users: firebreak Bootrom unlock + emOS + Rust/Zig cross-compile for 512 MB full on-speaker standalone with 7-mic HW-ref AEC & Full-Duplex S2S.

- Hardware: Echo Dot 2 (RS03QR / AEOBC) + Micro-USB data cable; never update a stock locked unit in the Alexa app first.
- Host OS: macOS or Linux with uv (for uvx firebreak@latest), Rust + cargo-zigbuild, and Node.js (to build the Web Console).
- Safety: always save your stock p10 backup during unlock, and keep Ed25519 signing keys outside Git.

```bash
# 1. Install uv and unlock stock Bootrom (back up stock p10 first)
curl -LsSf https://astral.sh/uv/install.sh | sh
uvx firebreak@latest

# 2. Build and dry-run provision onto emOS (macOS / Linux)
./tools/build_core.sh
./tools/hm-provision.sh --device-id dot2-living \
  --seed <SEED_TAR_GZ> --release <RELEASE_TAR> \
  --serial /dev/cu.usbmodem* --ip <DOT2_IP> --dry-run
```

<details>
<summary><strong>AI Coding Assistant Guide — Amazon Echo Dot 2 (2nd Gen · Advanced)</strong></summary>

```text
Help me deploy Home Mate onto my Amazon Echo Dot 2 (RS03QR / AEOBC, node id dot2-living, advanced developer track):
1. Preflight (never flash p10 without confirmation): install uv if needed (curl -LsSf https://astral.sh/uv/install.sh | sh), unlock via uvx firebreak@latest and save stock p10 backup; flash emOS via wilbowes/EchoMuse and join Wi-Fi.
2. Clone yes999zc/home-mate and yes999zc/home-mate-gateway-linux as sibling directories.
3. Generate an Ed25519 signing key outside Git, then build hm-core, hm-gateway (board-dot2), and hm-release.
4. Run ./tools/hm-provision.sh --device-id dot2-living --seed <SEED_TAR_GZ> --release <RELEASE_TAR> --serial <SERIAL_PORT> --dry-run first, then activate A/B slots and verify :8930 health, the multi-device arbitration baseline and the STFT-ERB full-duplex channel.
```

</details>

### 3.7 ESP32-S3 Smart Display & Headless Terminal

3 boards in 1 repo (CHD 3.5" paper-and-ink / CubeBox 1.54" / Headless) with zero-CLI Chrome/Edge Web Flasher, HW-ref AEC Full-Duplex S2S, DisplayImage & SoftAP setup.

- Hardware minimum: ESP32-S3 with 16 MB QIO Flash + 8 MB OPI (Octal) PSRAM (4 MB/8 MB Flash boards will boot-loop) and a USB-C data cable (not charge-only).
- Zero-CLI recommended: open https://harness.fan/en/flash/ in Chrome or Edge to flash any of the 3 boards in one click (preserves 0x9000 NVS & 0x800000 assets); offline CLI fallback uses esptool.
- LAN Core v0.7.0+ running with HM_GATEWAY_ALLOW_LAN=1 (8932/tcp + 8933/udp open; or a standalone Android Core with Allow-LAN enabled).
- Built-in SoftAP setup & wake word: a fresh board opens Wi-Fi hotspot HomeMate-Setup-XXXX -> browse http://192.168.4.1/ to enter Wi-Fi & Core IP. Default WakeNet9 wake word on ESP32 is "Ni Hao Xiao Zhi" (different from "Ni Hao Xiao Rui" on Android/Linux).

```bash
# Option A (Recommended, Zero CLI): open https://harness.fan/en/flash/ in Chrome / Edge and flash in one click

# Option B (Offline CLI): install esptool and extract your board package from Release v0.2.1 (never erase entire flash)
pip install esptool

# Windows (replace COM3 with your Device Manager port; hold BOOT + tap RST if needed)
esptool.py --chip esp32s3 -p COM3 write_flash @flash_args

# macOS / Linux
esptool.py --chip esp32s3 -p /dev/cu.usbmodem* write_flash @flash_args

# Fresh board: join Wi-Fi hotspot HomeMate-Setup-XXXX and open http://192.168.4.1/ to configure Wi-Fi & Core IP
```

<details>
<summary><strong>AI Coding Assistant Guide — ESP32-S3 Smart Display & Headless Terminal</strong></summary>

```text
Help me flash my ESP32-S3 board (16 MB QIO Flash + 8 MB OPI PSRAM; CHD 3.5" / CubeBox 1.54" / Headless) from yes999zc/home-mate-gateway-esp32 (v0.2.1) and pair with Home Mate Core v0.7.6 at <NAS_IP>:
1. Verify <NAS_IP>:8930/api/v0/status reports hm-core v0.7.0+ with HM_GATEWAY_ALLOW_LAN=1.
2. First guide me to the zero-CLI Chrome/Edge Web Flasher at https://harness.fan/en/flash/ (same-origin manifests, preserves 0x9000 NVS & 0x800000 assets); for offline CLI, download the matching board tarball from Release v0.2.1, verify SHA256SUMS.txt, and run esptool.py --chip esp32s3 -p <PORT> write_flash @flash_args.
3. For a fresh board, walk me through connecting to hotspot HomeMate-Setup-XXXX -> http://192.168.4.1/ for 2.4 GHz Wi-Fi & Core setup.
4. Verify :8932 connection, test the default WakeNet9 wake word ("Ni Hao Xiao Zhi"), and test DisplayImage.
```

</details>

### 3.8 Android Phone / Tablet / 86 Wall Panel (with NAS Core)

Download & install one signed APK directly on your Android device, auto-discover LAN Core via UDP :8933, with offline KWS, Silero VAD & Xiao Rui Pixel Pet.

- Full Docker Core v0.7.0+ running on LAN (HM_GATEWAY_ALLOW_LAN=1) on the same Wi-Fi.
- Which APK? Pick full-arm64.apk for modern 64-bit phones/tablets, universal.apk for 32-bit 86 wall panels/older tablets (or if unsure), or slim.apk for remote-only control.
- Grant Microphone permission on first launch; allow Overlay and disable Battery Optimization for Xiao Rui pet & background wake.

```bash
# 5-step phone/tablet setup (no PC terminal needed):
# 1. On your Android device, open https://github.com/yes999zc/home-mate-gateway-android/releases/latest
#    Download HomeMate-Gateway-v2.6.4-full-arm64.apk (or universal.apk for 32-bit / 86 wall panels)
# 2. Install the APK (enable "Install unknown apps" when prompted)
# 3. Launch the App and grant Microphone permission (+ Overlay & disable Battery Optimization for background wake)
# 4. Tap "Scan LAN Core" (or enter <NAS_IP>:8932) and paste the token from http://<NAS_IP>:8930
# 5. Once status turns green, say your wake word to verify!
```

<details>
<summary><strong>AI Coding Assistant Guide — Android Phone / Tablet / 86 Wall Panel (with NAS Core)</strong></summary>

```text
Help me connect Home Mate Android Gateway v2.6.4 (yes999zc/home-mate-gateway-android) to my LAN Home Mate Core at <NAS_IP>:
1. Check <NAS_IP>:8930/api/v0/status to verify Core is online with HM_GATEWAY_ALLOW_LAN=1 and UDP :8933 discovery.
2. Help me pick the right Release v2.6.4 APK (full-arm64, universal, or slim).
3. Guide me through Android permissions (unknown sources, Microphone, Overlay, battery whitelist), UDP scan in the App, copying the Bearer token from http://<NAS_IP>:8930 (or enabling lan_gateway_exempt), and testing wake-up.
```

</details>

### 3.9 First-Time Console Setup: LLM, ASR, TTS, S2S Full-Duplex & Wake Word

After your speaker or NAS Core is online at `http://<CORE_IP>:8930`, open **Services** (`http://<CORE_IP>:8930/services`) and configure the LLM / ASR / TTS services so voice wake-up and replies work (especially on **128 MB LX06 `--thin` / `--standalone-asr`**, which rely on **VAD → ASR → wake word matching** because local `hm-kws` is skipped). A fourth optional card configures the **S2S realtime model** for on-demand full-duplex voice chat:

| Service Card | Accepted `provider` Values | `base_url` Rule (Avoiding HTTP 404) | Copy-Paste Example |
| :--- | :--- | :--- | :--- |
| **Speech Recognition (`ASR`)** | **`openai-asr`** (any OpenAI-compatible `/v1/audio/transcriptions` endpoint) or `mock` | **Must end with `/v1`** — `/audio/transcriptions` is appended automatically (do NOT omit `/v1` or append `/audio/transcriptions`) | `provider`: `openai-asr`<br/>`base_url`: `https://api.siliconflow.cn/v1` *(or `https://api.openai.com/v1` / `https://api.groq.com/openai/v1` / local `http://<IP>:<PORT>/v1`)*<br/>`model`: `FunAudioLLM/SenseVoiceSmall` *(or `whisper-1` / `whisper-large-v3-turbo`)* |
| **Speech Synthesis (`TTS`)** | **`volc`** (Volcano Engine / Doubao `seed-tts-2.0`)<br/>**`omni`** (any OpenAI-compatible `/v1/audio/speech` returning WAV; alias `openai_compat`)<br/>or `mock` | - `volc`: leave `base_url` & `model` **blank** for official defaults (`seed-tts-2.0`)<br/>- `omni`: **must end with `/v1`** (`/audio/speech` is appended automatically) | **Volcano**: `provider`: `volc`, `voice`: `zh_female_xiaohe_uranus_bigtts`, `api_key`: Volcano `X-Api-Key`<br/>**OpenAI-compat**: `provider`: `omni`, `base_url`: `https://api.openai.com/v1` *(or `https://api.siliconflow.cn/v1`)*, `model`: `tts-1` *(or `FunAudioLLM/CosyVoice2-0.5B`)*, `voice`: `alloy` / `FunAudioLLM/CosyVoice2-0.5B:alex` |
| **Conversation Model (`LLM`)** | Any OpenAI-compatible label (e.g. `deepseek`, `openai`, `siliconflow`, `ollama`) | Root API URL (usually ending with `/v1`); do NOT append `/chat/completions` | `provider`: `deepseek`, `base_url`: `https://api.deepseek.com/v1`, `model`: `deepseek-chat` |
| **Full-Duplex Realtime Voice Chat (`S2S`, optional)** | **Volcengine Doubao Realtime Voice 3.0 (`1.2.6.1`)** or any **OpenAI-Realtime-compatible** realtime endpoint | Fill the S2S card fields (`provider` / `base_url` / `model` / `api_key` as applicable): Volcengine Doubao Realtime works with the official realtime endpoint defaults; OpenAI-Realtime-compatible servers take your own `base_url` + `api_key` | Enter the mode by saying **"开启聊天模式" / "开启全双工"** (or toggle duplex in the Web Console / Android app); inspect the live mode via `system.duplex_reading` and exit with **"退下吧"** — everyday voice remains **half-duplex by default** |

> **Default Wake Word, Verification & Troubleshooting (3-Step Bring-Up)**:
> 1. On first visit to `http://<CORE_IP>:8930`, follow the browser prompt to set your household admin password; then open **Services** and click **Save** → **Test connection** on each configured card until all show green `✓`.
> 2. Open **Interaction** (`http://<CORE_IP>:8930/interaction`) to view or customize your wake word: default is **`你好小瑞`** on R1 / Android / Linux, whereas **ESP32-S3 (WakeNet9) defaults to `你好小智`**.
> 3. Confirm your speaker gateway shows **Online** (green) on **Status / Devices**, then speak the matching wake word! If silent, check in order: (1) gateway Online in Status; (2) ASR/LLM/TTS tests all green (128 MB LX06 requires ASR before wake works); (3) right default wake word for the board, plus Microphone & Battery whitelist on Android.

---

## 4. Features

- **Edge Voice Pipeline & Strict Multi-Gateway Isolation**: Per-device conversation history and retreat archiving (`退下`), per-hardware-family KWS thresholds with zero cross-family clobbering, oneshot `wake_dur_ms` command slicing, keyword classes (wake / shortcut / retreat) with playback self-hear veto, media-only ducking, and multi-room wake arbitration.
- **Half-Duplex Default + On-Demand Full-Duplex S2S**: Low-cost, deterministic half-duplex turns for everyday commands, with instant voice-triggered switching into realtime full-duplex conversation (backed by HW-ref AEC / STFT-ERB echo suppression on supported hardware).
- **Household Master Brain & Closed-Loop Smart Home**: Native Home Assistant control with mandatory post-action readback, plus asynchronous `brain.delegate / status / steer / cancel` delegation to an external Master Agent (Hermes / OpenAI-compatible) for deep research, briefings, and fleet diagnostics (`skills/home-mate-fleet`).
- **Built-in Sendspin v1 Receiver (Music Assistant 2.11+)**: Opt-in from the Web Console **Tools** page (**Sendspin v1 Receiver (Music Assistant)** card, disabled by default) to connect directly over a Noise-encrypted (`KKpsk2`) LAN WebSocket (`ws://`/`wss://`, explicit URL without mDNS so Android 5.1 R1 stays supported), powered by `open-cast-rx`. Streams decoded PCM straight into the shared `media` channel with wake ducking, voice pause/resume/retreat, per-unit `volume_cap`, optional write-only pairing PSK (auto-cleared on server origin change) or unpaired LAN Sentinel mode, single-target gateway selection, and live Kalman clock-sync telemetry (currently direct playback with bidirectional state/volume sync; scheduled play-at-time multi-room sync awaits gateway timestamp frame support).
- **Built-in UPnP / DLNA MediaRenderer (`DMR-1.50`, Music Assistant & LAN Casting)**: Opt-in from the Web Console **Tools** page (disabled by default) to expose every online speaker gateway (`LX06`, `Echo Dot 2`, `Phicomm R1`, Android, `ESP32-S3`) as a standard DLNA `DMR-1.50` renderer with startup/join double `ssdp:alive` notify bursts (`100 ms`) and `60 s` (+ `0–5 s` jitter) SSDP refresh hardening for **Music Assistant** (DLNA Player Provider) and LAN casting apps, streaming FLAC/WAV/MP3/AAC over the shared `media` channel with wake ducking, voice pause/resume, and per-unit `volume_cap` (Linux Docker requires `--network host`).
- **Multi-Provider Web Search (Self-Hosted SearXNG + Mainstream Cloud APIs)**: Unified `web.search` supporting **SearXNG** (LAN/public self-hosted, optional API key), **Brave Search**, **Tavily**, **Bocha**, **Serper (Google)**, and **DeepSeek**, with source/date citations, strict SSRF boundaries, and automatic credential clearing on provider switches.
- **Open Online Music Source Contract (`music-svc/v1`)**: Vendor-neutral online music integration with `Authorization: Bearer` (plus keyless trusted-LAN support), opaque URL-safe track IDs, safe `<=3`-hop redirect following with a monotonic `Public` SSRF/DNS-rebinding latch and cross-origin auth stripping, pre-decoder non-audio MIME rejection (`MUSIC_STREAM_INVALID`), bounded (`<=8 KiB`) structured non-`2xx` JSON error handling across 7 canonical error codes with concise Chinese TTS, a concurrent 3-step console connection probe (`/health` → `/v1/search` → bounded 4 KiB stream magic-byte sniff), and automatic stale-secret cleanup — all natively decoded via Symphonia (`mp3`/`flac`/`wav`/`pcm` + faststart `m4a-aac`, zero external `ffmpeg`, no `ogg`/`vorbis`).
- **Web Console, Per-Device Audio EQ & Visual Terminals**: Built-in Vue 3 Console (`:8930`), honest per-device audio EQ with config history, `DisplayImage` screen-cast for ESP32-S3 displays, and the **Xiao Rui (小瑞) 48×48 Pixel Desktop Pet** on Android (voice stage, OLED StandBy, and floating edge-peek overlay).
- **Local Security Boundaries & Zero-Friction OTA**: Household Bearer Token auth, loopback gateway lock by default on standalone Android/R1 nodes, opt-in LAN exemption (`lan_gateway_exempt`), Ed25519-signed A/B OTA on Linux speakers, and zero-ADB Web-OTA on Phicomm R1.

<p align="center">
  <img src="docs/assets/xiaorui-showcase.png" alt="Xiao Rui (小瑞) 48x48 Pixel Desktop Pet (8 States)" width="82%" />
  <br />
  <em><strong>Xiao Rui (小瑞)</strong> 48×48 Pixel Desktop Pet in the Android Gateway (Voice Stage, OLED StandBy &amp; Floating Edge-Peek Overlay).</em>
</p>

---

## 5. Acknowledgments

Home Mate stands on the shoulders of many open-source projects and hardware communities. Full license details live in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

- **On-Speaker & Gateway Pipeline**: [idootop/open-xiaoai](https://github.com/idootop/open-xiaoai) & [@coderzc/open-xiaoai](https://github.com/coderzc/open-xiaoai) (MIT), [k2-fsa/sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (Apache-2.0), [Microsoft ONNX Runtime](https://onnxruntime.ai/) (MIT), [snakers4/silero-vad](https://github.com/snakers4/silero-vad) (MIT), [xiph/speexdsp](https://github.com/xiph/speexdsp) (BSD-3-Clause), [pdeljanov/Symphonia](https://github.com/pdeljanov/Symphonia) (MPL-2.0), Tokio, Axum, Rusqlite, RustCrypto, Vue 3, and Lucide.
- **Community Contributors**: Special thanks to **[@jiantongzh](https://github.com/jiantongzh)** for hardware-validating the 128 MB LX06 batch and inspiring Thin Gateway mode.
- **Architectural Lineage**: [yes999zc/rui](https://github.com/yes999zc/rui), [wilbowes/EchoMuse](https://github.com/wilbowes/EchoMuse), [Rhasspy](https://github.com/rhasspy/rhasspy) / [Wyoming](https://github.com/rhasspy/wyoming), [Home Assistant](https://github.com/home-assistant/core), and [Navidrome](https://github.com/navidrome/navidrome).

---

## 6. License & Contact

- **Open-Source License**: Licensed under **[GNU AGPL v3.0 (`AGPL-3.0-only`)](LICENSE)**. The Northbound v2 protocol specification (`crates/hm-core/src/gateway/frames.rs`, `crates/hm-core/src/gateway/negotiation.rs`) is additionally licensed under **[Apache-2.0](LICENSE-PROTOCOL-APACHE-2.0)** (see [`LICENSING.md`](LICENSING.md)).
- **Official Website**: **[https://harness.fan](https://harness.fan)**
- **Contact (Custom Speaker R&D / Commercial OEM Licensing)**: **`zhangcong1985@gmail.com`** / **`yes999zc@163.com`**
