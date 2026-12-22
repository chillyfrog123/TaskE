param([switch]$VerifyRestart,[string]$Expected,[string]$Reader)
$ErrorActionPreference='Stop'
$identity=[Security.Principal.WindowsIdentity]::GetCurrent()
$admin=([Security.Principal.WindowsPrincipal]$identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$source=Join-Path $PSScriptRoot 'TaskEPower.exe'
$local=Join-Path $env:LOCALAPPDATA 'TaskE'
if(!$Expected){$Expected=(Get-FileHash -LiteralPath $source).Hash}
if(!$Reader){$Reader=$identity.User.Value}
if(!$admin){
    $arguments='-NoProfile -File "'+$PSCommandPath+'" -Reader '+$identity.User.Value+' -Expected '+$Expected
    if($VerifyRestart){$arguments+=' -VerifyRestart'}
    $child=Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList $arguments -Verb RunAs -WindowStyle Hidden -Wait -PassThru
    if($child.ExitCode -ne 0){throw "Power service setup failed ($($child.ExitCode))"}
    return
}
if($identity.User.Value -ne $Reader){throw 'Use the same Windows account for setup and UAC.'}
$folder=Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'TaskE Power'
$exe=Join-Path $folder 'TaskEPower.exe'
$data=Join-Path $env:ProgramData 'TaskEPower'
$control=Join-Path $data 'control'
$svc=Get-CimInstance Win32_Service -Filter "Name='TaskEPower'"
if($svc -and ($svc.PathName.Trim('"') -ne $exe -or $svc.StartName -ne 'NT AUTHORITY\LocalService')){throw 'Unexpected service configuration'}
foreach($path in @($folder,$data)){
    if(Test-Path -LiteralPath $path){
        if(!$svc -or ((Get-Item -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint)){throw "Unexpected folder $path"}
    }else{New-Item -ItemType Directory -Path $path | Out-Null}
}
if(!$svc){
    icacls.exe $data /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' '*S-1-5-19:(OI)(CI)M' "*${Reader}:(OI)(CI)RX"
    if($LASTEXITCODE){throw 'Cannot secure data folder'}
    New-Item -ItemType Directory -Path $control | Out-Null
    $settings=Join-Path $local 'settings.json'
    $config='{}'
    if(Test-Path -LiteralPath $settings){
        $power=(Get-Content -LiteralPath $settings -Raw -Encoding UTF8 | ConvertFrom-Json).power
        if($power){$config=ConvertTo-Json -InputObject $power -Compress}
    }
    [IO.File]::WriteAllText((Join-Path $control 'config.json'),$config)
    icacls.exe $control /grant:r "*${Reader}:(OI)(CI)M"
    if($LASTEXITCODE){throw 'Cannot configure preferences access'}
    $original=Join-Path $local 'power.json'
    if(Test-Path -LiteralPath $original){
        [IO.File]::Copy($original,(Join-Path $data 'power.json'))
    }
}
$stage=Join-Path $folder 'TaskEPower.new'
Copy-Item -LiteralPath $source -Destination $stage
if((Get-FileHash -LiteralPath $stage).Hash -ne $Expected){throw 'Power service hash mismatch'}
if($svc){Stop-Service TaskEPower}
Move-Item -LiteralPath $stage -Destination $exe -Force
if(!$svc){
    New-Service -Name TaskEPower -DisplayName 'TaskE Power Monitor' -BinaryPathName ('"'+$exe+'"') -StartupType Automatic -Description 'Records power readings, energy totals and chart history for TaskE.' | Out-Null
    sc.exe config TaskEPower obj= 'NT AUTHORITY\LocalService'
    if($LASTEXITCODE){sc.exe delete TaskEPower;throw 'Service account configuration failed'}
}
sc.exe failure TaskEPower reset= 86400 actions= restart/5000/restart/15000/restart/60000
if($LASTEXITCODE){throw 'Cannot configure recovery'}
sc.exe failureflag TaskEPower 1
if($LASTEXITCODE){throw 'Cannot configure failure recovery'}
Start-Service TaskEPower
Start-Sleep -Seconds 7
if((Get-Service TaskEPower).Status -ne 'Running'){throw 'Power service did not start'}
[IO.File]::WriteAllText((Join-Path $local 'power-service'),'TaskEPower v1')
if($VerifyRestart){
    Restart-Service TaskEPower
    Start-Sleep -Seconds 6
    if((Get-Service TaskEPower).Status -ne 'Running'){throw 'Power service did not resume'}
}
