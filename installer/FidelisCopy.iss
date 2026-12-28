; Fidelis Copy – script d'installation pour Inno Setup 7.1
; © S.BAILLEUL – Décembre 2026
;
; Compilation : ouvrir ce fichier dans Inno Setup 7.1 (ISIDE.exe) puis Compiler,
; ou en ligne de commande : ISCC.exe FidelisCopy.iss
; Les fichiers attendus sont dans ..\dist\ (fidelis.exe, fidelisc.exe) et ..\gpo\.

#define MyAppName "Fidelis Copy"
#define MyAppVersion "1.9.0"
#define MyAppPublisher "S.BAILLEUL"
#define MyAppExe "fidelis.exe"
#define MyCliExe "fidelisc.exe"

[Setup]
AppId={{64597114-5DBB-4704-ACB0-2F7F423CDB43}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppCopyright=© {#MyAppPublisher} 2026
VersionInfoVersion=1.9.0.0
VersionInfoDescription=Installation de {#MyAppName}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
; Installeur et installation 64 bits (Inno Setup 7)
SetupArchitecture=x64
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; Par défaut pour tous les utilisateurs (administrateur). /CURRENTUSER pour une installation sans droits.
PrivilegesRequired=admin
PrivilegesRequiredOverridesAllowed=dialog commandline
; Le raccourci « Envoyer vers » est volontairement celui de la personne qui installe.
UsedUserAreasWarning=no
WizardStyle=modern
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\{#MyAppExe}
UninstallDisplayName={#MyAppName}
OutputDir=..\dist
OutputBaseFilename=FidelisCopy-{#MyAppVersion}-setup
Compression=lzma2/ultra64
SolidCompression=yes
CloseApplications=yes
ChangesEnvironment=yes
LicenseFile=..\LICENSE.txt
; Signature de code (facultatif) : décommentez et définissez l'outil « signtool » dans Inno Setup.
; SignTool=signtool
; SignedUninstaller=yes

[Languages]
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
fr.TaskExplorer=Intégrer à l'Explorateur Windows (« Coller avec Fidelis Copy », Envoyer vers)
en.TaskExplorer=Integrate with Windows Explorer ("Paste with Fidelis Copy", Send to)
fr.TaskPath=Ajouter fidelisc.exe au PATH (ligne de commande)
en.TaskPath=Add fidelisc.exe to PATH (command line)
fr.TaskGroupIntegration=Intégration :
en.TaskGroupIntegration=Integration:
fr.PasteHere=Coller avec Fidelis Copy
en.PasteHere=Paste with Fidelis Copy
fr.PasteInto=Coller dans ce dossier avec Fidelis Copy
en.PasteInto=Paste into this folder with Fidelis Copy
fr.LaunchApp=Lancer Fidelis Copy
en.LaunchApp=Launch Fidelis Copy
fr.Manual=Manuel d'utilisation (PDF)
en.Manual=User manual (PDF)

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "explorer"; Description: "{cm:TaskExplorer}"; GroupDescription: "{cm:TaskGroupIntegration}"
Name: "addpath"; Description: "{cm:TaskPath}"; GroupDescription: "{cm:TaskGroupIntegration}"; Flags: unchecked

[Files]
Source: "..\dist\{#MyAppExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\{#MyCliExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\Manuel-Fidelis-Copy.pdf"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "..\LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
; Modèles de stratégie de groupe, à copier dans le magasin central par l'administrateur
Source: "..\gpo\FidelisCopy.admx"; DestDir: "{app}\GPO"; Flags: ignoreversion
Source: "..\gpo\fr-FR\FidelisCopy.adml"; DestDir: "{app}\GPO\fr-FR"; Flags: ignoreversion
Source: "..\gpo\en-US\FidelisCopy.adml"; DestDir: "{app}\GPO\en-US"; Flags: ignoreversion
Source: "..\deploy\*"; DestDir: "{app}\Deploiement"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExe}"
Name: "{autoprograms}\{#MyAppName} - {cm:Manual}"; Filename: "{app}\Manuel-Fidelis-Copy.pdf"; Check: FileExists(ExpandConstant('{app}\Manuel-Fidelis-Copy.pdf'))
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExe}"; Tasks: desktopicon
; « Envoyer vers » : les fichiers sélectionnés sont ajoutés après l'argument sendto
Name: "{usersendto}\{#MyAppName}"; Filename: "{app}\{#MyAppExe}"; Parameters: "sendto"; Tasks: explorer

[Registry]
; Clic droit sur le fond d'un dossier
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\FidelisCopy.Paste"; ValueType: string; ValueName: ""; ValueData: "{cm:PasteHere}"; Flags: uninsdeletekey; Tasks: explorer
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\FidelisCopy.Paste"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExe}"",0"; Tasks: explorer
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\FidelisCopy.Paste\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExe}"" paste ""%V"""; Tasks: explorer
; Clic droit sur un dossier
Root: HKA; Subkey: "Software\Classes\Directory\shell\FidelisCopy.Paste"; ValueType: string; ValueName: ""; ValueData: "{cm:PasteInto}"; Flags: uninsdeletekey; Tasks: explorer
Root: HKA; Subkey: "Software\Classes\Directory\shell\FidelisCopy.Paste"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExe}"",0"; Tasks: explorer
Root: HKA; Subkey: "Software\Classes\Directory\shell\FidelisCopy.Paste\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExe}"" paste ""%1"""; Tasks: explorer
; Clic droit sur un lecteur (clé USB, disque externe)
Root: HKA; Subkey: "Software\Classes\Drive\shell\FidelisCopy.Paste"; ValueType: string; ValueName: ""; ValueData: "{cm:PasteInto}"; Flags: uninsdeletekey; Tasks: explorer
Root: HKA; Subkey: "Software\Classes\Drive\shell\FidelisCopy.Paste"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExe}"",0"; Tasks: explorer
Root: HKA; Subkey: "Software\Classes\Drive\shell\FidelisCopy.Paste\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExe}"" paste ""%1"""; Tasks: explorer
; Chemins longs activés au niveau du système (Windows 10 1607 et suivants), uniquement en installation administrateur
Root: HKLM; Subkey: "SYSTEM\CurrentControlSet\Control\FileSystem"; ValueType: dword; ValueName: "LongPathsEnabled"; ValueData: "1"; Check: IsAdminInstallMode
; Emplacement d'installation, utile aux scripts de déploiement
Root: HKA; Subkey: "Software\FidelisCopy"; ValueType: string; ValueName: "InstallDir"; ValueData: "{app}"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\FidelisCopy"; ValueType: string; ValueName: "Version"; ValueData: "{#MyAppVersion}"

[Run]
Filename: "{app}\{#MyAppExe}"; Description: "{cm:LaunchApp}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; Retire du Planificateur de tâches Windows les planifications créées par Fidelis Copy
; (dossier « \Fidelis Copy\ »), pour ne pas laisser de tâches orphelines.
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -Command ""Get-ScheduledTask -TaskPath '\Fidelis Copy\' -ErrorAction SilentlyContinue | Unregister-ScheduledTask -Confirm:$false"""; Flags: runhidden; RunOnceId: "FidelisDelSchedTasks"

[Code]
const
  EnvKeyMachine = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';
  EnvKeyUser = 'Environment';

function EnvRoot: Integer;
begin
  if IsAdminInstallMode then Result := HKEY_LOCAL_MACHINE else Result := HKEY_CURRENT_USER;
end;

function EnvKey: String;
begin
  if IsAdminInstallMode then Result := EnvKeyMachine else Result := EnvKeyUser;
end;

procedure AddToPath(Dir: String);
var
  Paths: String;
begin
  if not RegQueryStringValue(EnvRoot, EnvKey, 'Path', Paths) then Paths := '';
  if Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Paths) + ';') > 0 then exit;
  if (Paths <> '') and (Copy(Paths, Length(Paths), 1) <> ';') then Paths := Paths + ';';
  RegWriteExpandStringValue(EnvRoot, EnvKey, 'Path', Paths + Dir);
end;

procedure RemoveFromPath(Dir: String);
var
  Paths: String;
begin
  if not RegQueryStringValue(EnvRoot, EnvKey, 'Path', Paths) then exit;
  Paths := ';' + Paths + ';';
  if StringChangeEx(Paths, ';' + Dir + ';', ';', True) = 0 then exit;
  while (Length(Paths) > 0) and (Paths[1] = ';') do Delete(Paths, 1, 1);
  while (Length(Paths) > 0) and (Paths[Length(Paths)] = ';') do Delete(Paths, Length(Paths), 1);
  RegWriteExpandStringValue(EnvRoot, EnvKey, 'Path', Paths);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addpath') then
    AddToPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveFromPath(ExpandConstant('{app}'));
end;
