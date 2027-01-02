; The setup program for Windows. Run after a release build: iscc assets\ahi.iss
[Setup]
AppName=ahi
; Windows shows no version for the app: the update button would leave an old one there.
AppVerName=ahi
; Where install.ps1, which the update button runs, puts the app. So it is not a choice.
DefaultDirName={localappdata}\Programs\ahi
DisableDirPage=yes
AlwaysShowDirOnReadyPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ShowLanguageDialog=no
WizardStyle=modern
SetupIconFile=icon.ico
UninstallDisplayIcon={app}\ahi-app.exe
OutputDir=..\target\release
OutputBaseFilename=ahi-windows-x64-setup

[Languages]
Name: en; MessagesFile: compiler:Default.isl
Name: ko; MessagesFile: compiler:Languages\Korean.isl

[Files]
Source: ..\target\release\ahi-app.exe; DestDir: {app}; Flags: ignoreversion
Source: ..\target\release\ahi-cli.exe; DestDir: {app}; Flags: ignoreversion

[Icons]
Name: {userprograms}\ahi; Filename: {app}\ahi-app.exe

[Run]
Filename: {app}\ahi-app.exe; Description: {cm:LaunchProgram,ahi}; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; What an update set aside.
Type: files; Name: {app}\*.old

[Code]
// Removes `ahi.exe`, the one program of 0.5.0 and older, which would open a window of that version.
// A running one cannot be removed, only renamed: the next update check removes it.
procedure CurStepChanged(CurStep: TSetupStep);
var
  OldProgram, Aside: String;
begin
  OldProgram := ExpandConstant('{app}\ahi.exe');
  if (CurStep <> ssPostInstall) or not FileExists(OldProgram) or DeleteFile(OldProgram) then
    exit;
  Aside := ExpandConstant('{app}\ahi.old');
  // One set aside earlier may still run and keep its name.
  if FileExists(Aside) and not DeleteFile(Aside) then
    Aside := ExpandConstant('{app}\ahi-') + GetDateTimeString('yyyymmddhhnnss', #0, #0) + '.old';
  RenameFile(OldProgram, Aside);
end;
