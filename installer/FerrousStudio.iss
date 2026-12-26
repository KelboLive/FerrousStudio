; Ferrous Studio installer (Inno Setup 6). Built by .github/workflows/windows.yml from the files it
; gathers in dist\: run  ISCC /DAppVersion=1.0.0 installer\FerrousStudio.iss  from the repo root.

#ifndef AppVersion
  #define AppVersion "1.0.0"
#endif
#define AppName "Ferrous Studio"
#define AppExe "Ferrous Studio.exe"

[Setup]
AppId={{6B3E1F52-6A51-4C7B-9D8E-F3A0C2B4E117}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=KelboLive
AppPublisherURL=https://github.com/KelboLive/FerrousStudio
AppSupportURL=https://github.com/KelboLive/FerrousStudio/issues
AppUpdatesURL=https://github.com/KelboLive/FerrousStudio/releases
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
LicenseFile=..\LICENSE
OutputDir=..\release
OutputBaseFilename=FerrousStudio-{#AppVersion}-Setup
SetupIconFile=..\app\windows\ferrous.ico
UninstallDisplayIcon={app}\{#AppExe}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 1903: Windows Graphics Capture starts there.
MinVersion=10.0.18362
PrivilegesRequired=admin
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "firewall"; Description: "Allow Ferrous Link through Windows Firewall (needed to send or receive between PCs)"; GroupDescription: "Network:"

[Files]
Source: "..\dist\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\dist-redist\MicrosoftEdgeWebview2Setup.exe"; DestDir: "{tmp}"; Flags: deleteafterinstall

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
; WebView2 (browser sources and docks): Windows 11 has it; install it where it's missing.
Filename: "{tmp}\MicrosoftEdgeWebview2Setup.exe"; Parameters: "/silent /install"; StatusMsg: "Installing Microsoft Edge WebView2…"; Check: NeedsWebView2; Flags: waituntilterminated
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""{#AppName}"" dir=in action=allow program=""{app}\{#AppExe}"" enable=yes"; Flags: runhidden; Tasks: firewall
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""{#AppName}"""; Flags: runhidden; RunOnceId: "fw"

[Code]
function NeedsWebView2: Boolean;
var
  V: String;
begin
  Result := not (RegQueryStringValue(HKLM, 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', V) and (V <> '') and (V <> '0.0.0.0'))
        and not (RegQueryStringValue(HKCU, 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', V) and (V <> '') and (V <> '0.0.0.0'));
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
    'Remove your Ferrous Studio settings, scenes, profiles, sounds, caches and logs?' + #13#10 +
    'This also removes data left by older Ferrous and Ember Studio versions.' + #13#10 + #13#10 +
    'Choose Yes to delete them, or No to keep them for a future install.' + #13#10 +
    'Recordings in your Videos folder are never removed.',
    mbConfirmation, MB_YESNO or MB_DEFBUTTON2);
  RemoveUserData := Answer = IDYES;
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

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usPostUninstall) and RemoveUserData then
  begin
    // Settings, scenes, profiles, WebView2 data, plugins, sounds, caches, logs, replay scratch.
    DelTree(ExpandConstant('{userappdata}\Ferrous Studio'), True, True, True);
    DelTree(ExpandConstant('{localappdata}\Ferrous Studio'), True, True, True);
    // The app's earlier names: the settings were copied over, but the old folders stay behind.
    DelTree(ExpandConstant('{userappdata}\Ferrous'), True, True, True);
    DelTree(ExpandConstant('{userappdata}\EmberStudio'), True, True, True);
    // Per-session scratch files in %TEMP%.
    DeleteFile(ExpandConstant('{tmp}\ferrous-vcam.shm'));
    DeleteFile(ExpandConstant('{tmp}\ferrous-obs-host.log'));
    DeleteTempPattern(ExpandConstant('{tmp}\ferrous-browser-*'));
    DeleteTempPattern(ExpandConstant('{tmp}\ferrous-loop-*.ffconcat'));
  end;
end;
