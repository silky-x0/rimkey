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
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"; DestName: "LICENSE-MIT.txt"
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"; DestName: "LICENSE-APACHE.txt"
Source: "..\..\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"

[Icons]
Name: "{autoprograms}\Rimkey"; Filename: "{app}\rimkey.exe"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Rimkey"; ValueData: """{app}\rimkey.exe"" daemon"; Tasks: startup
; Without its switch in Startup Apps the program counts as switched on.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"; ValueType: none; ValueName: "Rimkey"; Flags: deletevalue dontcreatekey; Tasks: startup

[Run]
Filename: "{app}\rimkey.exe"; Description: "Start Rimkey"; Flags: nowait postinstall skipifsilent
Filename: "{app}\rimkey.exe"; Parameters: "daemon"; Flags: nowait; Check: WizardSilent

[Code]
const
  WM_CLOSE = $0010;
  StopTime = 5000;
  StillOpen = 'Rimkey is still open. Its settings may have changes that are not saved. '
    + 'Save or discard them, then choose Retry.';

function IsFirstInstall: Boolean;
begin
  Result := not FileExists(ExpandConstant('{app}\rimkey.exe'));
end;

procedure CloseWindow(Window: HWND);
begin
  if Window <> 0 then
    PostMessage(Window, WM_CLOSE, 0, 0);
end;

function SettingsWindow: HWND;
begin
  Result := FindWindowByWindowName('Rimkey settings');
end;

function IsRunning: Boolean;
var
  Exe: String;
begin
  Exe := ExpandConstant('{app}\rimkey.exe');
  Result := False;
  if FileExists(Exe) then
    try
      { Windows refuses this while the program runs. }
      TFileStream.Create(Exe, fmOpenReadWrite or fmShareExclusive).Free;
    except
      Result := True;
    end;
end;

{ False if it still runs and the user, or a silent run, gives up. }
function StopRimkey: Boolean;
var
  Waited: Integer;
begin
  repeat
    CloseWindow(SettingsWindow);
    Waited := 0;
    while IsRunning and (Waited < StopTime) do
    begin
      { Last, so that Rimkey goes on if the settings stay open. }
      if SettingsWindow = 0 then
        CloseWindow(FindWindowByClassName('RimkeyTray'));
      Sleep(100);
      Waited := Waited + 100;
    end;
    Result := not IsRunning;
  until Result or (SuppressibleMsgBox(StillOpen, mbError, MB_RETRYCANCEL, IDCANCEL) = IDCANCEL);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if not StopRimkey then
    Result := 'Rimkey is still open, so nothing was changed.';
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step = usUninstall then
  begin
    if not StopRimkey then
      Abort;
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Rimkey');
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run', 'Rimkey');
  end;
end;
