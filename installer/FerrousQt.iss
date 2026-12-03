; Ferrous Studio Qt preview installer (Inno Setup 6).
;
; This is the TEST/PREVIEW installer for the Qt Quick shell staged by
; tools/package-qt.ps1. It is deliberately separate from the shipping egui
; installer in installer/FerrousStudio.iss: its own AppId, install directory,
; Start-menu group and uninstaller, so both shells can coexist.
;
; Build the payload first:
;   pwsh -File tools/package-qt.ps1 -SkipBuild
; Then compile from the repository root:
;   ISCC /DAppVersion=1.1.6 installer/FerrousQt.iss
;
; The output is written to target\qt-package (never to the shipping release\).
; Nothing here installs or signs anything by itself.

#ifndef AppVersion
  #define AppVersion "1.1.6"
#endif

; Payload produced by tools/package-qt.ps1. Override with /DQtPayload=... if
; it was staged somewhere else. The path is relative to this script.
#ifndef QtPayload
  #define QtPayload "..\target\qt-package\FerrousStudio-Qt"
#endif

; windeployqt only copies vc_redist.x64.exe when it runs under vcvars64.bat.
; If the payload has no redist, the installer still compiles and simply leaves
; the runtime to the machine/administrator.
#define VcRedistFile QtPayload + "\vc_redist.x64.exe"
#if FileExists(AddBackslash(SourcePath) + VcRedistFile)
  #define HAVE_VCREDIST
#endif

#define AppName "Ferrous Studio Qt Preview"
#define AppExe "ferrous_qt.exe"

[Setup]
; Distinct from the shipping egui installer ({6B3E1F52-...}) on purpose, so an
; upgrade/uninstall of one shell never touches the other shell's registration.
AppId={{2720589E-DD6C-4DEA-868B-F4699D22A6DF}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion} (Preview Build)
AppComments=Preview build of the Qt Quick shell. Installs alongside the classic Ferrous Studio app and uses its own application data folder.
AppPublisher=KelboLive
AppPublisherURL=https://github.com/KelboLive/FerrousStudio
AppSupportURL=https://github.com/KelboLive/FerrousStudio/issues
AppUpdatesURL=https://github.com/KelboLive/FerrousStudio/releases
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
LicenseFile=..\LICENSE
OutputDir=..\target\qt-package
OutputBaseFilename=FerrousStudio-Qt-{#AppVersion}-Setup
SetupIconFile=..\app\windows\ferrous.ico
UninstallDisplayName={#AppName} {#AppVersion} (Preview Build)
UninstallDisplayIcon={app}\{#AppExe}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
PrivilegesRequired=admin
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
#ifdef HAVE_VCREDIST
; Shown only in the interactive wizard and only when the x64 VC++ 2015-2022
; runtime is missing. It is a visible, selectable task: unattended/silent
; installs never run vc_redist (preinstall the runtime or run the copy in
; target\qt-package\FerrousStudio-Qt explicitly).
Name: "vcredist"; Description: "Install the Microsoft Visual C++ 2015-2022 Redistributable (missing on this PC; required by the Qt shell)"; GroupDescription: "Runtime:"; Check: NeedsVcRuntime and not WizardSilent
#endif

[Files]
; Qt, KDDW, ferrous_ffi and all QML stay app-local under {app} so they remain
; replaceable (LGPLv3). The redist is staged to {tmp} rather than installed as
; an app file; it is deleted after Setup.
Source: "{#QtPayload}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "vc_redist.x64.exe,*.pdb,*.lib,*.exp,*.ilk"
#ifdef HAVE_VCREDIST
Source: "{#QtPayload}\vc_redist.x64.exe"; DestDir: "{tmp}"; Flags: deleteafterinstall
#endif

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\Third-Party Notices"; Filename: "{app}\THIRD-PARTY-NOTICES.md"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
#ifdef HAVE_VCREDIST
Filename: "{tmp}\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "Installing Microsoft Visual C++ Redistributable…"; Check: NeedsVcRuntime; Tasks: vcredist; Flags: waituntilterminated
#endif
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[Code]
function NeedsVcRuntime: Boolean;
var
  Installed: Cardinal;
begin
  // Prefer the redist's own registration; fall back to the three DLLs the
  // Qt 6 MSVC build needs in System32.
  Result := True;
  if RegQueryDWordValue(HKLM64, 'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64', 'Installed', Installed) and (Installed = 1) then
    Result := False
  else if FileExists(ExpandConstant('{sys}\vcruntime140.dll')) and
          FileExists(ExpandConstant('{sys}\vcruntime140_1.dll')) and
          FileExists(ExpandConstant('{sys}\msvcp140.dll')) then
    Result := False;
end;

var
  RemoveUserData: Boolean;

function InitializeUninstall(): Boolean;
var
  Answer: Integer;
begin
  Result := True;
  if UninstallSilent then
  begin
    // Silent uninstall keeps data unless /CLEAN=1 is passed.
    RemoveUserData := ExpandConstant('{param:CLEAN|0}') = '1';
    Exit;
  end;
  Answer := MsgBox(
    'Remove your Ferrous Studio Qt Preview settings (dock layout, caches) and temporary files?' + #13#10 +
    'This only removes data created by the Qt preview shell.' + #13#10 +
    'The classic Ferrous Studio app and its settings are left untouched.' + #13#10 + #13#10 +
    'Choose Yes to delete them, or No to keep them for a future install.' + #13#10 +
    'Recordings in your Videos folder are never removed.',
    mbConfirmation, MB_YESNO or MB_DEFBUTTON2);
  RemoveUserData := Answer = IDYES;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usPostUninstall) and RemoveUserData then
  begin
    // QStandardPaths::AppDataLocation with organizationName "Ferrous" and
    // applicationName "Ferrous Studio Qt Shell".
    DelTree(ExpandConstant('{userappdata}\Ferrous\Ferrous Studio Qt Shell'), True, True, True);
    // Cache/local data, if the shell starts using it. Separate from the egui app.
    DelTree(ExpandConstant('{localappdata}\Ferrous\Ferrous Studio Qt Shell'), True, True, True);
    // The shell writes its settings document to %TEMP% while the engine applies it.
    DeleteFile(ExpandConstant('{%TEMP}\ferrous-qt-shell-settings.json'));
    // Deliberately NOT removed: {userappdata}\Ferrous itself (the egui app keeps
    // data\app.ron there), {userappdata}\Ferrous Studio, {localappdata}\Ferrous Studio,
    // or anything under the user's Videos folder.
  end;
end;
