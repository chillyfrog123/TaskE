$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:RUNNER_OS -ne 'Windows' -or !$env:RUNNER_TEMP -or ![Environment]::Is64BitProcess) {
    throw 'Run this test only on a fresh GitHub-hosted Windows x64 runner.'
}

$setup = @(Get-ChildItem "$PSScriptRoot\..\dist\TaskE-*-Setup-x64.exe" -File)
if ($setup.Count -ne 1) { throw 'Expected one TaskE installer.' }
$dir = "$env:RUNNER_TEMP\TaskE Test"
$exe = "$dir\TaskE.exe"
$command = '"{0}"' -f $exe
$link = Join-Path ([Environment]::GetFolderPath('Programs')) 'TaskE.lnk'
$windows = 'HKCU:\Software\Microsoft\Windows\CurrentVersion'
$run = "$windows\Run"
$settings = 'HKCU:\Software\TaskE'

function Get-TaskEStartup {
    (Get-ItemProperty $run -ErrorAction SilentlyContinue).TaskE
}

if ((Test-Path @($dir, $link, $settings, "$windows\Uninstall\TaskE_is1", "$env:LOCALAPPDATA\TaskE")) -contains $true -or
    $null -ne (Get-TaskEStartup) -or
    $null -ne (Get-ItemProperty "$windows\Explorer\StartupApproved\Run" -ErrorAction SilentlyContinue).TaskE) {
    throw 'Existing TaskE state detected.'
}

function Invoke-TaskEInstaller($file, $options = '') {
    $result = Start-Process $file -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART $options" -Wait -PassThru
    if ($result.ExitCode -ne 0) { throw "$file exited with $($result.ExitCode)" }
}

function Install-TaskETest($expected) {
    Invoke-TaskEInstaller $setup[0].FullName ('/DIR="{0}"' -f $dir)
    if (!(Test-Path $exe) -or !(Test-Path $link)) { throw 'Missing executable or Start menu shortcut.' }
    if ((Get-TaskEStartup) -cne $expected) { throw 'Wrong Run command after installation.' }
}

function Uninstall-TaskETest($expected) {
    Invoke-TaskEInstaller "$dir\unins000.exe"
    if ((Test-Path $exe) -or (Test-Path $link)) { throw 'Uninstall left files behind.' }
    if ((Get-TaskEStartup) -cne $expected) { throw 'Wrong Run command after uninstall.' }
}

Install-TaskETest $command
Uninstall-TaskETest $null
Install-TaskETest $command

# Simulate turning the switch off, then upgrade and reinstall.
Remove-ItemProperty $run -Name TaskE
Set-ItemProperty $settings -Name StartupCommand -Value ''
Install-TaskETest $null
Uninstall-TaskETest $null
Install-TaskETest $null

# A different command with the same value name belongs to someone else.
$other = "$command --other"
Set-ItemProperty $run -Name TaskE -Value $other
Uninstall-TaskETest $other
Remove-ItemProperty $run -Name TaskE
