<div align="center">

# TaskE

A native Windows task manager with resource, power and network history.

![Windows x64](https://img.shields.io/badge/Windows-x64-0078D4?style=flat-square&logo=windows)
![Rust](https://img.shields.io/badge/Rust-GPUI-000000?style=flat-square&logo=rust)
![Version](https://img.shields.io/badge/release-v0.6.4-FF963C?style=flat-square)

[**Download TaskE**](https://github.com/chillyfrog123/TaskE/releases/latest) · [User guide](docs/usage.md) · [Background services](service/README.md)

</div>

![TaskE resource monitor](docs/screenshots/dashboard.png)

## Features

| Tab | What you can do |
| --- | --- |
| Resource monitor | Explore CPU, RAM, disk, network, GPU and VRAM charts, clock speeds and up to 12 hours of history. Adjust sampling and retention. |
| Processes | Search by app or PID, expand groups, inspect resource use and command lines, open file locations and end tasks or groups. |
| Power | Track watts, kWh and estimated costs over 30 days. Choose components, tariff, currency and power supply efficiency. |
| Internet | Compare uploads, downloads and top apps by adapter. Hide adapters, change rate units and filter rankings. |
| Services | Inspect Windows services and start, stop or restart them. |
| Autostart | Review launch commands and enable or disable supported startup apps. |
| Settings | Choose themes, navigation and process names. Set Ctrl+Shift+Esc or a custom shortcut. Manage each background service independently. |

**Edit mode** lets you move or hide tabs and widgets, resize and reorder columns, and reset layouts. TaskE remembers your changes.

| Power | Internet |
| --- | --- |
| ![Component power and energy costs](docs/screenshots/power.png) | ![Adapter filters and top apps](docs/screenshots/internet.png) |

Screenshots use sample data. Power readings combine available sensors and estimates. Network totals include LAN traffic. Unmatched app traffic appears as **Unassigned**.

## Getting started

Download the [Windows x64 ZIP](https://github.com/chillyfrog123/TaskE/releases/download/v0.6.4/TaskE-0.6.4-win-x64.zip), extract it and run **TaskE.exe**. The app uses the Microsoft Visual C++ x64 runtime.

Open **Settings → Updates** for manual checks and automatic notifications. The Internet tab shows each current adapter name once and keeps past traffic in your totals.

For **24/7 history**, open **Settings → Services**. Both monitors are built into **TaskE.exe**. No scripts or separate downloads are needed. Install, update or uninstall each independently with Windows administrator approval. History stays on disk. Power Monitor saves energy and charts. Network Monitor tracks TCP and UDP by app and adapter using ETW. Each service has status, start, stop, restart and **Start with Windows** controls. For v0.6.0 see the [legacy instructions](service/README.md).

## Build from source

Use stable MSVC Rust, Visual Studio 2022 C++ Build Tools and a Windows SDK with fxc.exe.

```powershell
cargo +stable-x86_64-pc-windows-msvc build --locked --release --bin TaskE
cargo +stable-x86_64-pc-windows-msvc test --locked --release --bin TaskE
```

Cargo builds both monitors and embeds them in `target\release\TaskE.exe`.
