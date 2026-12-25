; Inno Setup script for the Resonance Windows installer.
; Input: dist\Resonance (made by scripts/package-windows.sh).
; Build: ISCC.exe /DAppVersion=0.1.303 scripts\windows-installer.iss
; Output: dist\Resonance-Setup-x86_64.exe
;
; Installs per user, without admin rights, to %LOCALAPPDATA%\Programs\Resonance.
; Settings (%APPDATA%\resonance) and the library cache (%LOCALAPPDATA%\resonance)
; are left in place on uninstall, so a reinstall keeps them.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{6C1E3F0A-8B52-4C7D-9E1A-2F4B7D9C0A35}
AppName=Resonance
AppVersion={#AppVersion}
AppVerName=Resonance {#AppVersion}
AppPublisher=Resonance
VersionInfoVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\Resonance
DefaultGroupName=Resonance
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SourceDir=..\dist
OutputDir=.
OutputBaseFilename=Resonance-Setup-x86_64
SetupIconFile=Resonance\resonance.ico
UninstallDisplayIcon={app}\resonance.ico
UninstallDisplayName=Resonance
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=yes
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "openwith"; Description: "Add Resonance to ""Open with"" for audio files"; GroupDescription: "File types:"; Flags: unchecked

[Files]
Source: "Resonance\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Resonance"; Filename: "{app}\bin\resonance.exe"; IconFilename: "{app}\resonance.ico"
Name: "{autodesktop}\Resonance"; Filename: "{app}\bin\resonance.exe"; IconFilename: "{app}\resonance.ico"; Tasks: desktopicon

[Registry]
; "Open with" entries only (HKCU, per user). The current default player is not replaced.
Root: HKCU; Subkey: "Software\Classes\Resonance.Audio"; ValueType: string; ValueData: "Audio file"; Flags: uninsdeletekey; Tasks: openwith
Root: HKCU; Subkey: "Software\Classes\Resonance.Audio\DefaultIcon"; ValueType: string; ValueData: "{app}\resonance.ico"; Tasks: openwith
Root: HKCU; Subkey: "Software\Classes\Resonance.Audio\shell\open\command"; ValueType: string; ValueData: """{app}\bin\resonance.exe"" ""%1"""; Tasks: openwith
#define Ext(E) \
  "Root: HKCU; Subkey: ""Software\Classes\." + E + "\OpenWithProgids""; ValueType: string; ValueName: ""Resonance.Audio""; ValueData: """"; Flags: uninsdeletevalue; Tasks: openwith"
; Audio types from AUDIO_EXTENSIONS in resonance-core/src/library.rs (video containers left out).
{#Ext("mp3")}
{#Ext("flac")}
{#Ext("ogg")}
{#Ext("oga")}
{#Ext("opus")}
{#Ext("m4a")}
{#Ext("m4b")}
{#Ext("aac")}
{#Ext("wav")}
{#Ext("wv")}
{#Ext("ape")}
{#Ext("aiff")}
{#Ext("aif")}
{#Ext("mpc")}
{#Ext("spx")}
{#Ext("mka")}

[Run]
Filename: "{app}\bin\resonance.exe"; Description: "{cm:LaunchProgram,Resonance}"; Flags: nowait postinstall skipifsilent
