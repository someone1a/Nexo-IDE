#define ProductName "Nexo IDE Developer Preview"
#define ProductVersion "0.1.0"
#ifndef PayloadDir
  #error PayloadDir must designate the verified staging directory
#endif
#ifndef PackageDir
  #error PackageDir must designate the private output directory
#endif

[Setup]
AppId={{C789708E-37F0-45DC-97A9-A7DF5274654B}
AppName={#ProductName}
AppVersion={#ProductVersion}
AppPublisher=Nexo IDE
VersionInfoVersion=0.1.0.0
VersionInfoProductName={#ProductName}
DefaultDirName={localappdata}\Programs\Nexo IDE Developer Preview
DefaultGroupName={#ProductName}
PrivilegesRequired=lowest
SetupArchitecture=x64
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
OutputDir={#PackageDir}
OutputBaseFilename=Nexo-IDE-0.1.0-Developer-Preview-Setup-x64
SetupIconFile={#PayloadDir}\nexo-preview.ico
UninstallDisplayIcon={app}\nexo-app.exe
DisableProgramGroupPage=yes
DisableDirPage=yes
CloseApplications=yes
RestartApplications=no
WizardStyle=modern
Compression=lzma2
SolidCompression=yes

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#PayloadDir}\nexo-app.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\nexo-preview.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\LEEME.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\runtime\*.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{group}\{#ProductName}"; Filename: "{app}\nexo-app.exe"; WorkingDir: "{app}"
Name: "{group}\{cm:UninstallProgram,{#ProductName}}"; Filename: "{uninstallexe}"
Name: "{userdesktop}\{#ProductName}"; Filename: "{app}\nexo-app.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[InstallDelete]
Type: files; Name: "{userdesktop}\{#ProductName}.lnk"; Tasks: not desktopicon
