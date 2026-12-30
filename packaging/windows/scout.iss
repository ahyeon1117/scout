; Inno Setup installer script for Scout (Windows x64)
#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif

[Setup]
AppId={{8D4F6C2B-9F53-4E24-A876-2A9B61E5F0C1}
AppName=Scout
AppVersion={#AppVersion}
AppVerName=Scout {#AppVersion}
AppPublisher=Scout
AppPublisherURL=https://github.com/ahyeon1117/scout
AppSupportURL=https://github.com/ahyeon1117/scout/issues
DefaultDirName={autopf}\Scout
DefaultGroupName=Scout
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\..\dist
OutputBaseFilename=Scout-Setup-v{#AppVersion}-windows-x64
SetupIconFile=..\..\assets\scout.ico
UninstallDisplayIcon={app}\scout.exe
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "바탕 화면에 바로 가기 만들기"; GroupDescription: "추가 작업:"
Name: "contextmenu"; Description: "탐색기 폴더 우클릭 메뉴에 'Scout로 분석' 추가"; GroupDescription: "추가 작업:"

[Files]
Source: "..\..\target\release\scout.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\scout-cli.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Scout"; Filename: "{app}\scout.exe"
Name: "{autodesktop}\Scout"; Filename: "{app}\scout.exe"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Classes\Directory\shell\Scout"; ValueType: string; ValueData: "Scout로 분석"; Flags: uninsdeletekey; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\shell\Scout"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\scout.exe"",0"; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\shell\Scout\command"; ValueType: string; ValueData: """{app}\scout.exe"" ""%1"""; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Scout"; ValueType: string; ValueData: "Scout로 분석"; Flags: uninsdeletekey; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Scout"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\scout.exe"",0"; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Scout\command"; ValueType: string; ValueData: """{app}\scout.exe"" ""%V"""; Tasks: contextmenu

[Run]
Filename: "{app}\scout.exe"; Description: "Scout 실행"; Flags: nowait postinstall skipifsilent
