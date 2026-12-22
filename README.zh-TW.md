![Vital 圖示](docs/images/vital.png)

# Vital

[English](README.md) | **繁體中文**

![Vital 概覽的時脈、記憶體速率與磁碟讀寫](docs/images/overview-zh-TW.png)

**為開發者、AI 運算與工作站打造的系統及 GPU 監控工具。**

Vital 在終端機與桌面／手機網頁監控 Windows、Linux 主機。即時查看資源用量、回查數小時前的異常尖峰，並追到造成問題的程序。歷史與事件儲存在本機，多主機監控沿用既有 SSH 連線。

**v0.3.1** · Linux（x86_64、aarch64）／Windows／WSL2／NVIDIA Jetson 平台 · 繁體中文／英文

[安裝](#安裝與使用) · [歷史與警報](#歷史與警報) · [多主機與手機](#網頁多主機與手機) · [CLI 與 JSON](#取樣與匯出) · [授權](LICENSE)

## 實際使用情境

| 遇到的問題 | Vital 的操作流程 |
| --- | --- |
| 昨晚訓練變慢、記憶體用盡 | 按 `h` 開啟歷史，選 RAM 或 VRAM，查看尖峰時的程序；網頁可拖曳時間軸，點開程序查看完整指令。 |
| GPU 顯存被占用，使用率卻很低 | 按 `a` 查看持續閒置占用及資源壓力事件，找出關聯程序；在本機終端選取程序後按 `d`，視情況暫停、恢復或終止。 |
| 多台工作站同時跑實驗 | 按 `w` 開啟網頁，透過 SSH 新增主機並切換查看。各台主機有獨立歷史與事件，離線後也能回查。 |

### 快速上手

[安裝 Vital](#安裝與使用) 後執行 `vital`，Windows 也可直接雙擊打包好的 `vital.exe`。按 `F2` 開啟工具選單、`w` 開啟網頁、`h` 回看歷史、`a` 查看事件。預設畫面每秒更新，歷史每五秒記錄一次，保留七天。

按 `w` 或執行 `vital --web` 後，開啟本機網頁 [http://127.0.0.1:8765](http://127.0.0.1:8765)。若要從手機或其他電腦查看，請參考 [Tailscale 與 SSH 連線](#從手機或另一台電腦開啟)。

網頁監控在終端介面關閉後仍持續取樣；只需背景記錄時可執行 `vital --record`。程式與自動化工具可透過 `vital --json` 取得快照，或以 `vital --agent --interval 2` 持續接收 NDJSON 串流。

本 repo 公開供閱覽與評估，使用及商業授權條件見 [LICENSE](LICENSE)。

## 介面

### 網頁儀表板

在同一畫面監看多台主機的即時資源與歷史趨勢，並從異常尖峰追到當時的程序。

![Vital 網頁儀表板：CPU、RAM、GPU、VRAM、歷史與程序清單](docs/images/vital-web-live-zh-TW.png)

**事件與歷史回放**：從警報進入對應的尖峰取樣，查看當時的 GPU 與程序用量。

![Vital 事件清單：主機離線、顯存壓力及 GPU 閒置占用警報](docs/images/vital-web-events-en.png)

![Vital 歷史回放：VRAM 98.5% 尖峰及對應程序](docs/images/vital-web-history-en.png)

**手機版面**：主機切換、資源卡片、歷史曲線及底部導覽。

<img src="docs/images/vital-web-phone-zh-TW.png" alt="Vital 繁中手機版儀表板" width="360">

以上為 v0.3.0 真實網頁介面，使用獨立示範資料；事件與歷史回放為英文介面，手機截圖採 500px 寬的瀏覽器視窗。

### 終端機介面

終端機截圖使用範例資料。

<details>
<summary>更多終端機畫面</summary>

![Vital GPU 核心與顯存時脈及各程序用量](docs/images/gpu-zh-TW.png)

![磁碟讀寫圖表與各裝置的 I/O 明細](docs/images/storage-zh-TW.png)

**英文介面**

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

寬視窗會把核心負載排列成多欄；窄視窗改成可捲動的直向版面。低於 32 行或 60 欄的終端會顯示精簡的 CPU、RAM、GPU、VRAM 與 Swap 摘要。手機尺寸的程序表和 GPU 程序表優先顯示 PID、使用率、記憶體與名稱。即時排行更新時，只要原先選取的程序仍在列表中，就會依 PID 保持選取。

點擊概覽的網路程序名稱可開啟完整指令。按 `5` 看各程序的接收和傳送速率，依收發合計排序，點選一列或按 Enter 可開啟指令。

Linux 和 WSL2 用 `sudo .venv/bin/vital` 量測 TCP 和 UDP，一般權限可查看 TCP。Windows 以系統管理員身分開啟即可量測 TCP 和 UDP。

## 安裝與使用

### 環境需求

- Linux（x86_64／aarch64，glibc 2.28 以上）、WSL2 或原生 Windows（x86_64）。
- 預編譯的 Rust 單一執行檔（`vital-linux-x86_64`、`vital-linux-aarch64`、`vital.exe`）不需安裝 Python 或其他執行環境。從原始碼編譯需要 Rust（`cargo` 1.75 以上）；舊版 Python CLI 需要 Python 3.10 以上。
- 可顯示 Unicode 的終端機；繁中介面需要中文字型。
- 獨立 NVIDIA GPU（支援多卡）透過驅動程式的 NVML 讀取。NVIDIA Jetson 平台（JetPack 5／6）直接讀取系統提供的 GPU 負載、核心時脈與溫度。

### 下載預編譯執行檔（建議）

從 [GitHub Releases](https://github.com/susuky/system_monitor/releases) 下載對應平台的單一執行檔即可直接執行：

- **Linux x86_64／WSL2**：`vital-linux-x86_64`
- **Linux ARM64（aarch64／NVIDIA Jetson／Raspberry Pi）**：`vital-linux-aarch64`
- **Windows x86_64**：`vital.exe`（可直接雙擊或在 PowerShell／Windows Terminal 執行）

```bash
chmod +x vital-linux-x86_64
mkdir -p "$HOME/.local/bin"
mv vital-linux-x86_64 "$HOME/.local/bin/vital"
vital
```

### 從原始碼編譯（Rust）

```bash
git clone https://github.com/susuky/system_monitor.git
cd system_monitor
cargo build --release
mkdir -p "$HOME/.local/bin"
ln -sf "$PWD/target/release/vital" "$HOME/.local/bin/vital"
vital
```

### 舊版 Python CLI（Linux 或 WSL2）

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

在 PowerShell 使用 Python 3.10 以上執行：

```powershell
git clone https://github.com/susuky/system_monitor.git
cd system_monitor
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

### 從同一個 repo 部署 Windows

Linux 與 Windows 的修改都放在這個 repo。部署腳本在原生 Windows 執行，透過既有 SSH 連線取得目前的來源，執行原生 Windows 測試、打包獨立執行檔，再更新並開啟桌面上的版本。

例如已有 `build-host` SSH 別名，來源 repo 位於 `/home/user/system_monitor`，可在 PowerShell 執行：

```powershell
scp build-host:/home/user/system_monitor/scripts/deploy_windows.py .\deploy_windows.py
python .\deploy_windows.py --host build-host --source /home/user/system_monitor --destination "$env:LOCALAPPDATA\VitalBuild"
```

使用 Git for Windows 的 SSH 時，加上 `--ssh "C:\Program Files\Git\usr\bin\ssh.exe"`；指定其他 SSH 設定檔可用 `--ssh-config "C:\path\to\config"`。`--prepare-only` 只同步來源及安裝打包相依套件，`--no-launch` 則完成桌面版安裝後不開啟視窗。

目的地是打包目錄，每次部署會更新其中的 `source/`，Python 環境會保留。來源包含 SSH 主機 repo 目前的修改及未被 `.gitignore` 排除的新檔。完成的執行檔也會傳回該 repo 的 `dist/vital.exe`。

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
| `Space` | 暫停／恢復畫面更新；記錄繼續進行 |
| `F2` | 開啟工具選單 |
| `h` | 開啟歷史回看 |
| `a` | 開啟警報事件 |
| `s` | 開啟設定 |
| `d` | 診斷與控制選取的程序 |
| `t` | 切換程序樹／一般清單 |
| `w` | 開啟網頁與 SSH 主機監控 |
| `?` | 顯示快捷鍵 |
| `/` | 搜尋程序 |
| `Esc` | 關閉目前的對話框，或清除搜尋並回到表格 |
| `c`／`m` | 程序依 CPU／記憶體排序 |
| `b` | 核心依編號／使用率排序 |
| `l` | 切換英文／繁中並保存 |
| `↑`／`↓` | 選取程序 |
| `←`／`→` | 橫向捲動表格，PID 保持可見 |
| `Home`／`End` | 跳到表格欄位的開頭／結尾 |
| `Enter` | 開啟選取程序的完整指令 |
| `k` | 在「概覽」或「程序」頁強制結束選取的程序，送出前需確認 |
| `Ctrl+C` | 在完整指令視窗複製反白文字，未選取時複製整條指令；其他畫面則離開 |
| `q` 或滑鼠右鍵 | 離開主畫面並結束 Vital |

概覽與 CPU 頁面可勾選「>1%」篩選忙碌核心。程序總覽顯示前 100 筆；「程序」頁列出全部符合條件的程序，GPU 頁列出運算與圖形程序。

完整指令視窗會自動換行。反白拖曳放開左鍵會自動複製選取文字；在文字上按滑鼠右鍵會複製選取內容（未選取時複製完整指令）且不關閉視窗；按 `Ctrl+C` 亦可複製（SSH 環境透過 OSC 52、本機同步寫入系統剪貼簿）。可用方向鍵、`PageUp`／`PageDown` 或 `Home`／`End` 捲動，在空白處按滑鼠右鍵或按 `Esc` 關閉。概覽的 GPU 面板也可直接點 PID 或程序名稱開啟完整指令。從「概覽」或「程序」的程序清單開啟完整指令時，也可點選視窗底部的「強制結束」。

## Swap／分頁檔

點擊記憶體卡片的 Swap 列或按 `v`，查看各裝置容量、即時換頁速度和程序 Swap 排行。Linux 讀取 VmSwap；Windows 的程序排行採私用 Commit，換頁速度包含檔案映射的換頁。Linux 可按 **C 清除 Swap**，確認可用 RAM 並依提示驗證權限，在背景將資料移回 RAM 後重新啟用原有 Swap 裝置。清除期間可用 Esc 或滑鼠右鍵返回首頁並繼續操作，Memory 區域顯示剩餘用量，完成後會通知。

## 程序診斷

選取程序後按 `d`，查看執行檔、工作目錄、上層程序、已執行時間、優先等級、記憶體、執行緒、開啟的檔案、網路連線及 GPU 配置。按「重新整理」可讀取目前的明細。

視窗提供「暫停」、「繼續」、「終止」、「強制結束」及低／正常／高優先等級。送出前確認畫面上的 PID 與指令；實際操作時會再次核對程序啟動時間，程序結束後若 PID 已被重用，就會拒絕操作。權限不足或程序已結束時，視窗會顯示原因。

Linux 的低／正常／高優先對應 nice 10、0、−5，提高優先權需要作業系統授權。Windows 對應 Below Normal、Normal、High 優先類別。

在「概覽」或「程序」按 `t`，可切換一般清單與程序樹。`CPU Σ%`、`RAM Σ` 包含該程序與所有子孫，每列代表一棵子樹。RAM 採各程序 RSS 加總，共享頁可能重複計入。搜尋時會保留符合程序的上層節點，方便追查啟動來源。

## 歷史與警報

預設開啟歷史記錄，**每 5 秒一筆、保留 7 天**。按 `s` 開啟「設定」，可調整更新間隔、記錄間隔、保留天數與警報條件。儲存後，正在執行的終端介面、網頁與 `--record` 都會套用變更。單項門檻留空即可停用該規則。

按 `h` 選擇主機、時間範圍與指標，再選取一列，查看該指標達到尖峰時的程序。網頁可點圖表或拖曳時間軸回看，按「返回即時」恢復目前讀值。

網頁網址會保留主機、指標、回看時間與 GPU 裝置；重新整理、加入書籤或開啟同一網址，都能回到原本的追查位置。切換 CPU、RAM、GPU 時保持同一時間。多 GPU 事件會選中對應裝置，程序表顯示該卡的顯存用量；點「GPU N ×」可清除裝置篩選。

事件頁提供主機、關鍵字、開始／結束日期及進行中篩選，可用程序名稱或 PID 找到相關事件。選取事件後可批次標為已讀；未讀的進行中事件優先顯示。搜尋與主機範圍也會保留在網址中。

一般歷史依保留天數清理；仍存在的事件會留下回放需要的尖峰快照，離線事件則保留斷線前最後一筆。事件到期後，這些舊快照會一起清理。

歷史快照保留 CPU 前八名、RAM 前八名及 GPU 程序，重複項目合併，並保存原始程序總數。歷史開啟時，警報新發生、出現新尖峰及恢復會額外保存當下取樣，讓事件回看對應到正確的數值與程序。

長時間資料會依區間彙整：圖表顯示區間最高值，歷史 JSON API 同時提供平均值與最高值。`cpu_max_at`、`memory_max_at` 等欄位保留每個尖峰原始取樣的時間。網頁的「匯出 CSV」會下載所選主機與時間範圍的平均值、最高值及取樣數。

按 `a` 查看持續中或過去的事件，包括主機、資源、門檻、尖峰及關聯程序。「標為已讀」會保存閱讀狀態；恢復後會更新同一筆事件。持續高讀值合併為一次事件，恢復後再次發生則建立新的未讀事件。

| 條件 | 預設 |
| --- | --- |
| CPU 使用率 | 至少 95%，持續 30 秒 |
| RAM 使用率 | 至少 90%，持續 30 秒 |
| 顯存使用率 | 至少 95%，持續 30 秒 |
| GPU 溫度 | 至少 85°C，持續 30 秒 |
| 磁碟使用率 | 至少 90%，持續 30 秒 |
| GPU 閒置且占用顯存 | 使用率不超過 5%，持續 300 秒，且運算程序至少配置 1 GiB |
| SSH 主機離線 | 連線失敗時記錄，收到新資料後恢復 |

關閉互動介面後若要繼續記錄，可另外執行：

```bash
vital --record
```

讓這個程序持續在另一個終端機或常駐工作階段中執行；它會沿用儲存的歷史與警報設定。互動介面的 `Space` 只暫停畫面，資料採集、歷史與警報會繼續運作。

| 資料 | 位置 |
| --- | --- |
| Linux 與 Windows 設定 | `$XDG_CONFIG_HOME/vital/config.json`，預設為 `~/.config/vital/config.json` |
| Linux 歷史 | `$XDG_DATA_HOME/vital/history.sqlite3`，預設為 `~/.local/share/vital/history.sqlite3` |
| Windows 歷史 | `%LOCALAPPDATA%\vital\history.sqlite3`；有設定 `XDG_DATA_HOME` 時優先使用 |

歷史與事件存放在執行記錄器或網頁監控的主機。SSH 的 `--agent` 串流會將即時取樣送到該網頁監控端。使用模擬 GPU 時，歷史會另列為 `demo:` 主機。

### 離開頁面後接收通知

在「設定 → 通知」選擇 **Slack**、**Discord** 或「自訂 webhook（JSON）」，貼上接收端的 Webhook URL，再按「儲存並測試」。畫面會顯示送達結果或接收端的 HTTP 錯誤。清空 URL 並儲存即可停用。

警報發生及恢復時各傳送一次，內容包含主機、資源、數值與門檻。持續高負載會更新既有事件，不會每次取樣都重複傳送。Vital 持續執行時，通知在背景傳送，瀏覽器可以關閉；本機資源警報與遠端主機離線、恢復事件使用相同接收端。

接收端可依 [Slack incoming webhook 說明](https://docs.slack.dev/messaging/sending-messages-using-incoming-webhooks/)或 [Discord webhook 文件](https://docs.discord.com/developers/resources/webhook)建立；JSON 格式適合自行管理的接收端。通知設定會與其他 Vital 設定一同儲存。

## 網頁、多主機與手機

按 `w` 啟動或開啟背景網頁監控；關閉終端介面後，網頁的採集程序會繼續運作。也可以直接啟動網頁伺服器：

```bash
vital --web
```

開啟 [http://127.0.0.1:8765](http://127.0.0.1:8765)。桌面與手機版面都可切換主機、查看資源圖、搜尋程序、回看歷史、處理事件、調整設定及匯出 CSV。預設監聽 `127.0.0.1:8765`；已儲存的 `web_port` 設定可改變預設埠。手動啟動網頁時若需改用其他可用埠，可執行 `vital --web --port 8766`，再開啟對應網址。網頁提供監控與回查，本機程序控制在終端介面的 `d` 診斷視窗操作。

### 新增 SSH 主機

先在遠端主機安裝 Vital，並使用已能直接連線、不需互動輸入密碼的 SSH 連線。網頁中點「主機 → ＋」，或「設定 → SSH 主機 → 新增主機」。

| 欄位 | 範例 |
| --- | --- |
| 名稱 | GPU workstation |
| SSH 連線 | `user@gpu-server`，或既有 SSH 別名 |
| Agent 指令（進階設定） | `vital --agent --interval 2` |

遠端 SSH shell 的 `PATH` 不同時，可填執行檔的完整路徑。例如遠端 Linux 主機將 Vital 安裝在使用者的 local bin 目錄，Agent 指令可填：

```text
/home/user/.local/bin/vital --agent --interval 2
```

Agent 會持續輸出每行一筆的 JSON 快照。網頁按主機分開記錄，顯示連線失敗原因，主機恢復後會重新連線。遠端主機離線時仍可選取既有歷史時間，查看當時的 GPU 數值與已記錄的程序；本機網頁與採集照常運作。在「設定 → SSH 主機」可查看連線、編輯或移除主機。新增對話框提供遠端安裝說明；自訂執行檔路徑放在「進階設定」。

### 從手機或另一台電腦開啟

#### Tailscale（直接透過瀏覽器連線）

將監控主機與手機或電腦連到同一個 tailnet，在監控主機上指定 Tailscale IPv4 位址啟動 Vital：

Linux / WSL2（該環境已安裝並連線 Tailscale）：

```bash
vital --web --host "$(tailscale ip -4)" --port 8765
```

Windows（PowerShell）：

```powershell
vital --web --host (tailscale ip -4) --port 8765
```

使用 Windows 獨立執行檔時，將 `vital` 換成 `.\vital.exe`。

在連線裝置開啟 `http://<Tailscale-IP>:8765`。啟用 MagicDNS 後，也可以直接使用 `http://<主機名稱>:8765`。在監控主機執行 `tailscale ip -4` 即可取得 IP。

指定 Tailscale 位址後，監控主機本身也使用相同網址。此方式改用手動啟動網頁服務，每台主機使用一個 Dashboard 採集程序，避免重複記錄。網頁未內建登入驗證，且可修改設定，請綁定在受信任的私有網路。

#### SSH 連接埠轉送

在監控主機執行 `vital --web`，用既有 SSH 連線轉送其 loopback 連接埠：

```bash
ssh -N -L 8765:127.0.0.1:8765 user@monitor-host
```

接著在連線裝置開啟 [http://127.0.0.1:8765](http://127.0.0.1:8765)。手機 SSH app 可建立本機連接埠 `8765` 到主機 `127.0.0.1:8765` 的轉送，使用瀏覽器期間保持連線。若已更改網頁連接埠，SSH 轉送的目的埠請使用實際監聽的連接埠。

### 常見問題

| 現象 | 處理方式 |
| --- | --- |
| Tailscale 連線遭拒 | 確認 Vital 已使用 `--host` 監聽主機的 Tailscale IP、兩台裝置已連上 tailnet，且 Tailscale 存取規則與主機防火牆允許 TCP 8765。 |
| 網頁開不起來 | 查看歷史資料庫旁的 `web.log`。若設定的埠已被占用，可透過 `--web --port PORT` 改用未占用的埠。 |
| SSH 主機顯示離線 | 執行 `ssh -o BatchMode=yes user@gpu-server vital --version` 測試，依介面顯示的 SSH 錯誤與遠端 Agent 路徑排查。既有歷史仍可查閱。 |
| Windows 逐程序顯存為 `—` | NVIDIA 驅動未提供逐程序數值，可查看整卡顯存與程序指令；缺失值在 JSON 中維持 `null`。 |

## 取樣與匯出

```bash
vital --interval 0.5
vital --text
vital --interval 1 --samples 5
vital --json
vital --json -i 1 -n 5 > samples.ndjson
vital --agent --interval 2
vital --record
vital --web
vital --help
```

`--text`（也可用 `--once`）輸出一次資源摘要，不開啟互動介面。`--samples` 會加上每個核心的 user、system、iowait、idle 與忙碌百分比，可對應 `mpstat 1 5` 的連續觀察方式。啟動後會先等待一個取樣間隔，以取得 CPU 使用率與傳輸速率；最短間隔為 0.2 秒。

`--json` 輸出完整快照，供腳本與 agent 讀取；搭配 `--samples` 時每行一筆（NDJSON），每次取樣後立即送出。取樣支援輸入與輸出重新導向；JSON 不會載入終端機介面，欄位名稱也不受介面語言影響。`--agent` 會持續輸出同樣的 NDJSON 串流，供 SSH 監控或其他程式接收，直到程序結束。

可用軟體資料模擬多張 GPU：

```bash
vital --demo-gpus 4
vital --json --demo-gpus 4 -i 1 -n 3
```

`--demo-gpus 數量` 以指定正整數數量的模擬 GPU 取代 GPU 讀值。GPU 名稱與狀態會標示模擬來源，JSON 每張卡都有 `simulated: true`。CPU、記憶體、磁碟、網路與主機程序仍採用真實讀值；省略此選項便讀取硬體 GPU。

## 數值與感測器

- 點擊概覽或磁碟／網路的掛載點，可依容量檢視各目錄。Enter 進入目錄、Backspace 返回上層、R 重新掃描、Esc 關閉。僅在需要時掃描。
- 容量使用 KiB、MiB、GiB 等二進位單位；磁碟依序顯示已用、剩餘、總計。
- 記憶體條以不同顏色顯示一般已用、Shared、Cache 與空閒；頂端已用量包含 Shared 記憶體。Cache 合併 Buffers 與可回收核心快取（SReclaimable），並扣除已單獨顯示的 Shared，讓色塊加總等於實體 RAM。
- 可用量（available）是作業系統估計可供新程序使用的 RAM，另行顯示。文字、硬體頁與 JSON 保留原始欄位；其中已用為 `total - available`，原始 cache 包含 Shared、Buffers 另列，因此與記憶體條的分類不同。Windows 不提供的記憶體欄位顯示 `—`，JSON 為 `null`。
- 終端主畫面的 CPU 與每張 GPU 即時趨勢固定為 0–100%，依取樣順序連續顯示，最多保留 90 筆。多張 GPU 各有獨立歷史；在 GPU 區塊或 GPU 頁捲動可查看所有卡片。
- CPU、GPU 核心與顯存時脈用 MHz 表示，RAM 傳輸速率用 MT/s。讀不到 RAM 速率時，介面顯示 `—`，JSON 的 `memory.speeds_mts` 為空陣列。
- 磁碟圖表顯示各裝置合計的讀寫速度。兩條趨勢以畫面上的最高讀值共用同一刻度，最多保留 90 筆取樣。
- 程序 CPU 使用率以單一邏輯核心為 100%，多執行緒程序可超過 100%；整體 CPU 與各核心的忙碌百分比不含 idle、iowait。
- Linux 的 CPU 溫度來自硬體感測器，CPU 功率由 RAPL 封裝能耗差值算出。
- GPU 程序的 GPU% 來自 NVML 最近的 SM 使用率樣本；沒有近期樣本或硬體不支援時顯示 `—`。顯存百分比為該程序占整張卡顯存總量的比例，主記憶體為 RSS。
- 感測器不存在或讀取權限不足時顯示 `—`，JSON 為 `null`。CPU 頁會顯示功率讀取狀態。

### 各平台的資料來源與支援範圍

WSL2 請在 Linux 發行版內安裝與執行；CPU、記憶體與程序數值來自 WSL 環境。NVIDIA GPU 透過 Windows 驅動程式提供的 NVML 讀取。WSL 的 GPU 程序清單可能不完整；逐程序 GPU 使用率顯示 `—`，避免混用 Windows 與 Linux PID。驅動程式未提供的逐程序顯存也顯示 `—`，JSON 為 `null`。參閱 [NVIDIA 的 WSL 支援範圍](https://docs.nvidia.com/cuda/wsl-user-guide/index.html#features-not-yet-supported)。

NVIDIA Jetson 平台的 CPU 與 GPU 共用系統 RAM，介面會顯示「共用系統 RAM」。目前的 sysfs 取樣不提供逐程序 GPU 資料、獨立顯存用量或單獨 GPU 功率；缺失數值在 JSON 中為 `null`。

Windows 版會顯示 CPU 拓撲、快取容量及磁碟忙碌率。Windows 有提供 RAPL Energy Meter 時，也會顯示 Intel CPU 封裝功耗。CPU 頁的 DPC 時間對應 JSON 的 `softirq` 欄位。Windows 快照的 `load` 和 `iowait` 為 `null`。

Windows 的 CPU 使用率支援單一處理器群組，通常最多 64 個邏輯處理器。[psutil 處理器群組問題](https://github.com/giampaolo/psutil/issues/2972)

Windows 的 NVIDIA GPU 數值來自驅動程式的 NVML。NVML 有提供的逐程序顯存會照常顯示；WDDM 下未提供時顯示 `—`，JSON 為 `null`。逐程序 GPU 使用率取決於驅動程式。[NVML 程序記憶體](https://docs.nvidia.com/deploy/nvml-api/latest/api/structnvmlProcessInfo__t.html)

## 效能與基準測試

系統監控的資源開銷會隨硬體規格、作業系統與執行中程序數大幅變化，因此以下列出完整的測試環境與量測方式，方便對照自身機器狀況。

### 測試環境

| 環境 | 作業系統 / 核心 | CPU | 記憶體 | GPU | 測試時程序數 | 執行檔大小 |
| --- | --- | --- | ---: | --- | ---: | ---: |
| **Linux 工作站** | Ubuntu 24.04.2 LTS（Linux 7.0） | AMD Ryzen Threadripper PRO 7965WX（24 核 / 48 執行緒） | 503 GiB | NVIDIA RTX 5090（32 GiB，NVML） | 1,333 | 7.16 MiB |
| **Windows 11 桌機** | Windows 11 家用版（Build 26300） | Intel Core i9-13900KF（24 核 / 32 執行緒） | 63.8 GiB | NVIDIA RTX 4090（NVML + PDH） | 404 | 6.76 MiB |

### 量測方式

- **CPU% 定義**：`100%` 代表**吃滿單一邏輯核心**（例如 `10%` ≈ 每秒耗費 `100 ms` CPU 時間，與總核心數無關）。
- **穩態量測**：更新間隔 `1 秒`（`-i 1`），先暖機 2 秒後連續量測 10 秒穩態；記憶體取峰值常駐記憶體（Linux 為 `RSS`，Windows 為 `WorkingSet64`）。
- **TUI 量測**：在真實終端環境下執行（Linux 為 `120 × 40` PTY；Windows 11 為原生主控台視窗）。
- **單次輸出（`--once` / `--json --once`）**：連續執行 5 次取中位數耗時，包含計算即時 CPU 與網路速率所需的初次取樣暖機間隔。

### Rust `v0.3.1` 實測數據（Linux 與 Windows）

| 模式（`-i 1`） | Linux 工作站（1,333 程序） | Windows 11 桌機（404 程序） |
| --- | --- | --- |
| **終端介面（TUI）** | 10.03% CPU（100.3 ms/s）· 40.26 MiB | 15.13% CPU（151.3 ms/s）· 49.62 MiB |
| **網頁儀表板（`--web`）** | 8.90% CPU（89.0 ms/s）· 34.66 MiB | 11.86% CPU（118.6 ms/s）· 50.23 MiB |
| **背景代理（`--agent`）** | 7.80% CPU（78.0 ms/s）· 30.29 MiB | 13.81% CPU（138.1 ms/s）· 45.87 MiB |
| **單次摘要（`--once`）** | 中位數 453.0 ms | 中位數 803.1 ms |
| **單次 JSON（`--json --once`）** | 中位數 463.5 ms（503.5 KiB） | 中位數 843.1 ms（171.6 KiB） |

> **補充說明**：
> - 在 Linux 上，TUI 畫面重繪相較 `--agent` 僅增加 **+2.23% CPU（22.3 ms/s）** 與 **+10.0 MiB 記憶體**；其餘耗時主要來自核心 `/proc` 掃描與 NVML 系統呼叫。
> - 在 Windows 上，逐程序 CPU、網路與 GPU 指標需透過 Windows OS API（PDH / IP Helper / NVML）查詢，單次系統呼叫成本高於 Linux `/proc`，但整體仍維持在單核約 12–15% 與 ~46–50 MiB 記憶體內。

### Rust 版 vs. 舊 Python 版對比（同一台 Linux 工作站，`-i 1`）

於同一台 Threadripper PRO 7965WX 工作站實測（Rust 版測試時程序數還比舊 Python 版多出約 14%）：

| 指標 | 舊 Python（優化前，1,165 程序） | 舊 Python（快取優化後，1,165 程序） | Rust `v0.3.1`（1,333 程序） | 相較舊 Python（優化前） |
| --- | ---: | ---: | ---: | ---: |
| **TUI CPU / 記憶體** | ~22% / 80.0 MiB | — | **10.03% / 40.26 MiB** | **CPU -54% · 記憶體 -50%** |
| **`--agent` CPU / 記憶體** | 17.1% / 42.8 MiB | 10.7% / — | **7.80% / 30.29 MiB** | **CPU -54% · 記憶體 -29%** |
| **`--web` CPU / 記憶體** | 15.8% / 51.9 MiB | 9.7% / — | **8.90% / 34.66 MiB** | **CPU -44% · 記憶體 -33%** |
| **Windows 單一執行檔大小** | 16.68 MB（PyInstaller） | 16.68 MB | **6.76 MiB** | **體積 -59%** |

實際開銷會隨程序數、核心數、GPU 驅動、終端機尺寸與更新頻率（`-i`）變動。若在低功耗裝置（如 Raspberry Pi、Jetson）上希望進一步降低背景負載，可調大更新間隔（例如 `vital -i 2` 或 `vital --agent -i 2`）。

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
