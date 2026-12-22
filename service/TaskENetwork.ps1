param([switch]$VerifyRestart,[switch]$Remove,[string]$Reader,[string]$Expected)
$ErrorActionPreference='Stop'
$identity=[Security.Principal.WindowsIdentity]::GetCurrent()
$admin=([Security.Principal.WindowsPrincipal]$identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$source=Join-Path $PSScriptRoot 'TaskENetwork.exe'
if(!$Reader){$Reader=$identity.User.Value}
if(!$Remove -and !$Expected){$Expected=(Get-FileHash -LiteralPath $source).Hash}
if(!$admin){
    $arguments='-NoProfile -File "'+$PSCommandPath+'" -Reader '+$identity.User.Value
    if($Remove){$arguments+=' -Remove'}else{$arguments+=' -Expected '+$Expected}
    if($VerifyRestart){$arguments+=" -VerifyRestart"}
    $child=Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList $arguments -Verb RunAs -WindowStyle Hidden -Wait -PassThru
    if($child.ExitCode -ne 0){throw "Service setup failed ($($child.ExitCode))"}
    return
}
if($Reader -notmatch '^S-1-[0-9-]+$'){throw 'Invalid SID'}
$folder=Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'TaskE Network'
$exe=Join-Path $folder 'TaskENetwork.exe'
$svc=Get-CimInstance Win32_Service -Filter "Name='TaskENetwork'"
if($svc -and !$svc.PathName.StartsWith(('"'+$exe+'" '),[StringComparison]::OrdinalIgnoreCase)){throw 'Unexpected service image'}
if(Test-Path -LiteralPath $folder){
    $item=Get-Item -LiteralPath $folder
    if(($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or !$svc){throw 'Unexpected installation folder'}
}
if($Remove){
    if($svc){
        Stop-Service TaskENetwork
        sc.exe delete TaskENetwork
        if($LASTEXITCODE){throw 'Cannot remove service'}
        Remove-Item -LiteralPath $exe
        if(!(Get-ChildItem -LiteralPath $folder -Force)){Remove-Item -LiteralPath $folder}
    }
    return
}
if(!$svc){New-Item -ItemType Directory -Path $folder | Out-Null}
$stage=Join-Path $folder 'TaskENetwork.new'
Copy-Item -LiteralPath $source -Destination $stage
if((Get-FileHash -LiteralPath $stage).Hash -ne $Expected){throw 'Service hash mismatch'}
if($svc){Stop-Service TaskENetwork}
Move-Item -LiteralPath $stage -Destination $exe -Force
if(!$svc){
    New-Service -Name TaskENetwork -DisplayName 'TaskE Network Monitor' -BinaryPathName ('"'+$exe+'" '+$Reader) -StartupType Automatic -Description 'TaskE TCP and UDP usage counters. No packet contents or trace files.' | Out-Null
    sc.exe config TaskENetwork obj= 'NT AUTHORITY\LocalService'
    if($LASTEXITCODE){sc.exe delete TaskENetwork;throw 'Service account configuration failed'}
}
sc.exe failure TaskENetwork reset= 86400 actions= restart/5000/restart/15000/restart/60000
if($LASTEXITCODE){throw 'Service recovery configuration failed'}
Start-Service TaskENetwork
Start-Sleep -Seconds 3
if((Get-Service TaskENetwork).Status -ne 'Running'){throw 'ETW startup failed'}


if($VerifyRestart){
    function Read-NetworkCheckpoint {
        $map=[IO.MemoryMappedFiles.MemoryMappedFile]::OpenExisting('Global\TaskE.Network.v2',[IO.MemoryMappedFiles.MemoryMappedFileRights]::Read)
        $view=$map.CreateViewAccessor(0,0,[IO.MemoryMappedFiles.MemoryMappedFileAccess]::Read)
        try{
            $bytes=[uint64]0
            $rows=$view.ReadUInt32(4)
            for($i=0;$i -lt $rows;$i++){
                $offset=32+288*$i
                $bytes+=$view.ReadUInt64($offset+16)+$view.ReadUInt64($offset+24)
            }
            return @{Epoch=$view.ReadUInt64(8);Rows=$rows;Bytes=$bytes}
        }finally{$view.Dispose();$map.Dispose()}
    }
    Start-Sleep -Seconds 4
    $before=Read-NetworkCheckpoint
    Restart-Service TaskENetwork
    Start-Sleep -Seconds 4
    $after=Read-NetworkCheckpoint
    if(!$before.Epoch -or !$before.Rows -or $before.Epoch -ne $after.Epoch -or $after.Rows -lt $before.Rows -or $after.Bytes -lt $before.Bytes){throw 'Service history did not resume'}
}
