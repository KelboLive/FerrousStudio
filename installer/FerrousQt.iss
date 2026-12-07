; Ferrous Studio Qt preview installer (Inno Setup 6.6 or newer).
;
; 6.6 is the floor because the uninstall data dialog uses the 6.6
; CreateCustomForm(ClientWidth, ClientHeight, KeepSizeX, KeepSizeY) signature
; (whose width and height are unscaled and must not be wrapped in ScaleX/ScaleY)
; and the virtual-camera code uses the IsAdmin support function.
;
; This is the TEST/PREVIEW installer for the Qt Quick shell staged by
; tools/package-qt.ps1. It is deliberately separate from the shipping egui
; installer in installer/FerrousStudio.iss: its own AppId, install directory,
; Start-menu group and uninstaller, so both shells can coexist.
;
; Build the payload first:
;   pwsh -File tools/package-qt.ps1 -SkipBuild
; The payload file list (and the compile-time guard below) comes from
; installer/payload.manifest.json; installer/payload.files.iss is generated from
; it by tools/update-payload-files.ps1. Then compile from the repository root:
;   ISCC /DAppVersion=1.1.6 installer/FerrousQt.iss
;
; The output is written to target\qt-package (never to the shipping release\).
; This script does not sign anything. It deliberately has no SignTool= directive:
; an undefined sign tool aborts even an unsigned compile (measured: ISCC exit 2,
; "Value of [Setup] section directive SignTool is invalid"), so a SignTool here
; would break the default unsigned build. Sign the staged payload BEFORE
; compiling (tools/package-qt.ps1 -Sign), then sign the resulting Setup AFTER
; ISCC:  pwsh -File tools/ferrous-sign.ps1 Sign -SetupOnly
; The build is self-signed (docs/SIGNING.md): tamper evidence and a publisher
; name once the certificate is trusted, NOT SmartScreen reputation. The
; uninstaller Inno generates at install time is not covered by signing the Setup.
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

; Fail the compile when the package is incomplete. The guards are generated
; from installer/payload.manifest.json into installer/payload.files.iss (Inno
; Setup cannot parse JSON at compile time); regenerate that include after a
; manifest edit with:
;   pwsh -NoProfile -File tools/update-payload-files.ps1
; tools/check-payload-parity.ps1 fails when the include and the manifest drift.
; A stale target\qt-package is the most likely cause of a failed compile.
; Payload layout is documented in docs/QT-PACKAGING.md.
#include "payload.files.iss"

; windeployqt only copies vc_redist.x64.exe when it runs under vcvars64.bat.
; If the payload has no redist, the installer still compiles and simply leaves
; the runtime to the machine/administrator.
#if FileExists(PayloadCheckDir + '\vc_redist.x64.exe')
  #define HAVE_VCREDIST
#endif

#define AppName "Ferrous Studio Beta"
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
MinVersion=10.0.18362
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
; An /ALLUSERS setup (or a setup started from an elevated console) is already
; elevated and registers without a prompt; any other per-user setup asks for
; administrator approval once. Silent installs register only when elevated, so
; `/VERYSILENT /ALLUSERS /TASKS=vcam` or an elevated `/VERYSILENT /TASKS=vcam`
; are the unattended forms; a non-elevated silent per-user install logs the skip.
; The camera source registers for MFCreateVirtualCamera, which exists only on
; Windows 11, so the task is not offered on Windows 10 (a registration there
; could never be loaded). One CLSID means one owner: installing the preview
; replaces a classic-app registration of the same camera (the Ready page says so).
Name: "vcam"; Description: "Register the virtual camera (asks for administrator approval; without it the Virtual Camera stays inactive)"; GroupDescription: "Integration:"; Check: VcamNeedsRegistration and IsWindows11OrLater; Flags: unchecked
#ifdef HAVE_VCREDIST
; Shown only in an interactive, all-users install and only when the x64 VC++
; 2015-2022 runtime is missing. A per-user install cannot run the redistributable
; (it needs elevation); it keeps a copy in {app}\redist instead and says so on
; the Ready page. Silent installs never run vc_redist; a silent all-users install
; also keeps the {app}\redist copy, because nothing can answer a task.
Name: "vcredist"; Description: "Install the Microsoft Visual C++ 2015-2022 Redistributable (missing on this PC; required by the Qt shell)"; GroupDescription: "Runtime:"; Check: NeedsVcRuntime and IsAdminInstallMode and not WizardSilent
#endif

[Files]
; Everything the manifest lists (Qt, KDDW, ffmpeg.exe, the fifteen ferrous_*
; FFI DLLs, ferrous_vcam.dll, ferrous-obs-host.exe, licences and all QML) stays
; app-local under {app} so it remains replaceable (LGPLv3). The payload list is
; installer/payload.manifest.json; this wildcard copies that staged folder. The
; redist is staged to {tmp} for the all-users task and deleted after Setup. A
; per-user install - and any silent install, where the Runtime task cannot be
; answered - keeps a copy in {app}\redist for the operator to run.
Source: "{#QtPayload}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "vc_redist.x64.exe,*.pdb,*.lib,*.exp,*.ilk"
#ifdef HAVE_VCREDIST
Source: "{#QtPayload}\vc_redist.x64.exe"; DestDir: "{tmp}"; Flags: deleteafterinstall
Source: "{#QtPayload}\vc_redist.x64.exe"; DestDir: "{app}\redist"; Flags: ignoreversion; Check: NeedsVcRuntime and (not IsAdminInstallMode or WizardSilent)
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
; (the Ready page points at {app}\redist\vc_redist.x64.exe instead; a silent
; install finds the same copy there).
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
  // Qt-preview-owned (QStandardPaths::AppDataLocation, ui-qt/main.cpp and
  // ui-qt/profilestore.cpp):
  //   %APPDATA%\Ferrous\Ferrous Studio Qt Shell\
  //     dock-layout.json      dock layout + window state   ('settings')
  //     active.json           active profile/collection     ('settings')
  //     profile-state.json    profile store manifest        ('settings')
  //     profiles\             saved profiles (scenes+settings) ('settings')
  //     collections\          saved scene collections      ('settings')
  //     qt-shell.lock         store lock (stale after a crash) ('settings')
  //     tiktok.json           TikTok settings/state          ('accounts')
  //     tiktok.session        TikTok login session           ('accounts')
  //     vst3-state.json       VST3 plug-in state            ('accounts')
  //     webview2-profile\     browser cache/cookies        ('caches')
  //   HKCU\Software\Ferrous\Ferrous Studio Qt Shell         (QSettings readouts)
  //   %LOCALAPPDATA%\Ferrous\Ferrous Studio Qt Shell         ('caches')
  //   %LOCALAPPDATA%\Ferrous\logs\ferrous-studio*.log       ('logs', engine log)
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
  // The engine log is not shared: the classic app logs through env_logger to
  // %APPDATA%\Ferrous Studio (app/src/main.rs), while the FFI engine logger
  // writes %LOCALAPPDATA%\Ferrous\logs (crates/ferrous-engine/src/logging.rs).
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
  // The Qt shell's own profiles/collections are JSON scene/settings stores,
  // not recordings; they still sit behind the (default off) settings choice.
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
  // absolute tool paths so a restricted PATH cannot skip the guard.
  //
  // cmd /s /c receives one outer-quoted command line: the leading `""` opens
  // cmd's own quote and the tasklist path's quote; the closing quote after the
  // redirects closes cmd's. Without that trailing quote cmd strips the last
  // quote it finds (the one after the image name), `find` gets
  // `name >NUL 2>NUL` as a literal pattern and fails with exit code 2, so the
  // guard silently never matched (measured: "FIND: Parameter format not
  // correct"). Keep the final `"` when editing this string.
  Result := False;
  Command := '/s /c ""' + ExpandConstant('{sys}\tasklist.exe') + '" /FI "IMAGENAME eq ' +
    ExeName + '" /NH | "' + ExpandConstant('{sys}\find.exe') + '" /I "' +
    ExeName + '" >NUL 2>NUL"';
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
  // The x64 2015-2022 redistributable writes this DWORD, and HKLM64 reads the
  // 64-bit view from this 32-bit setup. That registration is the only reliable
  // signal here: a FileExists check under {sys} is redirected to SysWOW64 when
  // the install runs in 32-bit mode (every per-user install), so it tests the
  // 32-bit runtime and would report an x86-only machine as complete - the Qt
  // shell would then fail to start with a missing VCRUNTIME140_1.dll.
  // When the registration is absent the answer is "needs it": installing
  // vc_redist over an existing runtime is a harmless repair, while a false
  // "present" leaves the app unusable. That also keeps the {app}\redist copy
  // and the Ready-page note for the per-user case.
  Result := not (RegQueryDWordValue(HKLM64,
    'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64', 'Installed', Installed)
    and (Installed = 1));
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
{ InprocServer32 (plus ThreadingModel=Both and the friendly name),      }
{ because the Windows Frame Server service loads it. The classic app    }
{ does the same thing from Tools -> Install Virtual Camera              }
{ (ferrous_vcam::win::install -> ShellExecuteW("runas", "regsvr32")).   }
{ A per-user setup therefore needs one elevation; there is no HKCU      }
{ equivalent.                                                           }
{                                                                       }
{ The camera is created with MFCreateVirtualCamera, which exists only   }
{ on Windows 11 (build 22000+). On Windows 10 a registration would be   }
{ written but never load, so it is skipped there.                       }
{                                                                       }
{ One CLSID means one owner. Installing this preview over a classic     }
{ install points the CLSID at the preview's DLL; uninstalling the       }
{ preview then removes that registration. It cannot be restored to the  }
{ classic copy here (this install never recorded it), so the Ready page }
{ warns and docs/BETA-RUNBOOK.md tells the operator to re-run the       }
{ classic app's Tools -> Install Virtual Camera once.                   }
{ --------------------------------------------------------------------- }

function VcamDllPath: String;
begin
  Result := ExpandConstant('{app}\ferrous_vcam.dll');
end;

function IsWindows11OrLater: Boolean;
begin
  // GetWindowsVersion packs major<<24 | minor<<16 | build; Windows 11 reports
  // 10.0 with a build of 22000 or more.
  Result := (GetWindowsVersion and $FFFF) >= 22000;
end;

function VcamRegisteredTo(const Dll: String): Boolean;
var
  Server: String;
begin
  // HKLM64 is the same view a 64-bit regsvr32 writes to, whatever the
  // bitness of this setup process.
  Result := RegQueryStringValue(HKLM64,
    'Software\Classes\CLSID\' + VcamClsid + '\InprocServer32', '', Server) and
    (CompareText(Server, Dll) = 0);
end;

function VcamRegisteredHere: Boolean;
begin
  Result := VcamRegisteredTo(VcamDllPath);
end;

function VcamRegisteredElsewhere: Boolean;
var
  Server: String;
begin
  // A registration exists, but it belongs to another Ferrous install (for
  // example the classic app). The task is still offered: registering this
  // copy is deliberate, and the Ready page says whose registration is taken.
  Result := RegQueryStringValue(HKLM64,
    'Software\Classes\CLSID\' + VcamClsid + '\InprocServer32', '', Server) and
    (Server <> '') and (CompareText(Server, VcamDllPath) <> 0);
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
  Launched: Boolean;
begin
  Params := '/s ';
  if Unregister then
    Params := Params + '/u ';
  Params := Params + '"' + Dll + '"';
  ExitCode := 0;

  if IsAdminInstallMode or IsAdmin then
  begin
    // Already elevated (an /ALLUSERS setup, an elevated uninstaller, or a
    // setup started from an administrator console): no second prompt,
    // exactly the command the classic app runs. Exec reports the exit code.
    Launched := Exec(ExpandConstant('{sysnative}\regsvr32.exe'), Params, '',
      SW_HIDE, ewWaitUntilTerminated, ExitCode);
    if Launched and (ExitCode <> 0) then
      Launched := False;
  end
  else
    // Per-user setup: one ShellExecute("runas") prompt, the same as
    // ferrous_vcam::win::install. ShellExec reports only whether the launch
    // succeeded - its ErrorCode is set on failure, not to the child's exit
    // code - so success is proven by reading the CLSID back instead.
    // Declining the prompt fails the launch and the install still succeeds.
    Launched := ShellExec('runas', ExpandConstant('{sysnative}\regsvr32.exe'), Params,
      '', SW_HIDE, ewWaitUntilTerminated, ExitCode);

  if not Launched then
  begin
    Log('regsvr32 ' + Params + ' could not be launched (code ' + IntToStr(ExitCode) + ')');
    Result := False;
    Exit;
  end;

  if Unregister then
    Result := not VcamRegisteredTo(Dll)
  else
    Result := VcamRegisteredTo(Dll);

  if not Result then
    Log('regsvr32 ' + Params + ' ran but the CLSID still points at ' +
      'another path; registration unchanged.');
end;

procedure RegisterVcam;
begin
  if not WizardIsTaskSelected('vcam') then
  begin
    Log('Virtual camera registration not selected; the camera stays inactive.');
    Exit;
  end;
  if not IsWindows11OrLater then
  begin
    // MFCreateVirtualCamera exists only on Windows 11; registering on Windows
    // 10 would write a CLSID nothing can load. The Ready page says so.
    Log('Skipping virtual camera registration: the camera API needs Windows 11.');
    Exit;
  end;
  // A silent per-user setup cannot elevate without a prompt nobody asked for.
  // An already-elevated silent setup (/ALLUSERS, or an administrator console)
  // does register; docs/QT-PACKAGING.md carries the manual command.
  if WizardSilent and not (IsAdminInstallMode or IsAdmin) then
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
  if UninstallSilent and not (IsAdminInstallMode or IsAdmin) then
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
    if not IsWindows11OrLater then
      Note := Note + #13#10#13#10 +
        'The virtual camera needs Windows 11 (it is a Media Foundation camera source); registration is not offered on this PC. The rest of the shell is unaffected.'
    else
    begin
      if VcamRegisteredElsewhere then
        Note := Note + #13#10#13#10 +
          'The virtual camera is currently registered to another Ferrous install (for example the classic app). Registering it here points the one machine-wide registration at this copy; if that succeeds, removing this preview removes it, so re-run the classic app''s Tools - Install Virtual Camera afterwards.';
      if IsAdminInstallMode then
        Note := Note + #13#10#13#10 +
          'The virtual camera will be registered for all users (the Windows Frame Server loads ferrous_vcam.dll from the install folder).'
      else
        Note := Note + #13#10#13#10 +
          'The virtual camera must be registered machine-wide (the Windows Frame Server loads it), so setup will ask for administrator approval once. ' +
          'Untick "Register the virtual camera" to skip it; you can register later from an elevated Command Prompt with: regsvr32 /s "' +
          ExpandConstant('{app}') + '\ferrous_vcam.dll"';
    end;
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
  // CreateCustomForm (Inno 6.6+) takes the client size in unscaled pixels and
  // scales it itself; wrapping these in ScaleX/ScaleY double-scaled the form
  // on a high-DPI display and pushed its right edge off a 1366-wide screen.
  Result := False;
  Form := CreateCustomForm(660, 500, True, True);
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
      'Settings, profiles, scenes and dock layout (Qt shell profile store)',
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

    AddText(Form, Y, ScaleY(50),
      'Settings is the Qt shell store (profiles, collections, active.json); presets are the two shared ' +
      'preset files. Logs include the engine log and native-crash.txt.');
    Y := Y + ScaleY(58);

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
    // The Qt shell's own profile store: dock layout plus the profile manifest,
    // active pointer and the profiles/collections JSON documents (scenes and
    // engine settings). Nothing here is a recording; recordings live wherever
    // Settings -> Record points and are never touched below.
    Log('Removing Qt preview settings, profiles, scenes and layout');
    DeleteFile(QtData + '\dock-layout.json');
    DeleteFile(QtData + '\active.json');
    DeleteFile(QtData + '\active.json.bad');
    DeleteFile(QtData + '\profile-state.json');
    DeleteFile(QtData + '\profile-state.json.bad');
    DeleteFile(QtData + '\qt-shell.lock');
    DelTree(QtData + '\profiles', True, True, True);
    DelTree(QtData + '\collections', True, True, True);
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
    // Classic-app locations (env_logger writes next to the settings).
    DeleteFile(Shared + '\ferrous-studio.log');
    DeleteFile(Shared + '\ferrous-studio.previous.log');
    DeleteFile(Shared + '\native-crash.txt');
    DeleteTempPattern(Shared + '\crash-*.txt');
    // The FFI engine logger writes the Qt shell's log under %LOCALAPPDATA%
    // (crates/ferrous-engine/src/logging.rs), not beside the classic settings:
    // ferrous-studio.log plus ferrous-studio.1.log .. .3.log.
    DeleteTempPattern(ExpandConstant('{localappdata}\Ferrous\logs') + '\ferrous-studio*.log');
    RemoveDir(ExpandConstant('{localappdata}\Ferrous\logs'));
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
