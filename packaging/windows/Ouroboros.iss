; The Windows installer (Inno Setup): the app, the CLAP and VST3 plugins, and the jam server.
;   iscc /DVersion=0.4.1 packaging\windows\Ouroboros.iss
; expects dist\windows (Ouroboros.exe, Ouroboros.clap, Ouroboros.vst3, ouroboros-jam.exe, Ouroboros.ico)

[Setup]
AppId={{7E1D5B42-93AF-4E6C-8D07-C2B95F1A608E}
AppName=Ouroboros
AppVersion={#Version}
AppVerName=Ouroboros {#Version}
AppPublisher=William Maitland
AppPublisherURL=https://williammaitland.net/apps.html#ouroboros
AppSupportURL=https://github.com/anotherwildo/ouroboros/issues
SourceDir=..\..
OutputDir=dist
OutputBaseFilename=Ouroboros-{#Version}-Windows-Setup
DefaultDirName={autopf}\Ouroboros
DefaultGroupName=Ouroboros
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\Ouroboros.exe
SetupIconFile=dist\windows\Ouroboros.ico
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
MinVersion=10.0.17763
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Types]
Name: "full"; Description: "The app and the plugins"
Name: "custom"; Description: "Choose what to install"; Flags: iscustom

[Components]
Name: "app"; Description: "Ouroboros app"; Types: full custom
Name: "clap"; Description: "CLAP plugin (Bitwig, REAPER and others)"; Types: full custom
Name: "vst3"; Description: "VST3 plugin (most DAWs)"; Types: full custom
Name: "jam"; Description: "Jam server (only to host sessions all the time)"

[Tasks]
Name: "desktopicon"; Description: "Add a desktop shortcut"; Components: app; Flags: unchecked

[Files]
Source: "dist\windows\Ouroboros.exe"; DestDir: "{app}"; Components: app; Flags: ignoreversion
Source: "dist\windows\ouroboros-jam.exe"; DestDir: "{app}"; Components: jam; Flags: ignoreversion
Source: "LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "dist\windows\Ouroboros.clap"; DestDir: "{commoncf64}\CLAP"; Components: clap; Flags: ignoreversion
Source: "dist\windows\Ouroboros.vst3\*"; DestDir: "{commoncf64}\VST3\Ouroboros.vst3"; Components: vst3; Flags: recursesubdirs ignoreversion

[Icons]
Name: "{autoprograms}\Ouroboros"; Filename: "{app}\Ouroboros.exe"; Components: app
Name: "{autodesktop}\Ouroboros"; Filename: "{app}\Ouroboros.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\Ouroboros.exe"; Description: "Open Ouroboros"; Components: app; Flags: nowait postinstall skipifsilent
