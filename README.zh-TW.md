![Vital 圖示](docs/images/vital.png)

# Vital

[English](README.md) | **繁體中文**

Vital 是 Linux 和 Windows 的終端機系統監視器，同時顯示 CPU、NVIDIA GPU、記憶體、程序、磁碟與網路流量。預設每秒更新，提供繁體中文與英文介面，可輸出文字或 JSON。

## 介面

![Vital 概覽的時脈、記憶體速率與磁碟讀寫](docs/images/overview-zh-TW.png)

畫面使用範例資料。

![Vital GPU 核心與顯存時脈及各程序用量](docs/images/gpu-zh-TW.png)

![磁碟讀寫圖表與各裝置的 I/O 明細](docs/images/storage-zh-TW.png)

<details>
<summary>English interface</summary>

![Vital English overview](docs/images/overview-en.png)

![Vital GPU processes](docs/images/gpu-en.png)

![Vital disk throughput](docs/images/storage-en.png)

</details>

| 分頁 | 內容 |
| --- | --- |
| 概覽 | CPU／記憶體／GPU／網路摘要、程序流量排行、逐核心負載、程序搜尋，以及磁碟容量和即時讀寫趨勢 |
| CPU | CPU 時脈、每個邏輯核心的使用率、user、sys、iowait、idle，以及 Core／Socket／NUMA 拓撲 |
| 程序 | 點選任一欄位排序，依名稱、完整指令、PID 或使用者搜尋 |
| GPU | 各張 NVIDIA GPU 的核心與顯存時脈、使用率、顯存、溫度、功率與風扇，以及各程序的 GPU%、CPU%、顯存與主記憶體 |
| 磁碟／網路 | 磁碟讀寫圖表、各裝置的 I/O 與 IOPS、掛載點容量，以及逐程序與介面的網路流量 |
| 硬體 | CPU 型號與快取、系統版本、RAM 傳輸速率，以及記憶體用量、Cache 與 Swap |

寬視窗會把核心負載排列成多欄；窄視窗改成可捲動的直向布局。低於 32 行時收起頂部摘要，記憶體明細仍可在「硬體」頁查看。

點擊概覽的網路程序名稱可開啟完整指令。按 `5` 看各程序的接收和傳送速率，依收發合計排序，點選一列或按 Enter 可開啟指令。

Linux 和 WSL2 用 `sudo .venv/bin/vital` 量測 TCP 和 UDP，一般權限可查看 TCP。Windows 以系統管理員身分開啟即可量測 TCP 和 UDP。

## 安裝與使用

### 環境需求

- Linux（x86_64／aarch64）、WSL2 或原生 Windows（PowerShell 5.1 或 7）。從原始碼安裝或打包 Windows 版需要 Python 3.10 以上及 `venv`、`pip`；獨立的 Windows 執行檔不需另外安裝 Python。
- 可顯示 Unicode 的終端機；繁中介面需要中文字型。
- 獨立 NVIDIA GPU 透過驅動程式的 NVML 讀取。Jetson Orin（JetPack 5）直接讀取系統提供的 GPU 負載、核心時脈與溫度。

WSL2 請在 Linux 發行版內安裝與執行；CPU、記憶體與程序數值來自 WSL 環境。NVIDIA GPU 透過 Windows 驅動程式提供的 NVML 讀取。WSL 的 GPU 程序清單可能不完整；逐程序 GPU 使用率顯示 `—`，避免混用 Windows 與 Linux PID。驅動程式未提供的逐程序顯存也顯示 `—`，JSON 為 `null`。參閱 [NVIDIA 的 WSL 支援範圍](https://docs.nvidia.com/cuda/wsl-user-guide/index.html#features-not-yet-supported)。

Jetson Orin 的 CPU 與 GPU 共用系統 RAM，介面會顯示「共用系統 RAM」。目前的 sysfs 取樣不提供逐程序 GPU 資料、獨立顯存用量或單獨 GPU 功率；缺失數值在 JSON 中為 `null`。

Windows 版會顯示 CPU 拓撲、快取容量及磁碟忙碌率。Windows 有提供 RAPL Energy Meter 時，也會顯示 Intel CPU 封裝功耗。CPU 頁的 DPC 時間對應 JSON 的 `softirq` 欄位。Windows 快照的 `load` 和 `iowait` 為 `null`。

Windows 的 CPU 使用率支援單一處理器群組，通常最多 64 個邏輯處理器。[psutil 處理器群組問題](https://github.com/giampaolo/psutil/issues/2972)

NVIDIA GPU 數值來自 Windows 驅動程式的 NVML。WDDM 模式下，Vital 從 Windows 讀取逐程序專用顯存並對應到 NVIDIA 顯示卡。逐程序 GPU 使用率取決於驅動程式。

### 在 Linux 或 WSL2 安裝

```bash
git clone https://github.com/susuky/system_monitor.git
cd system_monitor
python3 -m venv .venv
.venv/bin/python -m pip install -e .
source .venv/bin/activate
vital
```

在專案目錄執行 `./vital.sh`，也能直接啟動，不必啟用虛擬環境。

### 在 Windows 安裝

在專案目錄開啟 PowerShell，使用 Python 3.10 以上執行以下指令。

```powershell
python -m venv .venv-windows
.\.venv-windows\Scripts\python.exe -m pip install -e .
.\.venv-windows\Scripts\vital.exe
```

打包附有 Vital 圖示的獨立執行檔前，先安裝一次 PyInstaller，再執行打包腳本。`-InstallDesktop` 會更新 Windows 桌面上的版本：

```powershell
.\.venv-windows\Scripts\python.exe -m pip install "pyinstaller>=6,<7"
powershell -ExecutionPolicy Bypass -File .\scripts\build_windows.ps1 -InstallDesktop
```

打包後會產生 `dist\vital.exe` 並複製到桌面，連按兩下即可啟動。也可以把這個獨立執行檔放到使用者 `Path` 裡的資料夾，從任意目錄執行 `vital`。若要使用其他 Python 環境打包，加上 `-Python "C:\path\to\python.exe"`。

PowerShell 允許本機指令碼時，也可用 `.\vital.ps1` 啟動並傳入參數：

```powershell
.\vital.ps1 --json | ConvertFrom-Json
```

### Windows CPU 溫度

HWiNFO 是選用元件，提供 Windows 的即時 CPU 封裝溫度。用 **Sensors-only** 模式開啟 HWiNFO，在 **Configure Sensors → HWiNFO Gadget** 勾選 **Enable reporting to Gadget**。Intel 選 CPU 的 DTS 群組下的 **CPU Package（CPU封裝）**，AMD 選 **CPU (Tctl/Tdie)**，再勾選該感測器的 **Report value in Gadget**。[HWiNFO Gadget 設定圖解](https://docs.rainmeter.net/tips/hwinfo/)

### 在 Linux 或 WSL2 的任意目錄執行 `vital`

在專案目錄建立帳號專用的指令連結：

```bash
mkdir -p "$HOME/.local/bin"
ln -s "$PWD/.venv/bin/vital" "$HOME/.local/bin/vital"
export PATH="$HOME/.local/bin:$PATH"
```

將最後一行放進 shell 啟動設定（例如 Bash 的 `~/.bashrc`），新終端機也能直接使用 `vital`。一般監看不需要 root 權限。

若要讀取受限的 CPU 功耗計數器，可在專案目錄執行：

```bash
sudo .venv/bin/vital
```

### 語言

```bash
vital --lang en
vital --lang zh-TW
```

預設為繁體中文，也可在介面按 `l` 切換。選擇會套用到命令說明與文字報表，並存於 `~/.config/vital/config.json`，或 `$XDG_CONFIG_HOME/vital/config.json`。

## 操作

點欄名可依該欄排序，再點一次反向，第三次回到表格的預設順序。

| 按鍵 | 功能 |
| --- | --- |
| `1`～`6` | 切換分頁 |
| `Space` | 暫停／恢復畫面更新 |
| `/` | 搜尋程序 |
| `Esc` | 關閉完整指令視窗，或清除搜尋並回到表格 |
| `c`／`m` | 程序依 CPU／記憶體排序 |
| `b` | 核心依編號／使用率排序 |
| `l` | 切換英文／繁中並保存 |
| `↑`／`↓` | 選取程序 |
| `←`／`→` | 橫向捲動表格，PID 保持可見 |
| `Home`／`End` | 跳到表格欄位的開頭／結尾 |
| `Enter` | 開啟選取程序的完整指令 |
| `Ctrl+C` | 在完整指令視窗複製反白文字；其他畫面則離開 |
| `q` 或滑鼠右鍵 | 離開主畫面並結束 Vital |

概覽與 CPU 頁面可勾選「>1%」篩選忙碌核心。程序總覽顯示前 100 筆；「程序」頁列出全部符合條件的程序，GPU 頁列出運算與圖形程序。

完整指令視窗會自動換行；可拖曳選取文字，用方向鍵、`PageUp`／`PageDown` 或 `Home`／`End` 捲動，並在空白處按滑鼠右鍵關閉。概覽的 GPU 面板也可直接點 PID 或程序名稱開啟完整指令。

## 取樣與匯出

```bash
vital --interval 0.5
vital --text
vital --interval 1 --samples 5
vital --json
vital --json -i 1 -n 5 > samples.ndjson
vital --help
```

`--text`（也可用 `--once`）輸出一次資源摘要，不開啟互動介面。`--samples` 會加上每個核心的 user、system、iowait、idle 與忙碌百分比，可對應 `mpstat 1 5` 的連續觀察方式。啟動後會先等待一個取樣間隔，以取得 CPU 使用率與傳輸速率；最短間隔為 0.2 秒。

`--json` 輸出完整快照，供腳本與 agent 讀取；搭配 `--samples` 時每行一筆（NDJSON），每次取樣後立即送出。取樣支援輸入與輸出重新導向；JSON 不會載入終端機介面，欄位名稱也不受介面語言影響。

可用軟體資料模擬多張 GPU：

```bash
vital --demo-gpus 4
vital --json --demo-gpus 4 -i 1 -n 3
```

`--demo-gpus 數量` 以指定正整數數量的模擬 GPU 取代 GPU 讀值。GPU 名稱與狀態會標示模擬來源，JSON 每張卡都有 `simulated: true`。CPU、記憶體、磁碟、網路與主機程序仍採用真實讀值；省略此選項便讀取硬體 GPU。

## 數值與感測器

- 容量使用 KiB、MiB、GiB 等二進位單位；磁碟依序顯示已用、剩餘、總計。
- 記憶體條以不同顏色顯示一般已用、Shared、Cache 與空閒；頂端已用量包含 Shared 記憶體。Cache 合併 Buffers 與可回收核心快取（SReclaimable），並扣除已單獨顯示的 Shared，讓色塊加總等於實體 RAM。
- 可用量（available）是作業系統估計可供新程序使用的 RAM，另行顯示。文字、硬體頁與 JSON 保留原始欄位；其中已用為 `total - available`，原始 cache 包含 Shared、Buffers 另列，因此與記憶體條的分類不同。Windows 不提供的記憶體欄位顯示 `—`，JSON 為 `null`。
- CPU 與每張 GPU 的歷史圖固定為 0–100%，依取樣順序連續顯示，最多保留 90 筆。多張 GPU 各有獨立歷史；在 GPU 區塊或 GPU 頁捲動可查看所有卡片。
- CPU、GPU 核心與顯存時脈用 MHz 表示，RAM 傳輸速率用 MT/s。讀不到 RAM 速率時，介面顯示 `—`，JSON 的 `memory.speeds_mts` 為空陣列。
- 磁碟圖表顯示各裝置合計的讀寫速度。兩條趨勢以畫面上的最高讀值共用同一刻度，最多保留 90 筆取樣。
- 程序 CPU 使用率以單一邏輯核心為 100%，多執行緒程序可超過 100%；整體 CPU 與各核心的忙碌百分比不含 idle、iowait。
- Linux 的 CPU 溫度來自硬體感測器，CPU 功率由 RAPL 封裝能耗差值算出。
- GPU 程序的 GPU% 來自 NVML 最近的 SM 使用率樣本；沒有近期樣本或硬體不支援時顯示 `—`。顯存百分比為該程序占整張卡顯存總量的比例，主記憶體為 RSS。
- 感測器不存在或讀取權限不足時顯示 `—`，JSON 為 `null`。CPU 頁會顯示功率讀取狀態。

## Linux 與 WSL2 效能量測

以下使用未開 profiler 的 `benchmark.py` 量測 Vital，CPU 以單一邏輯核心為 100%。各平台皆使用真實 PTY、每秒更新與 160 × 44 終端機；每頁暖機 5 秒，Linux PC 與 Orin 量測 30 秒，WSL2 量測 20 秒。

| 平台 | 程序數 | 概覽 CPU | 程序頁 CPU | RSS |
| --- | ---: | ---: | ---: | ---: |
| Linux PC，48 執行緒 | 1,249 | 7.00% | 6.87% | 73.1–79.8 MiB |
| Orin NX，8 核心 | 311 | 6.03% | 5.47% | 49.1–50.6 MiB |
| Orin Nano，6 核心 | 300 | 9.77% | 8.60% | 48.7–50.3 MiB |
| WSL2 PC，32 執行緒 | 67 | 1.95% | 1.45% | 76.3–76.7 MiB |

程序數、核心數、GPU 驅動、終端機尺寸與硬體速度會影響開銷。可在自己的環境執行相同量測：

```bash
.venv/bin/python scripts/benchmark.py
```

腳本預設量測每頁 30 秒，可用 `--seconds 20` 調整；輸出包含資料採集的 CPU 時間、程序數、介面 CPU 用量與 RSS。

若要定位 CPU 花在哪裡，可在真實 PTY 分別量測 UI 與採集執行緒：

```bash
.venv/bin/python scripts/profile_runtime.py --output artifacts/profile-ui --profile ui
.venv/bin/python scripts/profile_runtime.py --output artifacts/profile-collector --profile collector
```

## Copyright

Third-party dependencies retain their respective licenses.

```text
Copyright © 2026 Hao-Ping Lin (@susuky). All rights reserved.

This repository is publicly accessible for viewing and evaluation only.
No license is granted to use, copy, modify, redistribute, sublicense,
or use this software commercially without prior written permission
from the copyright holder.
```

完整聲明見 [LICENSE](LICENSE)。
