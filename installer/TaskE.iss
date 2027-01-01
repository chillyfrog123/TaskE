#define TaskEBinary AddBackslash(SourcePath) + "..\target\release\TaskE.exe"
#define TaskEVersion GetStringFileInfo(TaskEBinary, "ProductVersion")

[Setup]
AppId=TaskE
AppName=TaskE
AppVersion={#TaskEVersion}
VersionInfoVersion={#TaskEVersion}
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DefaultDirName={userpf}\TaskE
DisableProgramGroupPage=yes
WizardStyle=modern
SetupIconFile=..\assets\TaskE.ico
UninstallDisplayIcon={app}\TaskE.exe
OutputDir=..\dist
OutputBaseFilename=TaskE-{#TaskEVersion}-Setup-x64

[Messages]
ReadyLabel1=TaskE opens when you sign in by default. You can turn this off in Settings > Integration.

[Files]
Source: "{#TaskEBinary}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\TaskE"; Filename: "{app}\TaskE.exe"

[Run]
Filename: "{app}\TaskE.exe"; Description: "Launch TaskE"; Flags: postinstall nowait skipifsilent

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
begin
  if CurStep = ssPostInstall then
    if not Exec(ExpandConstant('{app}\TaskE.exe'), '--install-autostart', '',
                SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0) then
    begin
      Log(Format('TaskE startup registration failed (%d)', [ResultCode]));
      SuppressibleMsgBox('TaskE was installed, but Windows startup could not be configured. Check Settings > Integration in TaskE.',
                         mbInformation, MB_OK, IDOK);
    end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
begin
  if (CurUninstallStep = usUninstall) and
     RegQueryStringValue(HKCU64, RunKey, 'TaskE', Command) and
     (Command = ExpandConstant('"{app}\TaskE.exe"')) then
    RegDeleteValue(HKCU64, RunKey, 'TaskE');
end;
