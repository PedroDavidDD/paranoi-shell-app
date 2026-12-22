; Windows installer for Gentle Shell (Inno Setup 6). Per-user: no admin rights,
; installs into %LOCALAPPDATA%\Programs\Paranoi Shell, so the in-app updater can
; replace the exe there. Built by the Release workflow:
;   ISCC /DAppVersion=<version> /DSourceExe=<path to gentle-shell-gpui.exe>
;        /DServerExe=<path to gentle-shell-server.exe>
;        /DOutputDir=<dir> /DIconFile=<path to icon.ico> installer.iss
; Output: gentle-shell-gpui-<version>-windows-x86_64-setup.exe

#ifndef AppVersion
  #error AppVersion is required (/DAppVersion=...)
#endif

[Setup]
; Never change: Windows matches upgrades and the uninstaller by this id.
AppId={{7B1F0C52-9D3E-4E0B-A6C4-5F2D8E913A47}
AppName=Paranoi Shell
AppVersion={#AppVersion}
AppVerName=Paranoi Shell {#AppVersion}
AppPublisher=PedroDavidDD
AppPublisherURL=https://github.com/PedroDavidDD/paranoi-shell-app
AppSupportURL=https://github.com/PedroDavidDD/paranoi-shell-app/issues
AppUpdatesURL=https://github.com/PedroDavidDD/paranoi-shell-app/releases
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\Paranoi Shell
DisableProgramGroupPage=yes
DisableDirPage=auto
OutputDir={#OutputDir}
OutputBaseFilename=paranoi-shell-{#AppVersion}-windows-x86_64-setup
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\gentle-shell-gpui.exe
UninstallDisplayName=Paranoi Shell
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Close a running Gentle Shell before replacing it, and start it again after.
CloseApplications=yes
RestartApplications=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion
; The server this machine's agents run in, so they outlive the app. One
; still running is stopped first (a running exe can't be overwritten); its
; sessions come back when the app starts it again.
Source: "{#ServerExe}"; DestDir: "{app}"; Flags: ignoreversion; BeforeInstall: StopServer

[Icons]
Name: "{autoprograms}\Paranoi Shell"; Filename: "{app}\gentle-shell-gpui.exe"
Name: "{autodesktop}\Paranoi Shell"; Filename: "{app}\gentle-shell-gpui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\gentle-shell-gpui.exe"; Description: "{cm:LaunchProgram,Paranoi Shell}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; The previous exe an in-app update leaves until the next start.
Type: files; Name: "{app}\gentle-shell-gpui.exe.old"
Type: files; Name: "{app}\gentle-shell-server.exe.old"

[UninstallRun]
Filename: "{app}\gentle-shell-server.exe"; Parameters: "stop"; Flags: runhidden; RunOnceId: "StopServer"

[Code]
procedure StopServer;
var
  Server: string;
  Code: Integer;
begin
  Server := ExpandConstant('{app}\gentle-shell-server.exe');
  if FileExists(Server) then
    Exec(Server, 'stop', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;
