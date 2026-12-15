; Firemin (Rust rewrite) - Inno Setup 6 installer script
; Mirrors the original AutoIt installer's shape:
;   * per-user install, settings under %APPDATA%\Firemin (firemin.toml)
;   * ask about deleting settings on uninstall
; Unlike the original it needs no admin rights and ships only the two
; small Rust binaries (console CLI + GUI tray).
;
; Build:  ..\target\release must contain both exes first
;         (cargo build --release, or run build-installer.ps1).

#if VER < EncodeVer(6,0,0)
	#error Update your Inno Setup version (6.0 or newer)
#endif

#ifnexist "..\target\release\firemin-tray.exe"
	#error Compile the release binaries first: cargo build --release
#endif

#ifnexist "..\target\release\firemin-rs.exe"
	#error Compile the release binaries first: cargo build --release
#endif

; Keep in sync with version in ..\Cargo.toml
#define app_version   "0.2.1"
#define app_name      "Firemin"
#define app_copyright "Copyright (c) 2026 pingwave.id. MIT License."

[Setup]
AppId={{438295CF-85DA-43DC-B798-AD755C637E23}
AppName={#app_name}
AppVersion={#app_version}
AppVerName={#app_name} {#app_version}
AppPublisher=pingwave.id
AppPublisherURL=https://github.com/pwvid/firemin
AppSupportURL=https://github.com/pwvid/firemin/issues
AppCopyright={#app_copyright}
AppMutex=FireminRsSetupMutex
UninstallDisplayIcon={app}\firemin.ico
UninstallDisplayName={#app_name} {#app_version}
DefaultDirName={localappdata}\Programs\Firemin
DefaultGroupName={#app_name}
LicenseFile=..\..\LICENSE
SetupIconFile=..\..\Themes\Icons\Firemin.ico
OutputDir=Output
OutputBaseFilename=Firemin_{#app_version}_Setup
WizardStyle=modern
Compression=lzma2/max
InternalCompressLevel=max
SolidCompression=yes
PrivilegesRequired=lowest
MinVersion=10.0
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
SetupMutex="FireminRsSetupMutex"
VersionInfoVersion={#app_version}.0
VersionInfoCompany=pingwave.id
VersionInfoDescription=Firemin (Rust rewrite) - trim browser memory usage
VersionInfoCopyright={#app_copyright}
VersionInfoProductName={#app_name}
VersionInfoProductVersion={#app_version}.0

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
en.msg_DeleteSettings=Do you also want to delete your {#app_name} settings (%APPDATA%\Firemin\firemin.toml)?%n%nIf you plan on installing {#app_name} again then you do not have to delete them.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "Start with Windows at logon"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\firemin-rs.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\firemin-tray.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\Themes\Icons\Firemin.ico"; DestDir: "{app}"; DestName: "firemin.ico"; Flags: ignoreversion
Source: "..\..\Docs\License.txt"; DestDir: "{app}\Docs"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Registry]
; Autostart (HKCU consistent with the per-user install). Same entry the
; tray itself toggles via `Start with Windows` / --autostart.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Firemin"; ValueData: """{app}\firemin-tray.exe"" --tray"; Flags: uninsdeletevalue; Tasks: autostart

[Icons]
Name: "{userstartmenu}\{#app_name}"; Filename: "{app}\firemin-tray.exe"; WorkingDir: "{app}"; IconFilename: "{app}\firemin.ico"; Comment: "{#app_name} {#app_version}"; AppUserModelID: Firemin
Name: "{userdesktop}\{#app_name}"; Filename: "{app}\firemin-tray.exe"; WorkingDir: "{app}"; IconFilename: "{app}\firemin.ico"; Comment: "{#app_name} {#app_version}"; AppUserModelID: Firemin; Tasks: desktopicon

[Run]
Filename: "{app}\firemin-tray.exe"; Description: "{cm:LaunchProgram,{#app_name}}"; WorkingDir: "{app}"; Flags: nowait postinstall skipifsilent unchecked

[UninstallDelete]
Type: files; Name: "{app}\firemin.toml"

[Code]
procedure StopFireminProcesses();
var
	ErrorCode: Integer;
begin
	{ The tray/CLI binaries are not Restart-Manager aware, and a running
	  tray would lock its exe during upgrade/uninstall, so stop them. }
	Exec('taskkill.exe', '/IM firemin-tray.exe /F', '', SW_HIDE, ewWaitUntilTerminated, ErrorCode);
	Exec('taskkill.exe', '/IM firemin-rs.exe /F', '', SW_HIDE, ewWaitUntilTerminated, ErrorCode);
end;

function SettingsExistCheck(): Boolean;
begin
	Result := FileExists(ExpandConstant('{userappdata}\Firemin\firemin.toml'));
end;

procedure CleanUpSettings();
begin
	DeleteFile(ExpandConstant('{userappdata}\Firemin\firemin.toml'));
	RemoveDir(ExpandConstant('{userappdata}\Firemin'));
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
	if CurStep = ssInstall then
		StopFireminProcesses();
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
	if CurUninstallStep = usUninstall then
	begin
		StopFireminProcesses();
		if SettingsExistCheck() then
		begin
			if SuppressibleMsgBox(CustomMessage('msg_DeleteSettings'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
				CleanUpSettings();
		end;
	end;
end;
