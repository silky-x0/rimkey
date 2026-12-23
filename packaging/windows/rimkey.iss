#define Exe "..\..\target\release\rimkey.exe"

[Setup]
AppId={{6B0B5E0C-3C0B-4C0E-9C39-5C2B6C1E7A41}
AppName=Rimkey
AppVersion={#Version}
AppVerName=Rimkey {#Version}
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
DefaultDirName={autopf}\Rimkey
DisableDirPage=yes
DisableProgramGroupPage=yes
WizardStyle=modern
SetupIconFile=rimkey.ico
UninstallDisplayIcon={app}\rimkey.exe
Compression=lzma2
SolidCompression=yes
OutputDir=..\..\target\release
OutputBaseFilename=rimkey-{#Version}-setup

[Tasks]
; Later the tray menu decides, so an update does not ask again.
Name: startup; Description: "Start Rimkey at login"; Check: IsFirstInstall

[Files]
Source: "{#Exe}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Rimkey"; Filename: "{app}\rimkey.exe"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Rimkey"; ValueData: """{app}\rimkey.exe"" daemon"; Tasks: startup

[Run]
Filename: "{app}\rimkey.exe"; Description: "Start Rimkey"; Flags: nowait postinstall skipifsilent
Filename: "{app}\rimkey.exe"; Parameters: "daemon"; Flags: nowait; Check: WizardSilent

[Code]
const
  WM_CLOSE = $0010;

function IsFirstInstall: Boolean;
begin
  Result := not FileExists(ExpandConstant('{app}\rimkey.exe'));
end;

procedure CloseWindow(Window: HWND);
begin
  if Window <> 0 then
    PostMessage(Window, WM_CLOSE, 0, 0);
end;

procedure StopRimkey;
begin
  CloseWindow(FindWindowByClassName('RimkeyTray'));
  CloseWindow(FindWindowByWindowName('Rimkey settings'));
  Sleep(1000);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRimkey;
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step = usUninstall then
  begin
    StopRimkey;
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Rimkey');
  end;
end;
