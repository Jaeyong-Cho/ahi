; The setup program for Windows. Run after a release build: iscc assets\hai.iss
[Setup]
AppName=hai
; Windows shows no version for the app: the update button would leave an old one there.
AppVerName=hai
; Where install.ps1, which the update button runs, puts the app. So it is not a choice.
DefaultDirName={localappdata}\Programs\hai
DisableDirPage=yes
AlwaysShowDirOnReadyPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ShowLanguageDialog=no
WizardStyle=modern
SetupIconFile=icon.ico
UninstallDisplayIcon={app}\hai.exe
OutputDir=..\target\release
OutputBaseFilename=hai-windows-x64-setup

[Languages]
Name: en; MessagesFile: compiler:Default.isl
Name: ko; MessagesFile: compiler:Languages\Korean.isl

[Files]
Source: ..\target\release\hai.exe; DestDir: {app}; Flags: ignoreversion

[Icons]
Name: {userprograms}\hai; Filename: {app}\hai.exe

[Run]
Filename: {app}\hai.exe; Description: {cm:LaunchProgram,hai}; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; What an update set aside.
Type: files; Name: {app}\*.old
