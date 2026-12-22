![Vital logo](docs/images/vital.png)

# Vital

**English** | [繁體中文](README.zh-TW.md)

![Vital overview showing clock speeds and disk throughput](docs/images/overview-en.png)

**System and GPU monitoring for developers, AI workloads, and workstations.**

Vital tracks Windows and Linux machines in a terminal and a responsive web dashboard. See what is using your resources now, find what caused a spike hours ago, and investigate the process behind it. History and events are stored locally; monitoring uses your existing SSH connections.

**v0.3.1** · Linux (x86_64, aarch64) / Windows / WSL2 / NVIDIA Jetson platform · English / Traditional Chinese

[Install](#getting-started) · [History & alerts](#history-and-alerts) · [Multiple hosts & mobile](#web-dashboard-multiple-hosts-and-phones) · [CLI & JSON](#sampling-and-export) · [License](LICENSE)

## What you can do

| Situation | Workflow |
| --- | --- |
| A training run slowed down or ran out of memory overnight | Open **History** (`h`), choose RAM or VRAM, and inspect the processes recorded at the peak. In the browser, scrub the timeline and open a process to see its command. |
| GPU memory is occupied but utilization is low | Open **Events** (`a`) to find sustained idle GPU allocations and resource pressure. Inspect the associated process, then use the local terminal's `d` dialog to suspend, resume, or terminate it when appropriate. |
| Several workstations are running experiments | Press `w`, add hosts via SSH, and switch between them in the browser. Each host has its own history and events, available for review even after it disconnects. |

### Start here

After [installing Vital](#getting-started), run `vital` (or double-click the built `vital.exe` on Windows). Press `F2` for tools, `w` for the browser dashboard, `h` for history, and `a` for events. The display updates every second by default; history records every five seconds and retains seven days.

Open the local dashboard at [http://127.0.0.1:8765](http://127.0.0.1:8765) after pressing `w` or running `vital --web`. For access from another computer or phone, see [Tailscale and SSH access](#open-the-dashboard-from-a-phone-or-another-computer).

The browser dashboard keeps collecting after the terminal closes. For a dedicated recorder without an interface, run `vital --record`. Use `vital --json` for scripts, or `vital --agent --interval 2` for an ongoing NDJSON stream.

Vital is publicly viewable for evaluation. See [LICENSE](LICENSE) for usage and commercial licensing terms.

## Interface

### Web dashboard

Monitor several hosts, review live resource usage, and trace a historical peak back to its recorded processes.

![Vital web dashboard — live CPU, RAM, GPU and VRAM monitoring, history and process list](docs/images/vital-web-live-en.png)

**Events and history replay** — open an alert and inspect the snapshot at the recorded peak.

![Vital events — offline host, GPU memory pressure and idle GPU alerts](docs/images/vital-web-events-en.png)

![Vital history replay — VRAM peak of 98.5% and the processes recorded at that moment](docs/images/vital-web-history-en.png)

**Mobile layout** — host selection, resource cards, history and bottom navigation.

<img src="docs/images/vital-web-phone-zh-TW.png" alt="Vital mobile dashboard in Traditional Chinese" width="360">

All web screenshots show the actual v0.3.0 interface running with illustrative demo data. The mobile screenshot uses a 500-pixel-wide browser viewport.

### Terminal interface

Terminal screenshots use sample data.

<details>
<summary>More terminal views</summary>

![Vital GPU core and VRAM clocks with process usage](docs/images/gpu-en.png)

![Disk read and write charts with per-device I/O](docs/images/storage-en.png)

**Traditional Chinese interface**

![Vital overview in Traditional Chinese](docs/images/overview-zh-TW.png)

![Vital GPU processes in Traditional Chinese](docs/images/gpu-zh-TW.png)

![Vital disk throughput in Traditional Chinese](docs/images/storage-zh-TW.png)

</details>

| Tab | Contents |
| --- | --- |
| Overview | CPU, memory, GPU, and network summaries, top network processes, per-core load, process search, and disk capacity with live read and write trends |
| CPU | CPU clock and per-core usage, user, sys, iowait, and idle time, plus core, socket, and NUMA topology |
| Processes | Sort by any column and search by name, full command, PID, or user |
| GPU | Core and VRAM clocks, usage, VRAM, temperature, power, and fan speed for each NVIDIA GPU, plus per-process GPU%, CPU%, VRAM, and RAM |
| Disk / Network | Disk read and write charts, per-device I/O and IOPS, filesystem capacity, and network traffic by process and interface |
| Hardware | CPU model, CPU caches, OS version, RAM transfer rate, memory usage, cache, and swap |

Wide terminals display core load in multiple columns. Narrow terminals use a scrollable vertical layout. Short terminals (below 32 rows) and phone-sized terminals (below 60 columns) show a compact CPU, RAM, GPU, VRAM and swap summary. On phone-sized terminals, the process and GPU tables put the PID, utilization, memory and name first. The selected process stays selected by PID while it remains in the displayed list, even when live rankings change.

Click a network process in the overview to see its command. Press `5` for the receive and send rates of each process, ranked by combined rate. Click a row or press Enter to open its full command.

Run `sudo .venv/bin/vital` on Linux or WSL2 to measure TCP and UDP. A standard launch reads TCP socket counters. On Windows, run Vital as administrator to measure TCP and UDP.

## Getting Started

### Requirements

- Linux (x86_64 or aarch64, glibc 2.28+), WSL2, or native Windows (x86_64).
- Prebuilt single-file Rust binaries (`vital-linux-x86_64`, `vital-linux-aarch64`, `vital.exe`) require no Python or runtime installation. Building from source requires Rust (`cargo` 1.75+); the legacy Python CLI requires Python 3.10+.
- A terminal with Unicode support. The Traditional Chinese interface also needs a Chinese font.
- Discrete NVIDIA GPUs (including multi-GPU hosts) are read through the driver's NVML library. The NVIDIA Jetson platform (JetPack 5/6) uses GPU load, core clock, and temperature readings exposed by the system.

### Download Prebuilt Binaries (Recommended)

Download the single-file binary for your platform from [GitHub Releases](https://github.com/susuky/system_monitor/releases):

- **Linux x86_64 / WSL2**: `vital-linux-x86_64`
- **Linux ARM64 (aarch64 / NVIDIA Jetson / Raspberry Pi)**: `vital-linux-aarch64`
- **Windows x86_64**: `vital.exe` (double-click or run from PowerShell / Windows Terminal)

```bash
chmod +x vital-linux-x86_64
mkdir -p "$HOME/.local/bin"
mv vital-linux-x86_64 "$HOME/.local/bin/vital"
vital
```

### Build from Source (Rust)

```bash
git clone https://github.com/susuky/system_monitor.git
cd system_monitor
cargo build --release
mkdir -p "$HOME/.local/bin"
ln -sf "$PWD/target/release/vital" "$HOME/.local/bin/vital"
vital --lang en
```

### Legacy Python CLI (Linux / WSL2)

```bash
git clone https://github.com/susuky/system_monitor.git
cd system_monitor
python3 -m venv .venv
.venv/bin/python -m pip install -e .
source .venv/bin/activate
vital --lang en
```

From the project directory, `./vital.sh` also runs Vital without activating the virtual environment.

### Install on Windows

In PowerShell, with Python 3.10 or later:

```powershell
git clone https://github.com/susuky/system_monitor.git
cd system_monitor
python -m venv .venv-windows
.\.venv-windows\Scripts\python.exe -m pip install -e .
.\.venv-windows\Scripts\vital.exe
```

To build a standalone executable with the Vital icon, install PyInstaller once, then run the build script. `-InstallDesktop` updates the copy on your Windows desktop:

```powershell
.\.venv-windows\Scripts\python.exe -m pip install "pyinstaller>=6,<7"
powershell -ExecutionPolicy Bypass -File .\scripts\build_windows.ps1 -InstallDesktop
```

The build creates `dist\vital.exe` and copies it to your desktop. Double-click that file to launch Vital. You can also place the standalone executable in a folder on your user `Path` to run `vital` from any directory. To use another Python environment for the build, pass `-Python "C:\path\to\python.exe"`.

When PowerShell allows local scripts, `.\vital.ps1` also launches Vital and forwards its arguments:

```powershell
.\vital.ps1 --json | ConvertFrom-Json
```

### Deploy Windows from the same repository

Keep Linux and Windows changes in this checkout. Run the deployment script on native Windows; it retrieves the current source through the existing SSH connection, runs the native Windows tests, builds the standalone executable, updates the desktop copy, and launches it.

For example, if `build-host` is an existing SSH alias and `/home/user/system_monitor` is the source checkout, use PowerShell:

```powershell
scp build-host:/home/user/system_monitor/scripts/deploy_windows.py .\deploy_windows.py
python .\deploy_windows.py --host build-host --source /home/user/system_monitor --destination "$env:LOCALAPPDATA\VitalBuild"
```

Use `--ssh "C:\Program Files\Git\usr\bin\ssh.exe"` for Git for Windows SSH, or `--ssh-config "C:\path\to\config"` for a specific SSH configuration. `--prepare-only` synchronizes source and installs build dependencies. `--no-launch` installs the desktop executable without opening it.

The destination is a build directory: its `source/` directory is replaced on each deployment, while the Python environment is retained. Source changes, including uncommitted changes and new files allowed by `.gitignore`, come from the repository on the SSH host. The finished executable is also copied back to that repository's `dist/vital.exe`.

### CPU temperature on Windows

HWiNFO is optional and supplies the live CPU package temperature on Windows. Run HWiNFO in **Sensors-only** mode. In **Configure Sensors → HWiNFO Gadget**, enable **Enable reporting to Gadget**. Select **CPU Package** under the Intel CPU's DTS group or **CPU (Tctl/Tdie)** on AMD, then check **Report value in Gadget** for that sensor. [HWiNFO Gadget setup](https://docs.rainmeter.net/tips/hwinfo/)

### Run `vital` from Any Directory on Linux or WSL2

From the project directory, create a command link for your account:

```bash
mkdir -p "$HOME/.local/bin"
ln -s "$PWD/.venv/bin/vital" "$HOME/.local/bin/vital"
export PATH="$HOME/.local/bin:$PATH"
```

Add the last line to your shell's startup file, such as `~/.bashrc` for Bash, to make `vital` available in new terminals. Normal monitoring does not require root privileges.

To read restricted CPU power counters, run from the project directory:

```bash
sudo .venv/bin/vital
```

### Language

```bash
vital --lang en
vital --lang zh-TW
```

The default language is Traditional Chinese. Press `l` to switch languages in the interface. The choice also applies to help and text reports and is saved in `~/.config/vital/config.json`, or `$XDG_CONFIG_HOME/vital/config.json`.

## Controls

Click a column heading to sort. Click it again to reverse the order, and a third time to restore the table’s default order.

| Key | Action |
| --- | --- |
| `1`–`6` | Switch tabs |
| `Space` | Pause or resume display updates; recording continues |
| `F2` | Open Tools |
| `h` | Open history |
| `a` | Open alert events |
| `s` | Open settings |
| `d` | Inspect and control the selected process |
| `t` | Switch between process tree and flat list |
| `w` | Open the web dashboard and SSH hosts |
| `?` | Show keyboard shortcuts |
| `/` | Search processes |
| `Esc` | Close the current dialog, or clear the search and return to the table |
| `c` / `m` | Sort processes by CPU / memory |
| `b` | Sort cores by ID or usage |
| `l` | Switch between English and Traditional Chinese and save the choice |
| `↑` / `↓` | Select a process |
| `←` / `→` | Scroll the table horizontally; the PID stays visible |
| `Home` / `End` | Jump to the beginning / end of the table's columns |
| `Enter` | Open the selected process's full command |
| `k` | Force-end the selected process in Overview or Processes after confirmation |
| `Ctrl+C` | Copy selected text (or the entire command if nothing is selected) in the full-command window; quit elsewhere |
| `q` or right-click | Quit from the main screen |

Use the `>1%` checkbox in Overview or CPU to show only busy cores. Overview lists the top 100 processes. The Processes tab lists all matching processes, and the GPU tab lists compute and graphics processes.

The full-command window wraps long commands. Drag-selecting text automatically copies on mouse release; right-clicking on text copies the selection (or full command) without closing; `Ctrl+C` also copies (via OSC 52 over SSH and native clipboard locally). Use arrow keys, `PageUp` / `PageDown`, or `Home` / `End` to scroll, and right-click a blank area or press `Esc` to close it. Clicking a PID or process name in Overview's GPU panel also opens its full command. The full-command window opened from the Overview or Processes list also has a clickable **Kill** action.

## Swap / page files

Click Swap in the Memory card or press `v` to inspect device capacity, paging rates and processes ranked by swap use. Linux reads VmSwap; on Windows the process ranking is private commit and the paging rates include file-backed pages. On Linux, select **C Clear Swap**, confirm the available RAM and authenticate if prompted. Vital moves pages back into RAM and re-enables the original active swap devices in the background. Esc or right-click returns to the dashboard during clearing; the Memory card shows progress and completion is announced in-app.

## Process Investigation

Select a process and press `d` to inspect its executable, working directory, parent, elapsed time, priority, memory, threads, open files, network connections, and GPU allocation. **Refresh** reads the current details again.

The dialog provides **Suspend**, **Resume**, **Terminate**, **Kill**, and **Low / Normal / High** priority. Confirm the displayed PID and command before an operation. Vital checks the process creation time again when applying the action, so an exited process's reused PID is rejected. The dialog reports permission failures and processes that have already exited.

Linux priorities map to nice values 10, 0, and −5; raising priority requires the corresponding OS permission. Windows uses Below Normal, Normal, and High priority classes.

Press `t` in Overview or Processes to switch between the flat list and process tree. `CPU Σ%` and `RAM Σ` include that process and all descendants. Each row represents its own subtree; RAM is summed RSS, including shared pages counted in multiple processes. Searching the tree keeps ancestor rows visible so the matching process stays in context.

## History and Alerts

History recording is enabled by default, with one sample every **5 seconds** and **7 days** of retention. Open **Settings** with `s` to change the refresh interval, recording interval, retention, or alert rules. These saved changes are picked up by running terminal, web, and `--record` collectors. Leave an individual threshold blank to disable that rule.

Press `h` to choose a host, time range, and metric. Select a row to inspect the process snapshot at that metric's peak. The web dashboard also lets you click the chart or move the timeline, then choose **Back to live** to resume current readings.

Recorded snapshots retain the top eight CPU consumers, the top eight RAM consumers, and GPU processes, with overlapping entries combined. The original process count is also retained. With recording enabled, alerts save additional snapshots when they open, reach a new peak, or recover, so the event's recorded time points to the relevant values and processes.

Timeline data groups samples into intervals. The charts show interval maxima; the JSON history API returns both averages and maxima. Fields such as `cpu_max_at` and `memory_max_at` identify the original sample time of each peak. **Export CSV** downloads the selected host and time range with averages, maxima, and sample counts.

Press `a` for active or past events. An event records its host, resource, threshold, peak, and associated processes. **Acknowledge** marks it as read; a later recovery updates the same event. Repeated high readings belong to one incident, and a new incident after recovery starts unread.

| Rule | Default |
| --- | --- |
| CPU utilization | At least 95% for 30 seconds |
| RAM usage | At least 90% for 30 seconds |
| GPU memory usage | At least 95% for 30 seconds |
| GPU temperature | At least 85°C for 30 seconds |
| Disk usage | At least 90% for 30 seconds |
| GPU idle with allocated memory | At most 5% utilization for 300 seconds, with at least 1 GiB allocated by compute processes |
| SSH host offline | Recorded when the connection fails; recovered after fresh data arrives |

To keep recording while you close the interactive terminal view, run a separate recorder:

```bash
vital --record
```

Leave that process running in its terminal or persistent session. It follows the saved recording and alert settings. `Space` pauses only the interactive display; collection, history, and alerts continue.

| Data | Location |
| --- | --- |
| Settings, Linux and Windows | `$XDG_CONFIG_HOME/vital/config.json`, or `~/.config/vital/config.json` |
| History, Linux | `$XDG_DATA_HOME/vital/history.sqlite3`, or `~/.local/share/vital/history.sqlite3` |
| History, Windows | `%LOCALAPPDATA%\vital\history.sqlite3`; `XDG_DATA_HOME` takes precedence when set |

History and events are stored on the machine running the recorder or web dashboard. The SSH `--agent` stream supplies live samples to that dashboard. Simulated GPU sessions use a separate `demo:` host in history.

The browser URL preserves the selected host, metric, historical timestamp, and GPU device. Reload it, bookmark it, or reopen it to continue the same investigation. Switching CPU, RAM, and GPU keeps the selected time. GPU incidents focus the affected device and its process memory; select **GPU N ×** to clear the device filter.

Events support host, keyword, date range, and active-status filters, including process names and PIDs. Select unread events to mark them read together. Unread active incidents appear first, and event filters are preserved in the URL.

Normal history follows the retention period. Retained incidents keep their exact peak snapshot, and offline incidents keep the last snapshot before disconnection. Those older snapshots are removed when the referencing events expire.

### Notifications while you are away

In **Settings → Notifications**, choose **Slack**, **Discord**, or **Custom webhook (JSON)**, paste the receiving webhook URL, and select **Save & test**. The page reports delivery or the receiver's HTTP error. Clear the URL and save to turn notifications off.

Vital sends one message when an alert opens and one when it recovers, including the host, resource, reading, and threshold. Continued high readings update the event without sending another message each sample. Delivery runs in the background while Vital is running, so the browser can be closed. Local resource alerts and remote-host offline/recovery events use the same destination.

Create a destination using the [Slack incoming webhook guide](https://docs.slack.dev/messaging/sending-messages-using-incoming-webhooks/) or [Discord webhook documentation](https://docs.discord.com/developers/resources/webhook). The JSON format is intended for a receiver you control. Notification settings are saved with the other Vital settings.

## Web Dashboard, Multiple Hosts, and Phones

Press `w` to start or open the background dashboard. Its collector continues after the terminal interface closes. To run the web server directly:

```bash
vital --web
```

Open [http://127.0.0.1:8765](http://127.0.0.1:8765). Desktop and phone layouts provide host switching, resource charts, process search, history replay, events, settings, and CSV export. The default listener is loopback (`127.0.0.1`), port `8765`; a saved `web_port` setting changes the default. To use a different available port for a manual web launch, run `vital --web --port 8766` and open that port in the browser. The web interface supports monitoring and investigation; local process control is available in the terminal's `d` dialog.

### Add an SSH Host

Install Vital on the remote host and use an SSH connection that already works without an interactive password prompt. In the dashboard, choose **Hosts → +** or **Settings → SSH hosts → Add host**.

| Field | Example |
| --- | --- |
| Name | GPU workstation |
| SSH target | `user@gpu-server`, or an existing SSH alias |
| Agent command (Advanced) | `vital --agent --interval 2` |

An absolute executable path works when the remote SSH shell has a different `PATH`. For example, a Linux host with Vital installed in the user's local bin directory can use:

```text
/home/user/.local/bin/vital --agent --interval 2
```

The agent continuously emits one JSON snapshot per line. The dashboard records each host separately, shows connection failures, and reconnects when the host returns. While a host is offline, select a recorded time in its history to review past GPU readings and recorded processes. The local dashboard and local collector remain available. Check connections, edit, or remove hosts in **Settings → SSH hosts**. The add-host dialog links to remote installation instructions; custom executable paths belong in **Advanced**.

### Open the Dashboard from a Phone or Another Computer

#### Tailscale (direct browser access)

Connect the monitoring host and your phone or computer to the same tailnet. On the monitoring host, start Vital with its Tailscale IPv4 address as the listener:

Linux / WSL2 (with Tailscale available in that environment):

```bash
vital --web --host "$(tailscale ip -4)" --port 8765
```

Windows (PowerShell):

```powershell
vital --web --host (tailscale ip -4) --port 8765
```

For the standalone Windows build, replace `vital` with `.\vital.exe`.

Open `http://<tailscale-ip>:8765` on the connecting device. With MagicDNS enabled, `http://<machine-name>:8765` works as well. Run `tailscale ip -4` on the monitoring host to get the address.

Use that same URL on the monitoring host if Vital is bound to the Tailscale address. A manual launch replaces the loopback-only web launch for this workflow; use one dashboard collector per host to avoid redundant recording. The dashboard has no built-in login and permits settings changes, so bind it to a trusted private network.

#### SSH port forwarding

Run `vital --web` on the monitoring host and forward its loopback port through your existing SSH connection:

```bash
ssh -N -L 8765:127.0.0.1:8765 user@monitor-host
```

Then open [http://127.0.0.1:8765](http://127.0.0.1:8765) on the connecting device. In a phone SSH client, configure a local forward from port `8765` to `127.0.0.1:8765` on the host and keep the connection active while using the browser. If you changed the web port, use the actual port in the SSH forwarding destination.

### Troubleshooting

| Symptom | Action |
| --- | --- |
| Tailscale connection refused | Check that Vital was started with `--host` set to the monitoring host's Tailscale IP, that both devices are connected to the tailnet, and that its access rules and host firewall permit TCP port 8765. |
| Web dashboard does not open | Check `web.log` next to the history database. If the configured port is occupied, choose an unused port with `--web --port PORT`. |
| SSH host appears offline | Test `ssh -o BatchMode=yes user@gpu-server vital --version`. Check the displayed SSH error and the remote agent path. Existing recorded history remains accessible. |
| Windows GPU process VRAM shows `—` | The NVIDIA driver has not supplied the per-process reading. Inspect the GPU's total VRAM and the process command; unavailable readings remain `null` in JSON. |

## Sampling and Export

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

`--text` (also `--once`) prints one resource summary without opening the interactive interface. `--samples` includes per-core user, system, iowait, idle, and busy percentages, similar to `mpstat 1 5`. Vital waits one sampling interval at startup to calculate CPU usage and transfer rates. The minimum interval is 0.2 seconds.

`--json` exports a complete snapshot for scripts and agents. With `--samples`, it writes one JSON object per line (NDJSON), flushing each sample as it arrives. Sampling supports redirected input and output; JSON runs without loading the terminal UI. JSON field names are independent of the interface language. `--agent` runs the same NDJSON stream continuously until stopped, for SSH monitoring or another consumer.

To view several GPUs using software-generated readings:

```bash
vital --demo-gpus 4
vital --json --demo-gpus 4 -i 1 -n 3
```

`--demo-gpus COUNT` replaces GPU readings with the specified positive number of simulated GPUs. GPU names and status identify the simulation, and each GPU has `simulated: true` in JSON. CPU, memory, disks, network, and host processes continue to show real readings. Omit the option to read hardware GPUs.

## Metrics and Sensors

- Click a mount in the Overview or Disk / Network table to explore directory sizes. Enter opens a directory, Backspace goes up, R rescans, and Esc closes the explorer. Scanning runs only while requested.
- Sizes use binary units: KiB, MiB, and GiB. Disks list used, free, and total space, in that order.
- The memory bar separates ordinary used RAM, shared RAM, cache, and free RAM. The used total above it includes shared RAM. Cache combines buffers and reclaimable kernel cache (`SReclaimable`), with shared RAM deducted so the segments add up to total RAM.
- Available RAM is the operating system's estimate of memory usable by new processes, shown separately. Text output, the Hardware tab, and JSON retain raw fields: used is `total - available`, raw cache includes shared RAM, and buffers are separate. These raw categories differ from the bar's segments. Unsupported memory fields on Windows appear as `—`, or `null` in JSON.
- The terminal’s live CPU and per-GPU charts use a fixed 0–100% scale, showing up to 90 consecutive samples. Each GPU has its own history; scroll the GPU panel or GPU tab to see every card.
- CPU, GPU core, and VRAM clocks use MHz. RAM transfer rates use MT/s. An unavailable RAM rate appears as `—`, with an empty `memory.speeds_mts` array in JSON.
- Disk read and write charts show total throughput across devices. The two traces share a scale based on the peak in the visible samples. Vital keeps up to 90 samples.
- Process CPU usage treats one logical core as 100%, so multithreaded processes can exceed 100%. Overall and per-core busy percentages exclude idle and iowait.
- On Linux, CPU temperature comes from hardware sensors. CPU power comes from changes in RAPL package energy counters.
- Per-process GPU% comes from recent NVML SM utilization samples. It is shown as `—` when no recent sample is available or the hardware does not support it. VRAM percentage is the process's share of the GPU's total VRAM; process RAM is RSS.
- Unavailable sensors and permission-restricted readings appear as `—`, or `null` in JSON. The CPU tab shows the status of power readings.

### Platform-specific readings

On WSL2, install and run Vital inside your Linux distribution. CPU, memory, and process values describe the WSL environment. NVIDIA GPU data comes from NVML provided by the Windows driver. The GPU process list may be incomplete, and per-process GPU usage is shown as `—` to avoid mixing Windows and Linux PIDs. Per-process VRAM is also shown as `—` when the driver does not provide it, or `null` in JSON. See [NVIDIA's WSL support limitations](https://docs.nvidia.com/cuda/wsl-user-guide/index.html#features-not-yet-supported).

On the NVIDIA Jetson platform, the CPU and GPU share system RAM, so Vital displays `Shared system RAM`. The current sysfs source does not provide per-process GPU data, dedicated VRAM usage, or separate GPU power readings. Missing values are `null` in JSON.

On Windows, Vital reads CPU topology and cache sizes, disk active time, and Intel CPU package power where Windows exposes a RAPL Energy Meter. The CPU tab shows DPC time, stored as `softirq` in JSON. Linux load average and iowait are `null` in Windows snapshots.

Windows CPU utilization support covers a single processor group, typically up to 64 logical processors. [psutil processor group issue](https://github.com/giampaolo/psutil/issues/2972)

Windows NVIDIA GPU readings use the driver's NVML library. Vital preserves valid per-process VRAM readings returned by NVML. When NVML does not provide per-process VRAM under WDDM, Vital shows `—`, or `null` in JSON. Per-process GPU usage depends on the driver. [NVML process memory](https://docs.nvidia.com/deploy/nvml-api/latest/api/structnvmlProcessInfo__t.html)

## Performance & Benchmarks

Because monitoring overhead depends heavily on hardware, OS, and the number of running processes, the measurements below list the full machine specifications and methodology.

### Test Environments

| Environment | OS / Kernel | CPU | RAM | GPU | Active Processes | Binary Size |
| --- | --- | --- | ---: | --- | ---: | ---: |
| **Linux Workstation** | Ubuntu 24.04.2 LTS (Linux 7.0) | AMD Ryzen Threadripper PRO 7965WX (24C / 48T) | 503 GiB | NVIDIA RTX 5090 (32 GiB, NVML) | 1,333 | 7.16 MiB |
| **Windows 11 Desktop** | Windows 11 Home (Build 26300) | Intel Core i9-13900KF (24C / 32T) | 63.8 GiB | NVIDIA RTX 4090 (NVML + PDH) | 404 | 6.76 MiB |

### Methodology

- **CPU% scale**: `100%` equals **one full logical CPU core** (so `10%` ≈ `100 ms` of CPU time per second, regardless of total core count).
- **Steady-state runs**: `1s` refresh interval (`-i 1`), 2-second warmup followed by 10 seconds of steady-state sampling. Memory is peak resident memory (`RSS` on Linux, `WorkingSet64` on Windows).
- **TUI runs**: Measured in a real terminal (`120 × 40` PTY on Linux; native Windows console on Windows 11).
- **One-shot runs (`--once` / `--json --once`)**: Median wall-clock time across 5 runs, including the initial delta window required to measure live CPU and network rates.

### Rust `v0.3.1` Results (Linux & Windows)

| Mode (`-i 1`) | Linux Workstation (1,333 procs) | Windows 11 Desktop (404 procs) |
| --- | --- | --- |
| **Terminal UI (TUI)** | 10.03% CPU (100.3 ms/s) · 40.26 MiB | 15.13% CPU (151.3 ms/s) · 49.62 MiB |
| **Web Dashboard (`--web`)** | 8.90% CPU (89.0 ms/s) · 34.66 MiB | 11.86% CPU (118.6 ms/s) · 50.23 MiB |
| **Agent (`--agent`)** | 7.80% CPU (78.0 ms/s) · 30.29 MiB | 13.81% CPU (138.1 ms/s) · 45.87 MiB |
| **One-shot (`--once`)** | 453.0 ms median | 803.1 ms median |
| **JSON One-shot (`--json --once`)** | 463.5 ms median (503.5 KiB) | 843.1 ms median (171.6 KiB) |

> **Notes**:
> - On Linux, the incremental cost of rendering the full TUI on top of `--agent` is only **+2.23% CPU (22.3 ms/s)** and **+10.0 MiB RAM**; most remaining CPU time is spent in kernel `/proc` and NVML calls.
> - On Windows, per-process CPU, network, and GPU telemetry queries Windows OS APIs (PDH / IP Helper / NVML), which have higher per-call overhead than `/proc` on Linux, while still staying around ~12–15% of a single core and ~46–50 MiB RAM.

### Rust vs. Legacy Python (Same Linux Workstation, `-i 1`)

Measured on the same Threadripper PRO 7965WX workstation (the Rust test even ran under a higher process load of 1,333 vs. 1,165 processes):

| Metric | Legacy Python (original, 1,165 procs) | Legacy Python (cached, 1,165 procs) | Rust `v0.3.1` (1,333 procs) | vs. Original Python |
| --- | ---: | ---: | ---: | ---: |
| **TUI CPU / RAM** | ~22% / 80.0 MiB | — | **10.03% / 40.26 MiB** | **-54% CPU · -50% RAM** |
| **`--agent` CPU / RAM** | 17.1% / 42.8 MiB | 10.7% / — | **7.80% / 30.29 MiB** | **-54% CPU · -29% RAM** |
| **`--web` CPU / RAM** | 15.8% / 51.9 MiB | 9.7% / — | **8.90% / 34.66 MiB** | **-44% CPU · -33% RAM** |
| **Windows Standalone Binary** | 16.68 MB (PyInstaller) | 16.68 MB | **6.76 MiB** | **-59% size** |

Overhead scales with process count, core count, GPU driver, terminal size, and refresh interval (`-i`). If you want lower background overhead on low-power machines (such as Raspberry Pi or Jetson), increase the refresh interval (e.g. `vital -i 2` or `vital --agent -i 2`).

## Copyright

Third-party dependencies retain their respective licenses.

```text
Copyright © 2026 Hao-Ping Lin (@susuky). All rights reserved.

This repository is publicly accessible for viewing and evaluation only.
No license is granted to use, copy, modify, redistribute, sublicense,
or use this software commercially without prior written permission
from the copyright holder.
```

See [LICENSE](LICENSE) for the full notice.
