# TaskE background services

In builds with embedded monitors, open **Settings → Services** and choose **Install** for either monitor. Approve the Windows prompt with the same account. **Update** installs the bundled copy when it differs and preserves startup settings and running state. **Uninstall** removes the service and executable while retaining measurements for reinstall. Recording while TaskE is closed requires the corresponding service to be running.

## Legacy v0.6.0 package

Extract the full Windows ZIP. Close the TaskE window before installing or updating a service. In PowerShell 7, open the extracted folder and run the command for each monitor you want.

```powershell
.\TaskEPower.ps1
.\TaskENetwork.ps1
```

Approve the Windows prompt for each installation, then reopen TaskE. In **Settings → Services**, each monitor has its own status, Start, Stop, Restart and **Start with Windows** switch. Turning the switch off selects manual startup and leaves the current session unchanged. Stopping a service pauses its tracking.

## TaskE Network Monitor

Build with Visual Studio 2022 Build Tools (x64 C++ and Windows SDK) by running
`service\build.cmd` from the repository. This runs the event decoding tests and
places the service and setup files in `dist`. Build the TaskE GUI separately.

Run `Install-TaskENetwork.cmd` from dist as the Windows user who will use TaskE.
Approve UAC for installation or updates. PowerShell 7 is recommended. If Windows
PowerShell restricts local scripts, run `.\dist\TaskENetwork.ps1` from a PowerShell
7 session that permits local scripts. To remove the service, run
`.\dist\TaskENetwork.ps1 -Remove`. Removal leaves TaskE history intact.

The TaskENetwork service runs as LocalService from Program Files.
The installing user can read a global, read-only snapshot of system-wide app
totals. The Microsoft-Windows-Kernel-Network session runs in real time. Only
executable names, interface GUIDs, byte counters and service health metadata
are shared. No payload, endpoint log or ETL file is written. Closing the GUI
leaves the service running. The service stores two alternating checkpoints
under LocalService's local AppData (TaskENetwork-0 and TaskENetwork-1).
It flushes every five seconds and after draining ETW on a normal stop.
The GUI commits its per-slot cursor together with its totals. Opening it
again applies only the new bytes, including those from while it was closed.
The live chart uses only current samples. The service totals include adapter
octets and a separate physical-first aggregate to avoid counting VPNs twice.

Settings > Internet reports the service status. After the first successful
synchronization the GUI waits during outages to prevent overlapping estimates.
Earlier history remains in the user profile. Windows interface octets and
ETW transport bytes can differ due to protocol overhead and virtual links.
Unknown names, ambiguous addresses and missing events are possible. Traffic
before service startup, during outages and pending at abrupt power loss may
be missed. The service supports 16384 cumulative application/interface and
adapter slots. Dropped entries set the gaps indicator. Uninstallation retains
the checkpoint files. Use the installer switch -VerifyRestart to test recovery.

## TaskE Power Monitor

Build both binaries with cargo build --release on 64-bit Windows. Distribute
TaskEPower.exe and TaskEPower.ps1 together beside TaskE.exe. Close the TaskE
window before installing. Run .\TaskEPower.ps1 in PowerShell 7 from the
installing account and approve UAC. The optional -VerifyRestart switch also
restarts the service once. TaskEPower runs as LocalService and starts
automatically. It is independent of TaskENetwork.

The first setup copies the previous power.json to ProgramData\TaskEPower.
The original remains a backup. The marker %LOCALAPPDATA%\TaskE\power-service
switches this user's application to read-only history consumption. Settings
and idempotent reset requests go through the control subfolder. Use Settings
> Power to pause or resume recording. The sensor configuration applies to
future measurements. Costs use the current tariff.

Each sample is appended once to samples.log. The service flushes the journal
every five seconds, commits a snapshot every ten minutes and commits again
on normal service shutdown. On startup it replays complete records after the
snapshot sequence and begins a fresh measurement interval. No energy is
extrapolated over reboot, sleep or a service outage. An abrupt loss of power
can lose pending writes. The latest hour retains individual samples. Longer
charts use hourly buckets retained for 32 days. Daily energy totals remain.
