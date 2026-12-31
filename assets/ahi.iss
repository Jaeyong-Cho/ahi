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
UninstallDisplayIcon={app}\ahi.exe
OutputDir=..\target\release
OutputBaseFilename=ahi-windows-x64-setup

[Languages]
Name: en; MessagesFile: compiler:Default.isl
Name: ko; MessagesFile: compiler:Languages\Korean.isl

[Files]
Source: ..\target\release\ahi.exe; DestDir: {app}; Flags: ignoreversion

[Icons]
Name: {userprograms}\ahi; Filename: {app}\ahi.exe

[Run]
Filename: {app}\ahi.exe; Description: {cm:LaunchProgram,ahi}; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; What an update set aside.
Type: files; Name: {app}\*.old
