[Setup]
AppName=OmniFetch
AppVersion=0.1.0
AppPublisher=Shifat Hasan
DefaultDirName={autopf}\OmniFetch
DefaultGroupName=OmniFetch
OutputDir=..\..\dist
OutputBaseFilename=OmniFetch-windows-x64-setup
Compression=lzma2
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Files]
Source: "..\..\target\release\omnifetch-desktop.exe"; DestDir: "{app}"; DestName: "OmniFetch.exe"; Flags: ignoreversion
Source: "..\..\target\release\omnifetch.exe"; DestDir: "{app}"; DestName: "omnifetch.exe"; Flags: ignoreversion

[Icons]
Name: "{group}\OmniFetch"; Filename: "{app}\OmniFetch.exe"
Name: "{commondesktop}\OmniFetch"; Filename: "{app}\OmniFetch.exe"

[Run]
Filename: "{app}\OmniFetch.exe"; Description: "Launch OmniFetch"; Flags: nowait postinstall skipifsilent
