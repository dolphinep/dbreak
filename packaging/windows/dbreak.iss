; The Windows installer (Inno Setup 6), built by .github/workflows/release.yml:
;   iscc /DAppVersion=0.2.1 packaging\windows\dbreak.iss
; Takes target\pack (dbreak.exe, README, licences: the same files as the
; .zip) and writes target\assets\DBreak-windows-x64-setup.exe.
;
; Installs for the current user, so Windows asks for no administrator
; password. Workspaces and settings live in the user's .config\dbreak and are
; never touched, neither by an update nor by uninstalling.

#ifndef AppVersion
  #error Pass /DAppVersion=x.y.z
#endif

[Setup]
; Never change AppId: it is how a newer installer finds the installed one.
AppId={{8E4B6B0C-3C0B-4B53-9B1E-5D0C1B7A2F64}
AppName=DBreak
AppVersion={#AppVersion}
AppVerName=DBreak {#AppVersion}
AppPublisher=DBreak
AppPublisherURL=https://dbreak.breakfastz.dev
AppSupportURL=https://github.com/dolphinep/dbreak/issues
AppUpdatesURL=https://github.com/dolphinep/dbreak/releases/latest
VersionInfoVersion={#AppVersion}
VersionInfoProductName=DBreak
VersionInfoDescription=DBreak Setup
PrivilegesRequired=lowest
DefaultDirName={autopf}\DBreak
DisableProgramGroupPage=yes
DisableDirPage=auto
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; An open DBreak is closed (it asks about open transactions first).
CloseApplications=yes
RestartApplications=no
SetupIconFile=packaging\windows\dbreak.ico
UninstallDisplayIcon={app}\dbreak.exe
UninstallDisplayName=DBreak
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
SourceDir=..\..
OutputDir=target\assets
OutputBaseFilename=DBreak-windows-x64-setup

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "target\pack\dbreak.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "target\pack\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "target\pack\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "target\pack\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\DBreak"; Filename: "{app}\dbreak.exe"
Name: "{autodesktop}\DBreak"; Filename: "{app}\dbreak.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\dbreak.exe"; Description: "{cm:LaunchProgram,DBreak}"; Flags: nowait postinstall skipifsilent
