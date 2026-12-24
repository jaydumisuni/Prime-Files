; Prime Files installer (Inno Setup 6).
;
; Built by .github/workflows/release.yml:
;   ISCC /DAppVersion=0.1.0 /DExeSource=..\target\dist\prime-files.exe /DIndexerSource=..\target\dist\prime-files-indexer.exe installer\prime-files.iss
;
; Installs for the current user only (no administrator to install), the way
; per-user app installers do; only the dependencies that need it ask for
; elevation, through Windows' own prompt.
;
; What the program needs beyond Windows itself, found by reading its imports:
; - vcruntime140.dll, the Visual C++ runtime. Downloaded from Microsoft and
;   installed when the machine lacks it.
; - mfplat.dll / mfreadwrite.dll, Media Foundation. Windows "N" editions ship
;   without it, and without it the program does not start at all: the Media
;   Feature Pack is added through DISM there.
; - 7-Zip, optional: the preview lists .rar/.7z/.iso through 7z.exe. Offered
;   as a task when it is not installed, downloaded from 7-zip.org.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef ExeSource
  #define ExeSource "..\target\dist\prime-files.exe"
#endif
#ifndef IndexerSource
  #define IndexerSource "..\target\dist\prime-files-indexer.exe"
#endif

#define AppName "Prime Files"
#define AppExe "PrimeFiles.exe"
#define SevenZipUrl "https://www.7-zip.org/a/7z2409-x64.exe"
#define VcRedistUrl "https://aka.ms/vs/17/release/vc_redist.x64.exe"

[Setup]
AppId={{6B1E4D2A-7C3F-4E8B-9A51-2F0D8C6E4B17}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=Prime Files
AppPublisherURL=https://github.com/jaydumisuni/Prime-Files
AppSupportURL=https://github.com/jaydumisuni/Prime-Files/issues
AppUpdatesURL=https://github.com/jaydumisuni/Prime-Files/releases
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 1903: the program links the system ICU (icuuc.dll), which
; arrived there.
MinVersion=10.0.18362
OutputDir=..\dist
OutputBaseFilename=PrimeFiles-Setup-{#AppVersion}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
LicenseFile=..\LICENSE
SetupIconFile=..\assets\icon\prime-files.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "ptbr"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"

[CustomMessages]
ptbr.SevenZipTask=Instalar o 7-Zip (para ver .rar, .7z e .iso no visualizador)
en.SevenZipTask=Install 7-Zip (to see .rar, .7z and .iso files in the preview)
es.SevenZipTask=Instalar 7-Zip (para ver archivos .rar, .7z e .iso en la vista previa)
ptbr.Extras=Extras:
en.Extras=Extras:
es.Extras=Extras:
ptbr.InstallingVc=Instalando o Visual C++ Runtime da Microsoft...
en.InstallingVc=Installing Microsoft's Visual C++ Runtime...
es.InstallingVc=Instalando Visual C++ Runtime de Microsoft...
ptbr.InstallingSevenZip=Instalando o 7-Zip...
en.InstallingSevenZip=Installing 7-Zip...
es.InstallingSevenZip=Instalando 7-Zip...
ptbr.InstallingMedia=Ativando o Media Feature Pack do Windows (pode demorar)...
en.InstallingMedia=Turning on Windows' Media Feature Pack (this can take a while)...
es.InstallingMedia=Activando el Media Feature Pack de Windows (puede tardar)...
ptbr.DownloadFailed=Não foi possível baixar %1.%n%n%2%n%nVerifique a internet e tente de novo.
en.DownloadFailed=Could not download %1.%n%n%2%n%nCheck the connection and try again.
es.DownloadFailed=No se pudo descargar %1.%n%n%2%n%nVerifique la conexión e inténtelo de nuevo.
ptbr.MediaRestart=O Media Feature Pack foi ativado. Reinicie o Windows antes de abrir o Prime Files.
en.MediaRestart=The Media Feature Pack was turned on. Restart Windows before opening Prime Files.
es.MediaRestart=Se activó el Media Feature Pack. Reinicie Windows antes de abrir Prime Files.
ptbr.LanguageInitFailed=Não foi possível salvar o idioma escolhido. Você pode trocá-lo depois em Configurações › Geral.
en.LanguageInitFailed=Could not save the chosen language. You can change it later in Settings › General.
es.LanguageInitFailed=No se pudo guardar el idioma elegido. Puede cambiarlo después en Configuración › General.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
; Never in a silent run: the app's own updates are silent, and with the task
; on by default every update downloaded 7-Zip and asked for elevation to
; install it again for whoever had declined it (issue #62).
Name: "sevenzip"; Description: "{cm:SevenZipTask}"; GroupDescription: "{cm:Extras}"; Check: SevenZipMissing and not WizardSilent

[Files]
Source: "{#ExeSource}"; DestDir: "{app}"; DestName: "{#AppExe}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
; Instant indexing's service. Shipped here, installed only when the person
; turns it on in Settings (it copies itself to Program Files then).
Source: "{#IndexerSource}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
; `shellexec` so Windows asks for elevation: these install machine-wide.
Filename: "{tmp}\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "{cm:InstallingVc}"; Flags: shellexec waituntilterminated; Check: VcRedistDownloaded
Filename: "{tmp}\7zip-setup.exe"; Parameters: "/S"; StatusMsg: "{cm:InstallingSevenZip}"; Flags: shellexec waituntilterminated; Check: SevenZipDownloaded
Filename: "{sys}\Dism.exe"; Parameters: "/Online /Add-Capability /CapabilityName:Media.MediaFeaturePack~~~~0.0.1.0 /NoRestart"; StatusMsg: "{cm:InstallingMedia}"; Verb: "runas"; Flags: shellexec waituntilterminated runhidden; Check: MediaFoundationMissing; AfterInstall: TellMediaRestart
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent; Check: not MediaFoundationMissing and not MediaRestartNeeded
; An update started from the app's "Atualizar agora" runs silently with
; /RELAUNCH=1: the app closed itself for it, so it is opened again.
Filename: "{app}\{#AppExe}"; Flags: nowait; Check: Relaunch

[UninstallRun]
; The service is machine-wide: removing it asks for elevation, and only when
; it was installed.
Filename: "{app}\prime-files-indexer.exe"; Parameters: "--uninstall"; Verb: "runas"; Flags: shellexec waituntilterminated runhidden; Check: IndexerInstalled; RunOnceId: "RemoveIndexer"

[Code]
var
  DownloadPage: TDownloadWizardPage;
  VcDownloaded: Boolean;
  SevenDownloaded: Boolean;
  MediaPackAdded: Boolean;

// The Visual C++ 2015-2022 runtime registers itself here when installed.
function VcRedistMissing: Boolean;
var
  Installed: Cardinal;
begin
  Result := not (RegQueryDWordValue(HKLM64, 'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64', 'Installed', Installed) and (Installed = 1));
end;

// The program finds 7z.exe where its installer puts it, 64- or 32-bit, or
// wherever 7-Zip's own registry key says it went.
function SevenZipMissing: Boolean;
var
  Folder: String;
begin
  Result := not FileExists(ExpandConstant('{commonpf64}\7-Zip\7z.exe'))
    and not FileExists(ExpandConstant('{commonpf32}\7-Zip\7z.exe'))
    and not (RegQueryStringValue(HKLM64, 'SOFTWARE\7-Zip', 'Path', Folder) and FileExists(AddBackslash(Folder) + '7z.exe'))
    and not (RegQueryStringValue(HKCU, 'SOFTWARE\7-Zip', 'Path', Folder) and FileExists(AddBackslash(Folder) + '7z.exe'));
end;

function MediaFoundationMissing: Boolean;
begin
  Result := not FileExists(ExpandConstant('{sys}\mfplat.dll'));
end;

// Any user may read whether a service exists.
function IndexerInstalled: Boolean;
begin
  Result := RegKeyExists(HKLM, 'SYSTEM\CurrentControlSet\Services\PrimeFilesIndexer');
end;

function Relaunch: Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:RELAUNCH|0}') = '1');
end;

function InstallerLanguage(Param: String): String;
begin
  if ActiveLanguage = 'ptbr' then
    Result := 'pt-BR'
  else if ActiveLanguage = 'es' then
    Result := 'es'
  else
    Result := 'en';
end;

function VcRedistDownloaded: Boolean;
begin
  Result := VcDownloaded;
end;

function SevenZipDownloaded: Boolean;
begin
  Result := SevenDownloaded;
end;

function MediaRestartNeeded: Boolean;
begin
  Result := MediaPackAdded;
end;

procedure TellMediaRestart;
begin
  MediaPackAdded := True;
  if not WizardSilent then
    MsgBox(CustomMessage('MediaRestart'), mbInformation, MB_OK);
end;

procedure ApplyInstallerLanguage;
var
  Lang: String;
  RunOnceCmd: String;
  ResultCode: Integer;
begin
  if WizardSilent then
    Exit;
  Lang := InstallerLanguage('');
  if MediaFoundationMissing or MediaRestartNeeded then
  begin
    RunOnceCmd := 'add "HKCU\Software\Microsoft\Windows\CurrentVersion\RunOnce" /v "Prime Files Language" /t REG_SZ /d "\"' + ExpandConstant('{app}\{#AppExe}') + '\" init-language ' + Lang + '" /f';
    if (not ExecAsOriginalUser(ExpandConstant('{sys}\reg.exe'), RunOnceCmd, '', SW_HIDE, ewWaitUntilTerminated, ResultCode)) or (ResultCode <> 0) then
      SuppressibleMsgBox(CustomMessage('LanguageInitFailed'), mbInformation, MB_OK, IDOK);
    Exit;
  end;
  if (not ExecAsOriginalUser(ExpandConstant('{app}\{#AppExe}'), 'init-language ' + Lang, '', SW_HIDE, ewWaitUntilTerminated, ResultCode)) or (ResultCode <> 0) then
    SuppressibleMsgBox(CustomMessage('LanguageInitFailed'), mbInformation, MB_OK, IDOK);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    ApplyInstallerLanguage;
end;

procedure InitializeWizard;
begin
  DownloadPage := CreateDownloadPage(SetupMessage(msgWizardPreparing), SetupMessage(msgPreparingDesc), nil);
end;

// Downloads what is missing once the person has confirmed, before any file
// is copied, so a failed download leaves nothing half installed.
function NextButtonClick(CurPageID: Integer): Boolean;
var
  Wanted: Boolean;
begin
  Result := True;
  if CurPageID <> wpReady then
    Exit;

  VcDownloaded := False;
  SevenDownloaded := False;
  Wanted := False;
  DownloadPage.Clear;
  if VcRedistMissing then
  begin
    DownloadPage.Add('{#VcRedistUrl}', 'vc_redist.x64.exe', '');
    Wanted := True;
  end;
  if WizardIsTaskSelected('sevenzip') then
  begin
    DownloadPage.Add('{#SevenZipUrl}', '7zip-setup.exe', '');
    Wanted := True;
  end;
  if not Wanted then
    Exit;

  DownloadPage.Show;
  try
    try
      DownloadPage.Download;
      VcDownloaded := VcRedistMissing;
      SevenDownloaded := WizardIsTaskSelected('sevenzip');
    except
      if DownloadPage.AbortedByUser then
        Log('Download aborted by the user.')
      else
        SuppressibleMsgBox(FmtMessage(CustomMessage('DownloadFailed'), ['Visual C++ Runtime / 7-Zip', GetExceptionMessage]), mbCriticalError, MB_OK, IDOK);
      Result := False;
    end;
  finally
    DownloadPage.Hide;
  end;
end;

// Gives folders back to Explorer if Prime Files had been made the default
// file manager (Settings > Explorer), the same entries its "No" removes, so
// nothing is left pointing at a program that is gone.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Value: String;
  NewWindow: String;
  ResultCode: Integer;
begin
  if CurUninstallStep <> usUninstall then
    Exit;
  // Listary's choice lives in its own JSON, which the program edits (and
  // restarts Listary for); the files are still here at this step.
  if not Exec(ExpandConstant('{app}\{#AppExe}'), 'forget-listary', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) then
    Log('Could not run forget-listary.')
  else if ResultCode <> 0 then
    Log(Format('forget-listary ended with %d.', [ResultCode]));
  RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Prime Files');
  RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\RunOnce', 'Prime Files Language');
  // The resident watch (issue #60) holds the program open: it ends first.
  RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Prime Files Watch');
  Exec(ExpandConstant('{app}\{#AppExe}'), '--stop-watching', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Directory\shell\prime-files');
  RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Drive\shell\prime-files');
  if RegQueryStringValue(HKCU, 'Software\Classes\Directory\shell', '', Value) and (Value = 'prime-files') then
    RegDeleteValue(HKCU, 'Software\Classes\Directory\shell', '');
  if RegQueryStringValue(HKCU, 'Software\Classes\Drive\shell', '', Value) and (Value = 'prime-files') then
    RegDeleteValue(HKCU, 'Software\Classes\Drive\shell', '');
  // The same entries under the name versions up to 0.3.9 gave them.
  RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Directory\shell\nohrs');
  RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Drive\shell\nohrs');
  if RegQueryStringValue(HKCU, 'Software\Classes\Directory\shell', '', Value) and (Value = 'nohrs') then
    RegDeleteValue(HKCU, 'Software\Classes\Directory\shell', '');
  if RegQueryStringValue(HKCU, 'Software\Classes\Drive\shell', '', Value) and (Value = 'nohrs') then
    RegDeleteValue(HKCU, 'Software\Classes\Drive\shell', '');
  NewWindow := 'Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow';
  if RegQueryStringValue(HKCU, NewWindow + '\command', '', Value) and (Pos(Lowercase('{#AppExe}'), Lowercase(Value)) > 0) then
    RegDeleteKeyIncludingSubkeys(HKCU, NewWindow);
end;
