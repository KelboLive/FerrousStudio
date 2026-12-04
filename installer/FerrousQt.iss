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
;
; Install defaults to the current user (no UAC):
;   %LOCALAPPDATA%\Programs\Ferrous Studio Qt Preview
; Pass /ALLUSERS to install for all users instead (needs elevation); only that
; mode can run the optional VC++ redistributable during setup.

#ifndef AppVersion
  #define AppVersion "1.1.6"
#endif

; Payload produced by tools/package-qt.ps1. Override with /DQtPayload=... if
; it was staged somewhere else. The path is relative to this script.
#ifndef QtPayload
  #define QtPayload "..\target\qt-package\FerrousStudio-Qt"
#endif

; Resolve the payload for the compile-time checks below: SourcePath + relative
; path normally, or the raw value when /DQtPayload was given as an absolute
; path. [Files] keeps using {#QtPayload}; Inno resolves that relative to this
; script.
#if DirExists(AddBackslash(SourcePath) + QtPayload)
  #define PayloadCheckDir AddBackslash(SourcePath) + QtPayload
#else
  #define PayloadCheckDir QtPayload
#endif

; Fail the compile when the package is incomplete. This mirrors the staged-tree
; assertions in tools/package-qt.ps1; a stale target\qt-package is the most
; likely cause. Payload layout is documented in docs/QT-PACKAGING.md.
#if !FileExists(PayloadCheckDir + '\ferrous_qt.exe')
  #error Payload is missing ferrous_qt.exe. Run tools/package-qt.ps1 first.
#endif
; Bundled so a clean machine can record on first launch (docs/FFMPEG-STRATEGY.md).
#if !FileExists(PayloadCheckDir + '\ffmpeg.exe')
  #error Payload is missing ffmpeg.exe. Run tools/package-qt.ps1 with the pinned FFmpeg.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_ffi.dll')
  #error Payload is missing ferrous_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_tiktok_ffi.dll')
  #error Payload is missing ferrous_tiktok_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_vst3_ffi.dll')
  #error Payload is missing ferrous_vst3_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_autotune_ffi.dll')
  #error Payload is missing ferrous_autotune_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_config_ffi.dll')
  #error Payload is missing ferrous_config_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_obsimport_ffi.dll')
  #error Payload is missing ferrous_obsimport_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_preflight_ffi.dll')
  #error Payload is missing ferrous_preflight_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_diagnostics_ffi.dll')
  #error Payload is missing ferrous_diagnostics_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_filters_ffi.dll')
  #error Payload is missing ferrous_filters_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_multiview_ffi.dll')
  #error Payload is missing ferrous_multiview_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_migrate_ffi.dll')
  #error Payload is missing ferrous_migrate_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_vertical_ffi.dll')
  #error Payload is missing ferrous_vertical_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_hotkeys_ffi.dll')
  #error Payload is missing ferrous_hotkeys_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_remote_ffi.dll')
  #error Payload is missing ferrous_remote_ffi.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous_remote_dispatch_ffi.dll')
  #error Payload is missing ferrous_remote_dispatch_ffi.dll. Run tools/package-qt.ps1 first.
#endif
; Virtual camera source (ferrous-vcam-source's cdylib, staged as ferrous_vcam.dll)
; and the OBS plugin host. Neither is loaded at launch, so nothing else notices
; if they are dropped; the installer registers the camera below.
#if !FileExists(PayloadCheckDir + '\ferrous_vcam.dll')
  #error Payload is missing ferrous_vcam.dll (virtual camera source). Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\ferrous-obs-host.exe')
  #error Payload is missing ferrous-obs-host.exe (OBS plugin host). Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\WebView2Loader.dll')
  #error Payload is missing WebView2Loader.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\kddockwidgets-qt62.dll')
  #error Payload is missing kddockwidgets-qt62.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\com\kdab\dockwidgets\qmldir')
  #error Payload is missing com\kdab\dockwidgets\qmldir. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\com\kdab\dockwidgets\kddockwidgetsplugin.dll')
  #error Payload is missing com\kdab\dockwidgets\kddockwidgetsplugin.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\qml\QtQuick\Dialogs\qmldir')
  #error Payload is missing qml\QtQuick\Dialogs (Settings path browse). Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\Qt6QuickDialogs2.dll')
  #error Payload is missing Qt6QuickDialogs2.dll (Settings path browse). Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\Qt6QuickDialogs2QuickImpl.dll')
  #error Payload is missing Qt6QuickDialogs2QuickImpl.dll (Settings path browse). Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\qml\QtQuick\Effects\qmldir')
  #error Payload is missing qml\QtQuick\Effects (PreviewPanel MultiEffect). Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\Qt6Core.dll')
  #error Payload is missing Qt6Core.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\Qt6Quick.dll')
  #error Payload is missing Qt6Quick.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\Qt6QuickEffects.dll')
  #error Payload is missing Qt6QuickEffects.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\platforms\qwindows.dll')
  #error Payload is missing platforms\qwindows.dll. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\licenses\Qt-LGPL-3.0.txt')
  #error Payload is missing licenses\Qt-LGPL-3.0.txt. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\licenses\Qt-GPL-3.0.txt')
  #error Payload is missing licenses\Qt-GPL-3.0.txt. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\licenses\KDDockWidgets-LICENSE.txt')
  #error Payload is missing licenses\KDDockWidgets-LICENSE.txt. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\THIRD-PARTY-NOTICES.md')
  #error Payload is missing THIRD-PARTY-NOTICES.md. Run tools/package-qt.ps1 first.
#endif
#if !FileExists(PayloadCheckDir + '\LICENSE')
  #error Payload is missing LICENSE. Run tools/package-qt.ps1 first.
#endif

; windeployqt only copies vc_redist.x64.exe when it runs under vcvars64.bat.
; If the payload has no redist, the installer still compiles and simply leaves
; the runtime to the machine/administrator.
#if FileExists(PayloadCheckDir + '\vc_redist.x64.exe')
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
AppComments=Preview build of the Qt Quick shell. Installs alongside the classic Ferrous Studio app with its own program files and data folder; settings presets are shared.
AppPublisher=KelboLive
AppPublisherURL=https://github.com/KelboLive/FerrousStudio
AppSupportURL=https://github.com/KelboLive/FerrousStudio/issues
AppUpdatesURL=https://github.com/KelboLive/FerrousStudio/releases
; Per-user by default: {autopf} is %LOCALAPPDATA%\Programs when
; PrivilegesRequired=lowest. /ALLUSERS switches to Program Files.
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
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=commandline
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
; The virtual camera is a COM in-proc server that must be registered machine-wide
; (HKLM\Software\Classes\CLSID\{93AC3189-...}): the Windows Frame Server runs as a
; service and loads the DLL, so HKCU does not work. That is the same command the
; classic app's Tools -> Install Virtual Camera runs (regsvr32 /s, elevated).
; An /ALLUSERS setup is already elevated and registers without a prompt; a per-user
; setup asks for administrator approval once. Silent installs register only when
; elevated or when /TASKS=vcam is passed to an elevated setup.
Name: "vcam"; Description: "Register the virtual camera (asks for administrator approval; without it the Virtual Camera stays inactive)"; GroupDescription: "Integration:"; Check: VcamNeedsRegistration
#ifdef HAVE_VCREDIST
; Shown only in an interactive, all-users install and only when the x64 VC++
; 2015-2022 runtime is missing. A per-user install cannot run the redistributable
; (it needs elevation); it keeps a copy in {app}\redist instead and says so on
; the Ready page. Silent installs never run vc_redist.
Name: "vcredist"; Description: "Install the Microsoft Visual C++ 2015-2022 Redistributable (missing on this PC; required by the Qt shell)"; GroupDescription: "Runtime:"; Check: NeedsVcRuntime and IsAdminInstallMode and not WizardSilent
#endif

[Files]
; Qt, KDDW, ffmpeg.exe, the fifteen ferrous_* FFI DLLs, ferrous_vcam.dll,
; ferrous-obs-host.exe and all QML stay app-local under {app}
; so they remain replaceable (LGPLv3). The redist is staged to {tmp} for the
; all-users task and deleted after Setup. In per-user mode a missing runtime
; gets a copy in {app}\redist for the operator to run.
Source: "{#QtPayload}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "vc_redist.x64.exe,*.pdb,*.lib,*.exp,*.ilk"
#ifdef HAVE_VCREDIST
Source: "{#QtPayload}\vc_redist.x64.exe"; DestDir: "{tmp}"; Flags: deleteafterinstall
Source: "{#QtPayload}\vc_redist.x64.exe"; DestDir: "{app}\redist"; Flags: ignoreversion; Check: NeedsVcRuntime and not IsAdminInstallMode
#endif

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
; Open the notices in Notepad: a clean machine has no association for .md, so a
; shortcut straight to the file would only show "How do you want to open this?".
Name: "{group}\Third-Party Notices"; Filename: "{sys}\notepad.exe"; Parameters: """{app}\THIRD-PARTY-NOTICES.md"""
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
#ifdef HAVE_VCREDIST
Filename: "{tmp}\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "Installing Microsoft Visual C++ Redistributable..."; Check: NeedsVcRuntime and IsAdminInstallMode; Tasks: vcredist; Flags: waituntilterminated
#endif
; Do not offer to launch when the VC++ runtime is still missing: the Qt shell
; cannot start, and a per-user setup cannot install the redistributable itself
; (the Ready page points at {app}\redist\vc_redist.x64.exe instead).
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Check: not NeedsVcRuntime; Flags: nowait postinstall skipifsilent

[Code]
const
  // ---------------------------------------------------------------------
  // User-data paths touched by the uninstaller.
  //
  // Mirrors the uninstall manifest contract:
  //   crates/ferrous-config-ffi/src/cleanup.rs  (categories)
  //   crates/ferrous-core/src/paths.rs          (APP_DIR = 'Ferrous Studio')
  // Keep this list in sync when the manifest changes.
  //
  // Qt-preview-owned (QStandardPaths::AppDataLocation, ui-qt/main.cpp):
  //   %APPDATA%\Ferrous\Ferrous Studio Qt Shell\
  //     dock-layout.json      dock layout + window state   ('settings')
  //     tiktok.json           TikTok settings/state          ('accounts')
  //     tiktok.session        TikTok login session           ('accounts')
  //     vst3-state.json       VST3 plug-in state            ('accounts')
  //     webview2-profile\     browser cache/cookies        ('caches')
  //   HKCU\Software\Ferrous\Ferrous Studio Qt Shell         (QSettings readouts)
  //   %LOCALAPPDATA%\Ferrous\Ferrous Studio Qt Shell         ('caches')
  //
  // Shared with the classic egui app; only the listed files are touched:
  //   %APPDATA%\Ferrous Studio\settings-presets.json         (manifest: presets)
  //   %APPDATA%\Ferrous Studio\filter-presets.json           (manifest: presets)
  //   %APPDATA%\Ferrous Studio\vst3-cache.json               (manifest: caches)
  //   %APPDATA%\Ferrous Studio\ferrous-studio.log            (manifest: logs)
  //   %APPDATA%\Ferrous Studio\ferrous-studio.previous.log   (manifest: logs)
  //   %APPDATA%\Ferrous Studio\crash-*.txt                   (manifest: logs)
  //   %APPDATA%\Ferrous Studio\native-crash.txt              (manifest: logs)
  //   %TEMP%\ferrous-qt-*                                    (manifest: temp)
  //   %TEMP%\ferrous-autotune-*                              (manifest: temp)
  //
  // Never listed (classic egui app data, manifest categories that are not
  // ours): %APPDATA%\Ferrous Studio\profiles, active.json, settings*.json,
  // scenes*.json, collections, screenshots, sounds, plugins, webview,
  // tiktok*.json/session, and %APPDATA%\Ferrous\data. Replay-buffer scratch
  // (replay-*) is also left alone: it can contain recent footage.
  //
  // NEVER listed here: recordings or any output path. cleanup.rs keeps
  // 'recordings', 'screenshots', 'sounds' and 'plugins' protected; there is
  // no path below the user's Videos folder in this script. Do not add one.
  QtShellFolder = 'Ferrous\Ferrous Studio Qt Shell';
  SharedConfigFolder = 'Ferrous Studio';
  QtSettingsKey = 'Software\Ferrous\Ferrous Studio Qt Shell';

  // The virtual camera source's COM class id (crates/ferrous-vcam/src/lib.rs
  // CLSID). DllRegisterServer writes HKLM\Software\Classes\CLSID\<id>\InprocServer32
  // pointing at the DLL; the Frame Server service loads it from there.
  VcamClsid = '{93AC3189-7309-4939-A983-6883CEE48652}';

var
  ChkLayout, ChkAccounts, ChkPresets, ChkCaches, ChkLogs, ChkTemp: TNewCheckBox;
  RemoveLayout, RemoveAccounts, RemovePresets: Boolean;
  RemoveCaches, RemoveLogs, RemoveTemp: Boolean;

{ --------------------------------------------------------------------- }
{ Process guard                                                         }
{ --------------------------------------------------------------------- }

function FerrousProcessRunning(const ExeName: String): Boolean;
var
  ResultCode: Integer;
  Command: String;
begin
  // tasklist + find avoids parsing localized output and needs no temp file.
  // find returns 0 when the image name appears, 1 when it does not. Use
  // absolute tool paths so a restricted PATH cannot skip the guard. The
  // /s /c ""..."" form is required: cmd strips the first quote otherwise.
  Result := False;
  Command := '/s /c ""' + ExpandConstant('{sys}\tasklist.exe') + '" /FI "IMAGENAME eq ' +
    ExeName + '" /NH | "' + ExpandConstant('{sys}\find.exe') + '" /I "' +
    ExeName + '" >NUL 2>NUL';
  if Exec(ExpandConstant('{cmd}'), Command, '', SW_HIDE, ewWaitUntilTerminated,
    ResultCode) then
    Result := ResultCode = 0;
end;

function FerrousAppRunning: Boolean;
begin
  // Qt preview, the installed egui shell, and a raw cargo build of it.
  Result := FerrousProcessRunning('ferrous_qt.exe') or
    FerrousProcessRunning('Ferrous Studio.exe') or
    FerrousProcessRunning('ferrous.exe');
end;

{ --------------------------------------------------------------------- }
{ Runtime checks                                                        }
{ --------------------------------------------------------------------- }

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

function NeedsWebView2Runtime: Boolean;
var
  V: String;
begin
  // The WebView2 Evergreen runtime is present on Windows 11 and on most
  // updated Windows 10 machines, but not on every clean 1809/21H2 image.
  Result := not (RegQueryStringValue(HKLM64, 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', V) and (V <> '') and (V <> '0.0.0.0'))
        and not (RegQueryStringValue(HKLM32, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', V) and (V <> '') and (V <> '0.0.0.0'))
        and not (RegQueryStringValue(HKCU, 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', V) and (V <> '') and (V <> '0.0.0.0'));
end;

{ --------------------------------------------------------------------- }
{ Virtual camera registration                                           }
{                                                                       }
{ ferrous_vcam.dll is a Media Foundation camera source (a COM in-proc  }
{ server), not a DirectShow filter: DllRegisterServer writes           }
{ HKLM\Software\Classes\CLSID\93AC3189-7309-4939-A983-6883CEE48652\     }
{ InprocServer32, because the Windows Frame Server service loads it.    }
{ the Windows Frame Server service loads it. The classic app does the   }
{ same thing from Tools -> Install Virtual Camera                       }
{ (ferrous_vcam::win::install -> ShellExecuteW("runas", "regsvr32")).   }
{ A per-user setup therefore needs one elevation; there is no HKCU      }
{ equivalent.                                                          }
{ --------------------------------------------------------------------- }

function VcamDllPath: String;
begin
  Result := ExpandConstant('{app}\ferrous_vcam.dll');
end;

function VcamRegisteredHere: Boolean;
var
  Server: String;
begin
  // HKLM64 is the same view a 64-bit regsvr32 writes to, whatever the
  // bitness of this setup process.
  Result := RegQueryStringValue(HKLM64,
    'Software\Classes\CLSID\' + VcamClsid + '\InprocServer32', '', Server) and
    (CompareText(Server, VcamDllPath) = 0);
end;

function VcamNeedsRegistration: Boolean;
begin
  // Already pointing at this copy (reinstall/repair): nothing to offer.
  Result := not VcamRegisteredHere;
end;

function RunRegsvr32(const Dll: String; Unregister: Boolean): Boolean;
var
  Params: String;
  ExitCode: Integer;
begin
  Params := '/s ';
  if Unregister then
    Params := Params + '/u ';
  Params := Params + '"' + Dll + '"';
  ExitCode := -1;

  if IsAdminInstallMode then
    // Already elevated (an /ALLUSERS setup, or an elevated uninstaller):
    // no second prompt, exactly the command the classic app runs.
    Result := Exec(ExpandConstant('{sysnative}\regsvr32.exe'), Params, '',
      SW_HIDE, ewWaitUntilTerminated, ExitCode) and (ExitCode = 0)
  else
    // Per-user setup: one ShellExecute("runas") prompt, the same as
    // ferrous_vcam::win::install. Declining returns a shell error, and the
    // install still succeeds.
    Result := ShellExec('runas', ExpandConstant('{sysnative}\regsvr32.exe'), Params,
      '', SW_HIDE, ewWaitUntilTerminated, ExitCode) and (ExitCode = 0);

  if not Result then
    Log('regsvr32 ' + Params + ' did not complete (code ' + IntToStr(ExitCode) + ')');
end;

procedure RegisterVcam;
begin
  if not WizardIsTaskSelected('vcam') then
  begin
    Log('Virtual camera registration not selected; the camera stays inactive.');
    Exit;
  end;
  // A silent, per-user setup cannot elevate without a prompt nobody asked
  // for; the Ready-page note and docs/QT-PACKAGING.md carry the command.
  if WizardSilent and (not IsAdminInstallMode) then
  begin
    Log('Skipping virtual camera registration: a per-user silent install cannot elevate.');
    Exit;
  end;

  if RunRegsvr32(VcamDllPath, False) then
  begin
    Log('Virtual camera registered: ' + VcamDllPath);
    Exit;
  end;

  if not WizardSilent then
    MsgBox('The virtual camera was not registered (administrator approval was declined or regsvr32 failed).' + #13#10 + #13#10 +
      'The rest of the install is complete. To use the Virtual Camera later, run this in an elevated Command Prompt:' + #13#10 +
      '    regsvr32 /s "' + VcamDllPath + '"', mbInformation, MB_OK);
end;

procedure UnregisterVcam;
begin
  // Only remove the registration this install owns. If HKLM points at another
  // copy (the classic app's folder), leave it: that install unregisters it.
  if not VcamRegisteredHere then
  begin
    Log('Virtual camera is not registered to this install; leaving the CLSID alone.');
    Exit;
  end;
  if UninstallSilent and (not IsAdminInstallMode) then
  begin
    Log('Skipping virtual camera unregistration: a per-user silent uninstall cannot elevate.');
    Exit;
  end;

  if RunRegsvr32(VcamDllPath, True) then
    Log('Virtual camera unregistered: ' + VcamDllPath)
  else
    Log('Virtual camera could not be unregistered; the CLSID may still point at a removed DLL.');
end;

{ --------------------------------------------------------------------- }
{ Install: refuse while either shell is running                         }
{ --------------------------------------------------------------------- }

function InitializeSetup: Boolean;
begin
  Result := True;
  if FerrousAppRunning then
  begin
    if not WizardSilent then
      MsgBox('Ferrous Studio is running. Close the classic app and the Qt shell, then run this installer again.',
        mbError, MB_OK);
    Result := False;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  // Re-check right before the files are copied: the user may have started the
  // app while reading the wizard.
  NeedsRestart := False;
  if FerrousAppRunning then
    Result := 'Ferrous Studio is running. Close it, then click Retry.'
  else
    Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  // After the files are copied (the task is only meaningful then) and before
  // the optional launch, so the camera works on first use.
  if CurStep = ssPostInstall then
    RegisterVcam;
end;

procedure CurPageChanged(CurPageID: Integer);
var
  Note: String;
begin
  if CurPageID <> wpReady then
    Exit;
  Note := '';
#ifdef HAVE_VCREDIST
  if NeedsVcRuntime then
  begin
    if IsAdminInstallMode then
      Note := Note + #13#10#13#10 +
        'Microsoft Visual C++ 2015-2022 x64 runtime is missing. Tick the Runtime task to install it; the Qt shell cannot start without it.'
    else
      Note := Note + #13#10#13#10 +
        'Microsoft Visual C++ 2015-2022 x64 runtime is missing. This per-user install cannot install it automatically: after setup, run "' +
        ExpandConstant('{app}') + '\redist\vc_redist.x64.exe" as administrator, or re-run setup with /ALLUSERS.';
  end;
#endif
  if NeedsWebView2Runtime then
    Note := Note + #13#10#13#10 +
      'Microsoft Edge WebView2 Runtime was not found. The Browser dock needs it; install it from Microsoft. The rest of the shell starts without it.';
  if VcamNeedsRegistration then
  begin
    if IsAdminInstallMode then
      Note := Note + #13#10#13#10 +
        'The virtual camera will be registered for all users (the Windows Frame Server loads ferrous_vcam.dll from the install folder).'
    else
      Note := Note + #13#10#13#10 +
        'The virtual camera must be registered machine-wide (the Windows Frame Server loads it), so setup will ask for administrator approval once. ' +
        'Untick "Register the virtual camera" to skip it; you can register later from an elevated Command Prompt with: regsvr32 /s "' +
        ExpandConstant('{app}') + '\ferrous_vcam.dll"';
  end;
  if Note <> '' then
    WizardForm.ReadyMemo.Text := WizardForm.ReadyMemo.Text + Note;
end;

{ --------------------------------------------------------------------- }
{ Uninstall: data-offer form                                           }
{ --------------------------------------------------------------------- }

function AddText(Parent: TSetupForm; Top, Height: Integer;
  const Caption: String): TNewStaticText;
begin
  Result := TNewStaticText.Create(Parent);
  Result.Parent := Parent;
  Result.Left := ScaleX(24);
  Result.Top := Top;
  Result.Width := Parent.ClientWidth - ScaleX(48);
  Result.Height := Height;
  Result.AutoSize := False;
  Result.WordWrap := True;
  Result.Caption := Caption;
end;

function AddCheckBox(Parent: TSetupForm; Top: Integer; const Caption: String;
  Checked: Boolean): TNewCheckBox;
begin
  Result := TNewCheckBox.Create(Parent);
  Result.Parent := Parent;
  Result.Left := ScaleX(24);
  Result.Top := Top;
  Result.Width := Parent.ClientWidth - ScaleX(48);
  Result.Caption := Caption;
  Result.Checked := Checked;
end;

function ShowUserDataOffer: Boolean;
var
  Form: TSetupForm;
  OkButton, CancelButton: TNewButton;
  ButtonWidth, Y: Integer;
begin
  // The uninstaller has no wizard pages, so the data-offer page is a modal
  // form shown from InitializeUninstall. Cancel aborts the whole uninstall;
  // nothing has been removed yet.
  Result := False;
  Form := CreateCustomForm(ScaleX(660), ScaleY(500), True, True);
  try
    Form.Caption := 'Uninstall {#AppName}';

    Y := ScaleY(16);
    AddText(Form, Y, ScaleY(22), 'Choose what to remove');
    Y := Y + ScaleY(30);
    AddText(Form, Y, ScaleY(58),
      'The program files are always removed. Tick any user data you also want to remove; ' +
      'anything left unticked is kept for a future install.');
    Y := Y + ScaleY(66);

    // Default: keep settings, sign-in state and presets. Offer caches, logs
    // and temp scratch (all rebuildable) as the task requires. Keep each
    // caption on one line; TNewCheckBox has no WordWrap.
    ChkLayout := AddCheckBox(Form, Y,
      'Settings, profiles and dock layout (dock-layout.json, window state)',
      False);
    Y := Y + ScaleY(30);
    ChkAccounts := AddCheckBox(Form, Y,
      'Sign-in state (TikTok session, VST3 plug-in state)',
      False);
    Y := Y + ScaleY(30);
    ChkPresets := AddCheckBox(Form, Y,
      'Presets and templates (shared with the classic Ferrous Studio app)',
      False);
    Y := Y + ScaleY(30);
    ChkCaches := AddCheckBox(Form, Y,
      'Caches (WebView2 profile, Qt cache, plug-in scan cache)',
      True);
    Y := Y + ScaleY(30);
    ChkLogs := AddCheckBox(Form, Y,
      'Logs and crash reports (ferrous-studio*.log, crash-*.txt)',
      True);
    Y := Y + ScaleY(30);
    ChkTemp := AddCheckBox(Form, Y,
      'Temporary scratch in %TEMP% (ferrous-qt-*, ferrous-autotune-*)',
      True);
    Y := Y + ScaleY(38);

    AddText(Form, Y, ScaleY(34),
      'Presets are settings-presets.json and filter-presets.json. Logs include native-crash.txt.');
    Y := Y + ScaleY(42);

    AddText(Form, Y, ScaleY(50),
      'Recordings and every output folder are left untouched: this uninstaller never deletes a video, ' +
      'screenshot or sound you added, and it has no path under your Videos folder.');
    Y := Y + ScaleY(58);
    AddText(Form, Y, ScaleY(34),
      'Removing settings, sign-in state or presets cannot be undone.');

    OkButton := TNewButton.Create(Form);
    OkButton.Parent := Form;
    OkButton.Caption := 'Remove selected and uninstall';
    OkButton.ModalResult := mrOk;
    OkButton.Default := True;
    OkButton.Height := ScaleY(25);

    CancelButton := TNewButton.Create(Form);
    CancelButton.Parent := Form;
    CancelButton.Caption := 'Cancel uninstall';
    CancelButton.ModalResult := mrCancel;
    CancelButton.Cancel := True;
    CancelButton.Height := ScaleY(25);

    ButtonWidth := Form.CalculateButtonWidth([OkButton.Caption, CancelButton.Caption]);
    OkButton.Width := ButtonWidth;
    CancelButton.Width := ButtonWidth;
    OkButton.Top := Form.ClientHeight - ScaleY(39);
    CancelButton.Top := OkButton.Top;
    CancelButton.Left := Form.ClientWidth - ScaleX(16) - ButtonWidth;
    OkButton.Left := CancelButton.Left - ScaleX(8) - ButtonWidth;

    Form.ActiveControl := ChkLayout;
    Result := Form.ShowModal() = mrOk;
    if Result then
    begin
      RemoveLayout := ChkLayout.Checked;
      RemoveAccounts := ChkAccounts.Checked;
      RemovePresets := ChkPresets.Checked;
      RemoveCaches := ChkCaches.Checked;
      RemoveLogs := ChkLogs.Checked;
      RemoveTemp := ChkTemp.Checked;
    end;
  finally
    Form.Free();
  end;
end;

procedure ApplySilentDefaults(const Clean: String);
var
  All: Boolean;
begin
  // Silent uninstall keeps data unless /CLEAN=1 (or /CLEAN=all) is passed.
  // This matches the shipping installer and the previous Qt script.
  All := (Clean = '1') or (Clean = 'all') or (Clean = 'ALL');
  RemoveLayout := All;
  RemoveAccounts := All;
  RemovePresets := All;
  RemoveCaches := All;
  RemoveLogs := All;
  RemoveTemp := All;
end;

procedure DeleteTempPattern(const Pattern: String);
var
  FindRec: TFindRec;
  Path: String;
begin
  if FindFirst(Pattern, FindRec) then
  try
    repeat
      if (FindRec.Name <> '.') and (FindRec.Name <> '..') then
      begin
        Path := ExtractFilePath(Pattern) + FindRec.Name;
        if (FindRec.Attributes and FILE_ATTRIBUTE_DIRECTORY) <> 0 then
          DelTree(Path, True, True, True)
        else
          DeleteFile(Path);
      end;
    until not FindNext(FindRec);
  finally
    FindClose(FindRec);
  end;
end;

procedure RemoveSelectedUserData;
var
  QtData, QtLocal, Shared, TempDir: String;
begin
  // Last-moment guard: if a portable copy of the app was started while the
  // uninstaller ran, leave the data alone rather than deleting files in use.
  if FerrousAppRunning then
  begin
    Log('Skipping user-data removal: Ferrous Studio is running');
    Exit;
  end;

  // Every path here is documented in the const block above and in
  // docs/QT-PACKAGING.md. No recordings or output path is ever added.
  QtData := ExpandConstant('{userappdata}\' + QtShellFolder);
  QtLocal := ExpandConstant('{localappdata}\' + QtShellFolder);
  Shared := ExpandConstant('{userappdata}\' + SharedConfigFolder);
  TempDir := ExpandConstant('{%TEMP%}');

  if RemoveLayout then
  begin
    Log('Removing Qt preview layout/settings');
    DeleteFile(QtData + '\dock-layout.json');
    RegDeleteKeyIncludingSubkeys(HKCU, QtSettingsKey);
  end;

  if RemoveAccounts then
  begin
    Log('Removing Qt preview sign-in state');
    DeleteFile(QtData + '\tiktok.json');
    DeleteFile(QtData + '\tiktok.session');
    DeleteFile(QtData + '\vst3-state.json');
  end;

  if RemovePresets then
  begin
    // Shared with the classic app: only the two preset stores, never the
    // rest of %APPDATA%\Ferrous Studio.
    Log('Removing shared preset stores');
    DeleteFile(Shared + '\settings-presets.json');
    DeleteFile(Shared + '\settings-presets.json.tmp');
    DeleteFile(Shared + '\filter-presets.json');
    DeleteFile(Shared + '\filter-presets.json.tmp');
  end;

  if RemoveCaches then
  begin
    Log('Removing Qt preview and shared caches');
    DelTree(QtData + '\webview2-profile', True, True, True);
    DelTree(QtLocal, True, True, True);
    DeleteFile(Shared + '\vst3-cache.json');
  end;

  if RemoveLogs then
  begin
    Log('Removing log and crash files');
    DeleteFile(Shared + '\ferrous-studio.log');
    DeleteFile(Shared + '\ferrous-studio.previous.log');
    DeleteFile(Shared + '\native-crash.txt');
    DeleteTempPattern(Shared + '\crash-*.txt');
  end;

  if RemoveTemp then
  begin
    Log('Removing Qt preview temp scratch');
    DeleteTempPattern(TempDir + '\ferrous-qt-*');
    DeleteTempPattern(TempDir + '\ferrous-autotune-*');
  end;

  // Remove folders only when they are now empty. The shared parents
  // (%APPDATA%\Ferrous, %LOCALAPPDATA%\Ferrous) are never deleted with
  // contents: RemoveDir fails silently on a non-empty folder.
  RemoveDir(QtData);
  RemoveDir(ExpandConstant('{userappdata}\Ferrous'));
  RemoveDir(QtLocal);
  RemoveDir(ExpandConstant('{localappdata}\Ferrous'));
end;

function InitializeUninstall: Boolean;
var
  Clean: String;
begin
  Result := False;

  // Refuse while either shell is running: in-use files would leave a broken
  // install, and the data folders could be written while they are removed.
  if FerrousAppRunning then
  begin
    if not UninstallSilent then
      MsgBox('Ferrous Studio is running. Close the classic app and the Qt shell, then run the uninstaller again.',
        mbError, MB_OK);
    Exit;
  end;

  if UninstallSilent then
  begin
    Clean := ExpandConstant('{param:CLEAN|0}');
    ApplySilentDefaults(Clean);
    Result := True;
    Exit;
  end;

  Result := ShowUserDataOffer;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  // usUninstall runs before the files are removed, so the DLL is still there
  // for DllUnregisterServer.
  if CurUninstallStep = usUninstall then
    UnregisterVcam;
  if CurUninstallStep = usPostUninstall then
    RemoveSelectedUserData;
end;
