; Ditto's installer. It wraps the same ditto.exe as the portable download and
; installs it for the current user (no admin prompt), so updates can replace
; it without asking either. The release workflow builds it with:
;
;   ISCC -DAppVersion=1.2.0 -DSourceExe=<path>\ditto.exe installer\ditto.iss
;
; Settings and clips aren't here: they live in %LOCALAPPDATA%\Ditto, the same
; as for the portable exe, so switching between the two keeps everything.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceExe
  #define SourceExe "..\target\release\ditto.exe"
#endif

[Setup]
; Never change the AppId: updates and the app's install check rely on it
; (apps/ditto/src/update.rs reads its uninstall entry).
AppId={{B7E1C4D2-5A3F-4E8B-9C61-2D7F0A3E5B94}
AppName=Ditto
AppVersion={#AppVersion}
AppVerName=Ditto {#AppVersion}
AppPublisher=Ditto
AppPublisherURL=https://github.com/APartOfMe1/ditto
AppSupportURL=https://github.com/APartOfMe1/ditto/issues
AppUpdatesURL=https://github.com/APartOfMe1/ditto/releases
VersionInfoVersion={#AppVersion}
; Not %LOCALAPPDATA%\Ditto: that's the data folder.
DefaultDirName={localappdata}\Programs\Ditto
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=..\target\installer
OutputBaseFilename=ditto-setup
SetupIconFile=..\apps\ditto\icons\icon.ico
UninstallDisplayIcon={app}\ditto.exe
UninstallDisplayName=Ditto
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
CloseApplications=yes
RestartApplications=no

[CustomMessages]
StartMenuIcon=Add to the Start menu
DesktopIcon=Add a desktop shortcut
DeleteData=Also delete your Ditto settings, presets, clips and recordings?%n%nThey're in %1. Choose No to keep them for next time.

[Tasks]
Name: "startmenuicon"; Description: "{cm:StartMenuIcon}"
Name: "desktopicon"; Description: "{cm:DesktopIcon}"

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "ditto.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Ditto"; Filename: "{app}\ditto.exe"; Tasks: startmenuicon
Name: "{autodesktop}\Ditto"; Filename: "{app}\ditto.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\ditto.exe"; Description: "{cm:LaunchProgram,Ditto}"; Flags: nowait postinstall skipifsilent
; An update from inside Ditto runs this silently with /relaunch=1.
Filename: "{app}\ditto.exe"; Flags: nowait; Check: Relaunch

[Code]
function OpenProcess(Access: Cardinal; Inherit: Integer; Pid: Cardinal): Longint;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitForSingleObject(Handle: Longint; Ms: Cardinal): Cardinal;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(Handle: Longint): Integer;
  external 'CloseHandle@kernel32.dll stdcall';

const
  SYNCHRONIZE = $00100000;

// Ditto starts an update with /waitpid=<its process id> and then exits:
// wait for that so its exe can be replaced.
function InitializeSetup(): Boolean;
var
  Pid: Cardinal;
  H: Longint;
begin
  Pid := StrToIntDef(ExpandConstant('{param:waitpid|0}'), 0);
  if Pid <> 0 then
  begin
    H := OpenProcess(SYNCHRONIZE, 0, Pid);
    if H <> 0 then
    begin
      WaitForSingleObject(H, 20000);
      CloseHandle(H);
    end;
  end;
  Result := True;
end;

function Relaunch(): Boolean;
begin
  Result := ExpandConstant('{param:relaunch|0}') = '1';
end;

// Offers to delete the data folder (No is the default). Only the default
// folder: if it was moved in Settings, location.json is left alone too.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Data: String;
begin
  if CurUninstallStep <> usPostUninstall then Exit;
  Data := ExpandConstant('{localappdata}\Ditto');
  if UninstallSilent or not DirExists(Data) or FileExists(Data + '\location.json') then Exit;
  if MsgBox(FmtMessage(CustomMessage('DeleteData'), [Data]), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
    DelTree(Data, True, True, True);
end;
