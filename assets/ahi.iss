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
; It closes the window to replace it, and not the Server, which is `ahi-cli.exe`: that goes on.
CloseApplicationsFilter=ahi-app.exe

[Languages]
Name: en; MessagesFile: compiler:Default.isl
Name: ko; MessagesFile: compiler:Languages\Korean.isl

[Files]
Source: ..\target\release\ahi-app.exe; DestDir: {app}; Flags: ignoreversion
Source: ..\target\release\ahi-cli.exe; DestDir: {app}; Flags: ignoreversion; BeforeInstall: SetAside('ahi-cli')

[Icons]
Name: {userprograms}\ahi; Filename: {app}\ahi-app.exe

[Run]
Filename: {app}\ahi-app.exe; Description: {cm:LaunchProgram,ahi}; Flags: nowait postinstall skipifsilent

[UninstallRun]
; Which would keep its program in use.
Filename: {app}\ahi-cli.exe; Parameters: server stop; Flags: runhidden; RunOnceId: StopServer

[UninstallDelete]
; What an update set aside.
Type: files; Name: {app}\*.old

[Code]
// Removes a program. A running one cannot be removed, only renamed: the next update check removes
// it.
procedure SetAside(Name: String);
var
  Program_, Aside: String;
begin
  Program_ := ExpandConstant('{app}\') + Name + '.exe';
  if not FileExists(Program_) or DeleteFile(Program_) then
    exit;
  Aside := ExpandConstant('{app}\') + Name + '.old';
  // One set aside earlier may still run and keep its name.
  if FileExists(Aside) and not DeleteFile(Aside) then
    Aside := ExpandConstant('{app}\') + Name + '-' + GetDateTimeString('yyyymmddhhnnss', #0, #0) + '.old';
  RenameFile(Program_, Aside);
end;

// `ahi.exe` is the one program of 0.5.0 and older, which would open a window of that version.
procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    SetAside('ahi');
end;
