<div align="center">

# TaskE

**Your PC, at a glance.**

A customizable Windows task manager and resource monitor built in Rust.

![Windows x64](https://img.shields.io/badge/Windows-x64-0078D4?style=flat-square&logo=windows)
![Rust](https://img.shields.io/badge/Rust-native-000000?style=flat-square&logo=rust)
![Version](https://img.shields.io/badge/release-v0.5.0-FF963C?style=flat-square)

[**Download TaskE**](https://github.com/chillyfrog123/TaskE/releases/latest) · [User guide](docs/usage.md) · [Build from source](#build-from-source)

</div>

![TaskE resource monitor, featuring CPU, dual GPUs, RAM, disk and network](docs/screenshots/dashboard.png)

## See what your system is doing

TaskE brings system monitoring, process management, services and startup apps together in a native desktop interface.

| Resource monitor | Processes |
| --- | --- |
| Live CPU, RAM, disk and network activity, with separate GPU and memory graphs for each adapter. | App icons, expandable process groups, per-process resource usage, filtering and detailed inspection. |
| ![Detailed CPU chart](docs/screenshots/cpu.png) | ![Expandable process groups](docs/screenshots/processes.png) |

### Make it yours

Change themes, move tabs to the top or side, reorder widgets and customize table columns. TaskE saves your layout automatically.

![Light theme with top navigation and detailed GPU and VRAM charts](docs/screenshots/light.png)

## Highlights

- **Live hardware monitoring** — configurable sampling, interactive charts, clock speeds and up to 12 hours of history.
- **Process management** — app or executable names, combined resource usage, expandable groups, process details and termination.
- **Services** — view service status and start, stop or restart supported services.
- **Autostart** — inspect and manage supported Windows startup entries.
- **Custom layouts** — rearrange tabs, widgets and table columns, choose light or dark mode.
- **Keyboard shortcuts** — optional Ctrl+Shift+Esc integration and custom Ctrl+Alt shortcuts.
- **Native Windows experience** — Rust, GPUI, Direct3D 11 and Windows performance counters.

The screenshots use synthetic monitoring and process data from TaskE's UI tests.

## Download

Get [TaskE.exe from the latest release](https://github.com/chillyfrog123/TaskE/releases/latest) and run it on Windows x64. The build uses the Microsoft Visual C++ x64 runtime. Some management actions may require administrator approval.

## Build from source

Install the stable MSVC Rust toolchain, Visual Studio C++ Build Tools, and a Windows SDK containing fxc.exe.

```powershell
cargo +stable-x86_64-pc-windows-msvc build --locked --profile dist
```

The executable is available at `target\dist\TaskE.exe`.

Run the release tests with:

```powershell
cargo +stable-x86_64-pc-windows-msvc test --locked --release
```

See the [user guide](docs/usage.md) for all controls, data sources, history behavior and additional verification commands.

---

<div align="center">Built with Rust and GPUI.</div>
