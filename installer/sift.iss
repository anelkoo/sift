; Built by build.ps1, which passes AppVersion.
#ifndef AppVersion
  #error Run installer\build.ps1
#endif

[Setup]
AppId={{3B0E6A52-6F0B-4C0B-9D0C-51F7A0E0C6D1}
AppName=Sift
AppVersion={#AppVersion}
AppPublisher=anelkoo
AppPublisherURL=https://github.com/anelkoo/sift
AppSupportURL=https://github.com/anelkoo/sift/issues
LicenseFile=..\LICENSE
DefaultDirName={autopf}\Sift
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
ChangesEnvironment=yes
; Created by sift-gui.exe: setup and uninstall ask to close Sift first.
AppMutex=SiftIsRunning
SetupIconFile=..\assets\sift.ico
UninstallDisplayName=Sift
UninstallDisplayIcon={app}\sift.ico
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir=..\target\installer
OutputBaseFilename=sift-{#AppVersion}-setup

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "de"; MessagesFile: "compiler:Languages\German.isl"

[CustomMessages]
en.PathTask=Add the "sift" command to PATH (terminal, AI tools)
de.PathTask=Befehl "sift" zum PATH hinzufügen (Terminal, KI-Tools)

[Tasks]
Name: "path"; Description: "{cm:PathTask}"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "..\target\release\sift-gui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\sift.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\sift.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Sift"; Filename: "{app}\sift-gui.exe"; IconFilename: "{app}\sift.ico"
Name: "{autodesktop}\Sift"; Filename: "{app}\sift-gui.exe"; IconFilename: "{app}\sift.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\sift-gui.exe"; Description: "{cm:LaunchProgram,Sift}"; Flags: nowait postinstall skipifsilent

[Code]
function EnvKey: String;
begin
  if IsAdminInstallMode then
    Result := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
  else
    Result := 'Environment';
end;

{ False when PATH exists but cannot be read: writing then would wipe it. }
function ReadPath(var Path: String): Boolean;
begin
  Path := '';
  Result := RegQueryStringValue(HKA, EnvKey, 'Path', Path) or not RegValueExists(HKA, EnvKey, 'Path');
end;

procedure AddToPath;
var
  Path: String;
begin
  if not ReadPath(Path) then exit;
  if Pos(';' + Lowercase(ExpandConstant('{app}')) + ';', ';' + Lowercase(Path) + ';') > 0 then exit;
  if (Path <> '') and (Path[Length(Path)] <> ';') then Path := Path + ';';
  RegWriteExpandStringValue(HKA, EnvKey, 'Path', Path + ExpandConstant('{app}'));
end;

procedure RemoveFromPath;
var
  Path, Dir: String;
  At: Integer;
begin
  if not ReadPath(Path) then exit;
  Dir := ExpandConstant('{app}');
  At := Pos(';' + Lowercase(Dir) + ';', ';' + Lowercase(Path) + ';');
  if At = 0 then exit;
  { At is also the position of Dir in Path. Take one separator with it. }
  if At > 1 then
    Delete(Path, At - 1, Length(Dir) + 1)
  else
    Delete(Path, 1, Length(Dir) + 1);
  RegWriteExpandStringValue(HKA, EnvKey, 'Path', Path);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('path') then AddToPath;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then RemoveFromPath;
end;
