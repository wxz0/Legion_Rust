#ifndef ProductVersion
  #error ProductVersion must be passed with /DProductVersion
#endif
[Setup]
AppId={{9a594707-a53b-4cf9-8f8d-e76e5d018ccc}
AppName=Legion Rust
AppVersion={#ProductVersion}
AppPublisher=Legion Rust
DefaultDirName={commonpf64}\LegionRust
DefaultGroupName=Legion Rust
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
DisableDirPage=yes
DisableProgramGroupPage=yes
UsePreviousAppDir=no
UninstallDisplayIcon={app}\LegionUI.exe
OutputBaseFilename=Legion-Setup
CloseApplications=yes
RestartApplications=no
CloseApplicationsFilter=LegionUI.exe,LegionAgent.exe,LegionCLI.exe
Compression=lzma2
SolidCompression=yes
SetupMutex=LegionRust.Setup
SetupLogging=yes
#if FileExists(RepoRoot + "\LICENSE")
LicenseFile={#RepoRoot}\LICENSE
#endif

[Files]
Source: "{#BinDir}\LegionCLI.exe"; Flags: dontcopy noencryption
Source: "{#BinDir}\LegionUI.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\LegionAgent.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\LegionCLI.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\THIRD-PARTY-NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#NoticesDir}\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs
#if FileExists(RepoRoot + "\LICENSE")
Source: "{#RepoRoot}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
#endif

[Icons]
Name: "{group}\Legion Rust"; Filename: "{app}\LegionUI.exe"; WorkingDir: "{app}"

[Code]
const
  LenovoStartupRecoveryPending = 12;
var
  StagedCLI: String;
  ExistingTask: Boolean;
  LogonEnabled: Boolean;
  TaskPaused: Boolean;
  Installed: Boolean;
  CleanUser: Boolean;
  LenovoStartupChoice: Integer;

function RunHelper(FileName, Parameters: String; var ExitCode: Integer): Boolean;
begin
  ExitCode := -1;
  Result := ExecAndLogOutput(FileName, 'installer ' + Parameters, ExpandConstant('{sys}'),
                             SW_HIDE, ewWaitUntilTerminated, ExitCode, nil);
  if Result then
    Log(Format('Installer helper "%s" returned exit code %d.', [Parameters, ExitCode]))
  else
    Log(Format('Could not start installer helper "%s": %s', [Parameters, SysErrorMessage(ExitCode)]));
end;

function InitializeSetup(): Boolean;
var
  Code: Integer;
begin
  ExtractTemporaryFile('LegionCLI.exe');
  StagedCLI := ExpandConstant('{tmp}\LegionCLI.exe');
  Result := RunHelper(StagedCLI, 'check', Code) and (Code = 0);
  if not Result then
    MsgBox('Legion Rust could not verify the Windows account or the protected installation directory.' + #13#10 +
           'See the Setup log for details: ' + ExpandConstant('{log}'), mbError, MB_OK);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  if CompareText(WizardDirValue, ExpandConstant('{commonpf64}\LegionRust')) <> 0 then begin
    Result := 'Install Legion Rust to its fixed directory under Program Files.';
    Exit;
  end;
  if not TaskPaused then begin
    if not RunHelper(StagedCLI, 'pause-task', Code) or ((Code <> 0) and (Code <> 10) and (Code <> 11)) then begin
      Result := 'Could not prepare the Legion Rust startup task.';
      Exit;
    end;
    ExistingTask := (Code = 10) or (Code = 11);
    LogonEnabled := Code = 11;
    TaskPaused := ExistingTask;
  end;
  if not RunHelper(StagedCLI, 'stop-agent', Code) or (Code <> 0) then begin
    Result := 'LegionAgent is still running. Close it from the tray or use LegionCLI shutdown, then retry.';
    Exit;
  end;
  if not RunHelper(StagedCLI, 'prepare-storage', Code) or (Code <> 0) then
    Result := 'Could not prepare the protected Legion Rust storage directory.';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
  Trigger: String;
begin
  if CurStep <> ssPostInstall then
    Exit;
  Trigger := 'configure-task off';
  if LogonEnabled then
    Trigger := 'configure-task on';
  if not RunHelper(ExpandConstant('{app}\LegionCLI.exe'), Trigger, Code) or (Code <> 0) then
    RaiseException('The Legion Rust on-demand startup task could not be registered.');
  Installed := True;
  if not WizardSilent then begin
    if not RunHelper(ExpandConstant('{app}\LegionCLI.exe'), 'launch', Code) or (Code <> 0) then
      MsgBox('Legion Rust was installed. Open the Start menu shortcut to launch it.', mbInformation, MB_OK);
  end;
end;

procedure DeinitializeSetup();
var
  Code: Integer;
begin
  if TaskPaused and not Installed then
    RunHelper(StagedCLI, 'resume-task', Code);
end;

function InitializeUninstall(): Boolean;
var
  Code: Integer;
  Helper: String;
begin
  Helper := ExpandConstant('{app}\LegionCLI.exe');
  Result := False;
  if not RunHelper(Helper, 'check-uninstall', Code) or
     ((Code <> 0) and (Code <> LenovoStartupRecoveryPending)) then begin
    MsgBox('Could not verify Lenovo startup settings. Uninstall from the original desktop account. See the uninstall log for details.', mbError, MB_OK);
    Exit;
  end;
  if Code = LenovoStartupRecoveryPending then begin
    if UninstallSilent then begin
      Log('Lenovo startup recovery is pending. Run the interactive uninstaller to choose a recovery action.');
      Exit;
    end;
    LenovoStartupChoice := MsgBox('Legion Rust has saved recovery records for Lenovo startup items.' + #13#10 + #13#10 +
      'Yes: Restore their original startup settings and uninstall (recommended).' + #13#10 +
      'No: Keep the current Lenovo startup settings and uninstall. Recovery records will be retained for a future reinstall.' + #13#10 +
      'Cancel: Cancel uninstallation.', mbConfirmation, MB_YESNOCANCEL);
    if LenovoStartupChoice = IDCANCEL then
      Exit;
  end;
  CleanUser := not UninstallSilent and
    (MsgBox('Also remove Legion Rust settings, game profiles and plugins for this user?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES);
  if not RunHelper(Helper, 'pause-task', Code) or ((Code <> 0) and (Code <> 10) and (Code <> 11)) then begin
    MsgBox('Could not disable the Legion Rust startup task.', mbError, MB_OK);
    Exit;
  end;
  TaskPaused := (Code = 10) or (Code = 11);
  if not RunHelper(Helper, 'stop-agent', Code) or (Code <> 0) then begin
    RunHelper(Helper, 'resume-task', Code);
    MsgBox('LegionAgent is still running. Close it from the tray and retry.', mbError, MB_OK);
    Exit;
  end;
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Code: Integer;
  Operation: String;
begin
  if CurUninstallStep <> usUninstall then
    Exit;
  if LenovoStartupChoice = IDYES then begin
    if not RunHelper(ExpandConstant('{app}\LegionCLI.exe'), 'restore-lenovo-startup', Code) or (Code <> 0) then
      RaiseException('Could not restore all Lenovo startup settings. Run the uninstaller again to retry or keep the current settings.');
  end;
  if not RunHelper(ExpandConstant('{app}\LegionCLI.exe'), 'check-uninstall', Code) or
     ((Code <> 0) and ((Code <> LenovoStartupRecoveryPending) or (LenovoStartupChoice <> IDNO))) then
    RaiseException('Lenovo startup recovery could not be verified. Run the uninstaller again to choose how to proceed.');
  Operation := 'clean-user keep';
  if CleanUser then
    Operation := 'clean-user delete';
  if not RunHelper(ExpandConstant('{app}\LegionCLI.exe'), Operation, Code) or (Code <> 0) then
    RaiseException('Could not clean the selected Legion Rust user data.');
  if not RunHelper(ExpandConstant('{app}\LegionCLI.exe'), 'remove-task', Code) or (Code <> 0) then
    RaiseException('Could not remove the Legion Rust startup task.');
  TaskPaused := False;
end;

procedure DeinitializeUninstall();
var
  Code: Integer;
begin
  if TaskPaused then
    RunHelper(ExpandConstant('{app}\LegionCLI.exe'), 'resume-task', Code);
end;
