[Setup]
AppName=Spectrum3K
AppVersion=0.1.0
AppPublisher=zaku-jd
AppPublisherURL=https://github.com/zaku-jd/spectrum3k
DefaultDirName={autopf}\Spectrum3K
DefaultGroupName=Spectrum3K
OutputBaseFilename=spectrum3k-setup
OutputDir=.
Compression=lzma2
SolidCompression=yes
PrivilegesRequired=lowest
SetupIconFile=icon.ico
UninstallDisplayIcon={app}\spectrum3k.exe
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern

[Files]
Source: "target\release\spectrum3k.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "icon.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "assets\GoogleSans-OFL.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Spectrum3K"; Filename: "{app}\spectrum3k.exe"; IconFilename: "{app}\icon.ico"
Name: "{group}\Uninstall Spectrum3K"; Filename: "{uninstallexe}"
Name: "{userstartup}\Spectrum3K"; Filename: "{app}\spectrum3k.exe"; IconFilename: "{app}\icon.ico"

[Run]
Filename: "{app}\spectrum3k.exe"; Description: "Launch Spectrum3K"; Flags: nowait postinstall skipifsilent
