# TaskE

A Windows x64 resource monitor built with Rust, GPUI and Direct3D 11. Run the installer as a regular user or open `TaskE.exe` from the extracted portable ZIP. The build uses the Microsoft Visual C++ x64 runtime.

## Using TaskE

- **Resource monitor** — In Edit mode, drag any widget to the marked position in the grid or detail sidebar. The other widgets shift in order. With an odd number of widgets, the first spans both columns. Click a widget for a larger chart and range statistics. The sidebar shows CPU, GPU and disk models, plus RAM module sizes, type and configured speed when space allows. Click the grid icon or press Esc to return. Hover over the chart to see a timestamp and value.
- **Processes** — Click an app row with a chevron to expand its processes. Each group shows combined usage and the app name from Windows, falling back to the filename without `.exe`. Expanded rows show the executable name and PID. Processes with the same executable path share a row. If Windows withholds a path, TaskE groups unresolved processes by image name separately. Type a PID to find an individual process. Right-click a row to inspect the file path, command line, owner, start time, resource use and other details. The arrows in the window switch between processes in the group. Press Esc to close it. **Open file location** applies to the displayed PID.
- **Ending processes** — Right-click the group, choose **End group** and confirm the count. To end one process, expand the group, right-click its row and choose **End task**. Unsaved changes can be lost. TaskE checks the PID and creation time of each original member. Processes that start after you open the details window are excluded. Groups with unverified paths have individual actions only. Windows can restrict access to protected processes. TaskE reports any failures.
- **Services** — Running services appear first. Right-click for Start, Stop or Restart. The available commands depend on the service state and whether it accepts stop requests. The list refreshes about every five seconds while visible. The description column uses the service display name. Groups are shown where available.
- **Autostart** — Enabled entries appear first, with names sorted alphabetically within each group. This indicates launch at sign-in, independent of whether the app is currently running. Includes Run and RunOnce entries, Startup folders, and installed packaged apps with readable startup task state. Click the Command cell to copy the full command, including arguments. Right-click an entry to copy, enable or disable it. RunOnce and policy-controlled entries stay read-only. Scheduled tasks are outside this list.
- **Processes, Services and Autostart** — In Edit mode, drag a header onto another header to move it. Right-click the header row to toggle columns or reset the layout. Name stays visible. Each tab saves its own layout. On Processes, GPU memory adds dedicated and shared bytes across adapters. Disk read and Disk write show separate rates. Threads and Handles show counts. Right-click a Resource monitor widget to choose visible widgets or reset the grid. Drag widgets to change their order. At least one stays visible.
- **Tables** — In Edit mode, drag a header divider to resize columns. TaskE remembers widths separately for each tab. Double-click a divider to reset that table. In either mode, click a header to sort, then click again to reverse. Only the active column shows an arrow. A newly selected column points down for A–Z, highest resource usage first, or enabled and running entries first. Type to filter, press Esc to clear or F5 to refresh. Hover for details. TaskE verifies the target again before applying a change. Windows may ask for administrator approval for a service or machine-wide startup entry.
- **Settings** — Choose Light or Dark and Left or Top tabs. Under General → Process groups, switch between App names and .exe names. In the top layout the cog sits beside the TaskE logo. With the sidebar, Settings stays at the bottom. In Edit mode, Reset restores the default widget layout. Select a graph update interval of 0.5, 1, 2 or 5 seconds.

Select **Edit mode** above Settings in the sidebar or the pencil beside the gear in the top bar. This unlocks tab, widget and column layout controls. Drag tabs to reorder them. Right-click a movable tab to show or hide tabs or choose **Reset tabs**. One tab always stays visible. Select **Done editing** or the checkmark to lock the layout. TaskE saves changes automatically and starts on the first visible tab with editing off. Ctrl+1 through Ctrl+5 open tabs in visible order. Ctrl+, opens Settings.

## App updates

TaskE checks the public [GitHub releases](https://github.com/chillyfrog123/LauncheR-Plugins/releases) at startup and every six hours while open. Only stable TaskE Windows builds qualify. Choose **Settings → Updates** to turn automatic checks off or **Check now** to check manually.

Click the notification to see the update, or dismiss it and use the dot on Settings to find it later. **View release on GitHub** opens the matching release in your browser. TaskE does not download or install anything automatically.

## Power and Internet

- **Power** shows current and average draw, cost and energy by day, week, month and lifetime. Switch between W and kWh or click a component for its graph. Settings → Power controls the tariff, estimates, component exclusions, recording and history reset.
- **Internet** shows received and sent bytes, live rates and top apps. Select a network adapter to narrow the ranking. Edit adapters hides filters without deleting their history. Settings → Internet controls units, app limits and breakdowns.
- **Settings → Services** shows TaskE's two optional monitors. Each has Start, Stop, Restart and Start with Windows. Switching autostart off leaves a running service active and allows manual starts. See [setup and storage](../service/README.md).
- In **Edit mode**, drag Power or Internet widgets to reorder them. Right-click a widget to hide, restore or reset widgets for that tab.

## Start with Windows

The installer registers TaskE for your Windows account and adds a Start menu shortcut. The portable build registers itself on first launch, so extract it to a permanent folder before opening it. Windows opens the TaskE window at sign-in and restores any enabled shortcuts.

To stop automatic launches, turn off **Settings → Integration → Start TaskE with Windows**. This removes TaskE’s sign-in command immediately and preserves your choice across upgrades and reinstalls. It leaves the current window, shortcuts and optional monitoring services alone. If you disable TaskE from the Autostart tab or Windows Task Manager, it stays off until you enable it again.

The installer and ZIP share one startup setting. When startup is on, Windows starts the last copy you opened. If you move the portable app, open it once from its new folder.

TaskE saves the registered command in `HKEY_CURRENT_USER\Software\TaskE\StartupCommand`. Turning the switch off saves an empty command and removes the **TaskE** value from the current user’s Windows **Run** key.

Before replacing or uninstalling TaskE, disable any shortcuts in **Settings → Integration** and close the window. To remove the installed app, use **Windows Settings → Apps → Installed apps**. To remove a portable copy, turn off startup before deleting the executable. Settings and history stay on disk. Uninstall any optional monitors separately in **Settings → Services** before removing TaskE.

## Shortcuts

In Settings → Integration, opt into Ctrl+Shift+Esc or select a custom Ctrl+Alt shortcut with a letter or digit. On keyboard layouts that use AltGr, pick a combination that leaves the characters you need available.

Enabling a shortcut starts a small session helper using the same executable. Pressing the shortcut brings the existing window forward, restoring it if minimized. When no monitor is open, it launches one. Closing the window stops the dashboard sampler. The shortcut helper and installed monitoring services can keep running. Disabling both shortcuts closes the helper. Sign-out ends it as well. If automatic startup is off, launch TaskE once after signing in to restore the saved shortcuts. Keep the executable in place while the helper is active.

The helper uses Windows hotkey registration. If Ctrl+Shift+Esc is already reserved, it uses an Escape-specific keyboard hook for that chord. No keystrokes are stored. Shortcut settings do not change the sign-in entry or replace Windows Task Manager. Other ways of opening Windows Task Manager remain available.

## History

**Settings → General → History** has independent switches for usage (CPU, GPU, disk, network) and memory (RAM and GPU memory). Both default to on. Switching one off clears that group from disk while keeping the charts available in this session. Switching it back on records new samples only. With both off, the history file contains only a header. **Open folder** opens the local TaskE data directory.

Preferences and resource monitor history live under `%LOCALAPPDATA%\TaskE` in `settings.json` and `history-v2.bin`. The app imports recent CPU, RAM, disk and network readings from `history-v1.bin` during migration. The old combined GPU readings cannot be attributed to individual GPUs. The legacy file remains available until either history switch is turned off. Graph history excludes startup commands and service details.

## Data and performance

TaskE uses Windows hardware interfaces without vendor-specific utilities. Features depend on the driver, firmware and available Windows counters. Unavailable readings appear as a dash. Restart TaskE after attaching or removing an external GPU to refresh adapter identities.

- On systems with multiple processor groups, TaskE uses the Processor Information total for CPU usage. If that counter is missing, it leaves CPU usage unavailable to avoid presenting one group as the whole machine.
- TaskE enumerates hardware GPUs with DXGI. When DXCore is available it helps distinguish integrated and discrete graphics. Otherwise TaskE estimates the memory pool from reported capacities. Per-process GPU memory counters are registered only while process sampling is active.
- Missing physical disk counters fall back individually to logical volume totals after a short warm-up. These can differ from physical disk traffic on virtualized or layered storage.

- A worker samples at the selected interval (one second by default) while the window is open, including while minimized. The graphs cover 60 seconds, 5 minutes, 1 hour, 6 hours or 12 hours. Gaps represent missing measurements.
- A rolling file covers 86,400 half-second slots. Each slot uses 44 bytes plus 8 bytes per GPU, with a 4 KiB header for the file. Batches flush about every 15 seconds and on normal exit. An abrupt shutdown can lose the last partial batch.
- CPU is the fraction of non-idle time. RAM shows physical memory usage. Each hardware GPU shows the busiest engine on that adapter, aggregating its processes. The second graph shows dedicated VRAM on discrete cards and shared memory on integrated GPUs. Disk shows aggregate active time and read/write rates. Network plots combined receive and send throughput across active hardware interfaces, using logical adapters when necessary. An em dash indicates an unavailable counter.
- Click a widget for its clock details. CPU frequency is estimated from Windows performance data. GPU frequency and dedicated memory clocks come from the graphics driver. RAM speed comes from the configured SMBIOS transfer rate. For recognized DDR types, TaskE derives the configured clock using [two transfers per clock cycle](https://www.kingston.com/en/support/technical/products/desktop-notebook-memory). Idle drivers can return unavailable values.
- TaskE loads local app icons on demand in the background. A generic icon stands in for missing or inaccessible resources. The process list uses the selected update interval. The header shows machine-wide readings. A new process needs two samples for rates. CPU is normalized across logical processors. RAM is the private working set. GPU is the process’s busiest hardware engine across adapters. An app’s GPU percentage sums those per-process readings, capped at 100%, so it can differ from a device graph. Disk and Network show read plus write and receive plus send in bytes per second. Activity from the [Windows process information extension](https://ntdoc.m417z.com/system_process_information_extension) depends on the OS build and may differ from adapter totals. TaskE displays unavailable counters as a dash and sorts them last. Process measurements stay in memory and sampling stops when you leave the tab.
- Windows supplies the readings through native APIs and performance counters. Only visible rows render. Longer graphs retain peaks and troughs per horizontal bucket. No polling scripts or browser runtime are needed.

## Build and verify

Use the stable MSVC Rust toolchain, Visual Studio C++ Build Tools, and a Windows SDK containing fxc.exe. The distribution profile enables thin LTO. The executable is generated under `target\dist\TaskE.exe`.

```powershell
cargo +stable-x86_64-pc-windows-msvc build --locked --profile dist
cargo +stable-x86_64-pc-windows-msvc test --locked --release
cargo +stable-x86_64-pc-windows-msvc test --locked --release --features ui-tests -- --include-ignored --test-threads=1
```

The live test requires available GPU and disk counters. The Direct3D test draws into a hidden window with isolated settings, synthetic graph samples and the machine’s actual read-only inventory. Its local screenshots under `target\ui` may contain application names and startup paths. The tests leave shortcuts, startup entries and services unchanged. The termination tests check identities and end only their own disposable, hidden child processes.
