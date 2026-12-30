; seex Windows installer script (Inno Setup 6+).
;
; Build from the repository root with:
;   & "C:\Users\mufei\AppData\Local\Programs\Inno Setup 6\ISCC.exe" "installer\seex.iss"
;
; The release workflow can override AppVersion, SourceExe, SetupIcon and
; OutputDir with ISCC's /D switches, e.g.:
;   ISCC.exe /DAppVersion=7.5.1 /DSourceExe=..\target\release\seex.exe installer\seex.iss

#ifndef AppVersion
  #define AppVersion "7.5.1"
#endif
#ifndef SourceExe
  #define SourceExe "..\target\release\seex.exe"
#endif
#ifndef SetupIcon
  #define SetupIcon "seex.ico"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif

[Setup]
AppId={{A5AE338A-F870-4DB2-98A1-03C7B012A699}
AppName=seex
AppVersion={#AppVersion}
AppVerName=seex {#AppVersion}
AppPublisher=kurveno
AppPublisherURL=https://github.com/kurveno/seex
AppSupportURL=https://github.com/mufei01/seex
AppUpdatesURL=https://github.com/mufei01/seex/releases
VersionInfoVersion={#AppVersion}
VersionInfoProductName=seex
VersionInfoProductVersion={#AppVersion}
VersionInfoDescription=seex {#AppVersion}
DefaultDirName={autopf}\seex
DefaultGroupName=seex
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequiredOverridesAllowed=dialog commandline
OutputDir={#OutputDir}
OutputBaseFilename=seex-v{#AppVersion}-windows-x86_64-setup
SetupIconFile={#SetupIcon}
UninstallDisplayName=seex {#AppVersion}
UninstallDisplayIcon={app}\seex.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "seex.exe"; Flags: ignoreversion

[Icons]
Name: "{group}\seex"; Filename: "{app}\seex.exe"
Name: "{autodesktop}\seex"; Filename: "{app}\seex.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\seex.exe"; Description: "{cm:LaunchProgram,seex}"; Flags: nowait postinstall skipifsilent

[Code]
// The app starts with the language chosen on the installer's language page.
// The preference is only a fallback for a fresh installation: the app's own
// saved settings always take precedence, and upgrades keep them untouched.
procedure CurStepChanged(CurStep: TSetupStep);
var
  ConfigFile, LanguageFile, LanguageCode: String;
begin
  if CurStep <> ssPostInstall then
    Exit;

  ConfigFile := ExpandConstant('{userappdata}\kurveno\SeExEgui\config\export_config.json');
  if FileExists(ConfigFile) then
    Exit;

  if ActiveLanguage = 'chinesesimplified' then
    LanguageCode := 'chinese'
  else if ActiveLanguage = 'english' then
    LanguageCode := 'english'
  else
    Exit;

  LanguageFile := ExpandConstant('{userappdata}\kurveno\SeExEgui\config\install_language.txt');
  ForceDirectories(ExtractFileDir(LanguageFile));
  SaveStringToFile(LanguageFile, LanguageCode, False);
end;
