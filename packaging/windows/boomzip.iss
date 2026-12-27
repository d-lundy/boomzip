; Makes the Windows installer: iscc /DVersion=1.2.3 /DArch=x64 packaging\windows\boomzip.iss
; It needs no administrator. Uninstalling removes everything it added, and the settings.

#if Arch == "arm64"
  #define Runs "arm64"
#else
  ; Windows 11 on ARM64 can run it too, only slower.
  #define Runs "x64compatible"
#endif

[Setup]
; The same for both, so that one replaces the other.
AppId={{5B1C4C7E-6B0E-4B7D-9C39-8C0D8E0B7A51}
AppName=boomzip
AppVersion={#Version}
AppPublisher=d-lundy
VersionInfoVersion={#Version}
DefaultDirName={autopf}\boomzip
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed={#Runs}
ArchitecturesInstallIn64BitMode={#Runs}
MinVersion=10.0.19041
ChangesAssociations=yes
CloseApplications=yes
Compression=lzma2/max
SolidCompression=yes
SetupIconFile=boomzip.ico
UninstallDisplayName=boomzip
UninstallDisplayIcon={app}\boomzip.exe
WizardStyle=modern
OutputDir=..\..\dist
OutputBaseFilename=boomzip-{#Version}-windows-{#Arch}-setup

[Files]
Source: "..\..\dist\windows\{#Arch}\boomzip.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\windows\{#Arch}\boomzip.com"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\NOTICE"; DestDir: "{app}"; DestName: "NOTICE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\boomzip"; Filename: "{app}\boomzip.exe"; AppUserModelID: "io.github.d-lundy.boomzip"
; The right-click entry below handles one item. This one handles many at once.
Name: "{usersendto}\Compress with boomzip"; Filename: "{app}\boomzip.exe"; Parameters: "--compress"

[Run]
; After an update that boomzip started itself. Not with the administrator's rights.
Filename: "{app}\boomzip.exe"; Flags: nowait runasoriginaluser; Check: IsUpdate

[UninstallDelete]
; They list the archives opened last. An update doesn't uninstall, so it keeps them.
Type: files; Name: "{userappdata}\boomzip\settings"
Type: dirifempty; Name: "{userappdata}\boomzip"

[Registry]
; Keys the entries below are put into. Uninstalling goes from the bottom up, so these come last, and
; they go only if nothing else uses them.
Root: HKA; Subkey: "Software\Classes\*\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\Directory\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.zip"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.zip\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.zip"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.zip\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.7z"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.7z\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.7z"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.7z\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.rar"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.rar\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.rar"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.rar\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.tar"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.tar\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tar"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tar\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.gz"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.gz\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.gz"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.gz\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.tgz"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.tgz\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tgz"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tgz\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.bz2"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.bz2\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.bz2"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.bz2\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.tbz2"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.tbz2\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tbz2"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tbz2\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.xz"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.xz\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.xz"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.xz\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.txz"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.txz\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.txz"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.txz\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.zst"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.zst\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.zst"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.zst\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.tzst"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.tzst\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tzst"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tzst\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.iso"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.iso\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.iso"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.iso\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.cab"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.cab\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.cab"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.cab\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.deb"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.deb\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.deb"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.deb\shell"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.rpm"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\.rpm\OpenWithProgids"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.rpm"; Flags: uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.rpm\shell"; Flags: uninsdeletekeyifempty

; What opens an archive. Windows asks the user before it changes a default.
Root: HKA; Subkey: "Software\Classes\boomzip.archive"; ValueType: string; ValueData: "Archive"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\boomzip.archive\DefaultIcon"; ValueType: string; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\boomzip.archive\shell\open\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" ""%1"""
Root: HKA; Subkey: "Software\boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\boomzip\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "boomzip"
Root: HKA; Subkey: "Software\boomzip\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Opens and makes archives"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "boomzip"; ValueData: "Software\boomzip\Capabilities"; Flags: uninsdeletevalue

; Right-click on any file or folder.
Root: HKA; Subkey: "Software\Classes\*\shell\boomzip.compress"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Compress with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\*\shell\boomzip.compress"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\*\shell\boomzip.compress"; ValueType: string; ValueName: "MultiSelectModel"; ValueData: "Single"
Root: HKA; Subkey: "Software\Classes\*\shell\boomzip.compress\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --compress ""%1"""
Root: HKA; Subkey: "Software\Classes\Directory\shell\boomzip.compress"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Compress with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Directory\shell\boomzip.compress"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\Directory\shell\boomzip.compress"; ValueType: string; ValueName: "MultiSelectModel"; ValueData: "Single"
Root: HKA; Subkey: "Software\Classes\Directory\shell\boomzip.compress\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --compress ""%1"""

; Right-click on an archive.
Root: HKA; Subkey: "Software\Classes\.zip\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\boomzip\Capabilities\FileAssociations"; ValueType: string; ValueName: ".zip"; ValueData: "boomzip.archive"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.zip\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.zip\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.zip\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.7z\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\boomzip\Capabilities\FileAssociations"; ValueType: string; ValueName: ".7z"; ValueData: "boomzip.archive"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.7z\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.7z\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.7z\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.rar\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\boomzip\Capabilities\FileAssociations"; ValueType: string; ValueName: ".rar"; ValueData: "boomzip.archive"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.rar\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.rar\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.rar\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.tar\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\boomzip\Capabilities\FileAssociations"; ValueType: string; ValueName: ".tar"; ValueData: "boomzip.archive"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tar\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tar\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tar\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.gz\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\boomzip\Capabilities\FileAssociations"; ValueType: string; ValueName: ".gz"; ValueData: "boomzip.archive"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.gz\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.gz\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.gz\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.tgz\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\boomzip\Capabilities\FileAssociations"; ValueType: string; ValueName: ".tgz"; ValueData: "boomzip.archive"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tgz\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tgz\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tgz\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.bz2\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\boomzip\Capabilities\FileAssociations"; ValueType: string; ValueName: ".bz2"; ValueData: "boomzip.archive"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.bz2\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.bz2\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.bz2\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.tbz2\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\boomzip\Capabilities\FileAssociations"; ValueType: string; ValueName: ".tbz2"; ValueData: "boomzip.archive"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tbz2\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tbz2\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tbz2\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.xz\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\boomzip\Capabilities\FileAssociations"; ValueType: string; ValueName: ".xz"; ValueData: "boomzip.archive"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.xz\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.xz\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.xz\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.txz\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\boomzip\Capabilities\FileAssociations"; ValueType: string; ValueName: ".txz"; ValueData: "boomzip.archive"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.txz\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.txz\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.txz\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.zst\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\boomzip\Capabilities\FileAssociations"; ValueType: string; ValueName: ".zst"; ValueData: "boomzip.archive"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.zst\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.zst\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.zst\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.tzst\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\boomzip\Capabilities\FileAssociations"; ValueType: string; ValueName: ".tzst"; ValueData: "boomzip.archive"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tzst\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tzst\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.tzst\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
; Not among the capabilities, which would make boomzip the default: Windows opens discs and CAB files itself.
Root: HKA; Subkey: "Software\Classes\.iso\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.iso\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.iso\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.iso\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.cab\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.cab\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.cab\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.cab\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.deb\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.deb\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.deb\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.deb\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""
Root: HKA; Subkey: "Software\Classes\.rpm\OpenWithProgids"; ValueType: string; ValueName: "boomzip.archive"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.rpm\shell\boomzip.extract"; ValueType: string; ValueName: "MUIVerb"; ValueData: "Extract with boomzip"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.rpm\shell\boomzip.extract"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\boomzip.exe,0"
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.rpm\shell\boomzip.extract\command"; ValueType: string; ValueData: """{app}\boomzip.exe"" --extract ""%1"""

[Code]
// Windows can't delete a program that runs, and then nothing would be left to remove it later.
function IsRunning: Boolean;
var
  Name: String;
  Stream: TFileStream;
begin
  Result := False;
  Name := ExpandConstant('{app}\boomzip.exe');
  if FileExists(Name) then
    try
      Stream := TFileStream.Create(Name, fmOpenReadWrite);
      Stream.Free;
    except
      Result := True;
    end;
end;

// src/app/install.rs starts it like this, just before boomzip ends.
function IsUpdate: Boolean;
begin
  Result := ExpandConstant('{param:UPDATE|0}') = '1';
end;

// Whether boomzip still runs after some tenths of a second. Windows, or a virus scanner, can hold the
// file for a moment after the app has ended.
function KeepsRunning(Tenths: Integer): Boolean;
var
  Waited: Integer;
begin
  Waited := 0;
  Result := IsRunning;
  while Result and (Waited < Tenths) do
  begin
    Sleep(100);
    Waited := Waited + 1;
    Result := IsRunning;
  end;
end;

// Waits for boomzip to end. Another window of it may still work on something, so this asks.
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if not IsUpdate then
    Exit;
  while KeepsRunning(100) do
    if SuppressibleMsgBox('boomzip is still open. Close it, then choose Retry.', mbError, MB_RETRYCANCEL, IDCANCEL) = IDCANCEL then
    begin
      Result := 'boomzip is still open.';
      Exit;
    end;
end;

function InitializeUninstall: Boolean;
var
  Tenths: Integer;
begin
  Result := True;
  // Nobody waits in front of a silent one, and it can't ask.
  if UninstallSilent then
    Tenths := 100
  else
    Tenths := 10;
  while Result and KeepsRunning(Tenths) do
    if UninstallSilent then
    begin
      Log('boomzip is still open.');
      Result := False;
    end
    else
      Result := MsgBox('boomzip is still open. Close it, then choose Retry.', mbError, MB_RETRYCANCEL) = IDRETRY;
end;
