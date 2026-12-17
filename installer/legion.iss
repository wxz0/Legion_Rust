#ifndef ProductVersion
  #error ProductVersion must be passed with /DProductVersion
#endif
[Setup]
AppId={{9a594707-a53b-4cf9-8f8d-e76e5d018ccc}
AppName=Legion Rust
AppVersion={#ProductVersion}
AppPublisher=Legion Rust
DefaultDirName={code:DefaultInstallDirectory}
DefaultGroupName=Legion Rust
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
DisableDirPage=auto
DisableProgramGroupPage=yes
UsePreviousAppDir=yes
UninstallDisplayIcon={app}\LegionUI.exe
OutputBaseFilename=Legion-Setup
CloseApplications=yes
RestartApplications=no
CloseApplicationsFilter=LegionUI.exe,LegionAgent.exe,LegionCLI.exe
Compression=lzma2
SolidCompression=yes
SetupMutex=LegionRust.Setup
SetupLogging=yes
ShowLanguageDialog=no
#if FileExists(RepoRoot + "\LICENSE")
LicenseFile={#RepoRoot}\LICENSE
#endif

[Languages]
Name: "chinesesimplified"; MessagesFile: "languages\ChineseSimplified.isl"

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

[Registry]
Root: HKLM64; Subkey: "SOFTWARE\LegionRust\Installation"; ValueType: string; ValueName: "Path"; ValueData: "{app}"; Flags: uninsdeletevalue uninsdeletekeyifempty

[UninstallDelete]
Type: dirifempty; Name: "{app}"

[Code]
const
  LenovoStartupRecoveryPending = 12;
  InstallDirectoryCreated = 13;
var
  StagedCLI: String;
  CreatedDirectory: String;
  ExistingTask: Boolean;
  LogonEnabled: Boolean;
  TaskPaused: Boolean;
  Installed: Boolean;
  CleanUser: Boolean;
  LenovoStartupChoice: Integer;

function DefaultInstallDirectory(Param: String): String;
begin
  if not RegQueryStringValue(HKLM64, 'SOFTWARE\LegionRust\Installation', 'Path', Result) then
    Result := ExpandConstant('{commonpf64}\LegionRust');
end;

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
    MsgBox('Legion Rust 无法验证当前 Windows 账户或受保护的安装目录。' + #13#10 +
           '详情请查看安装日志：' + ExpandConstant('{log}'), mbError, MB_OK);
end;

function InstallPathError(): String;
begin
  Result := '首次安装请选择独立、空白且受保护的本地安装目录，父目录必须已存在。' + #13#10 +
    '升级时需使用原安装位置。详情请查看安装日志：' + ExpandConstant('{log}');
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  Code: Integer;
begin
  Result := True;
  if CurPageID = wpSelectDir then begin
    Result := RunHelper(StagedCLI, 'check-path ' + AddQuotes(WizardDirValue), Code) and (Code = 0);
    if not Result then
      MsgBox(InstallPathError(), mbError, MB_OK);
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  if not RunHelper(StagedCLI, 'check-path ' + AddQuotes(WizardDirValue), Code) or (Code <> 0) then begin
    Result := InstallPathError();
    Exit;
  end;
  if not TaskPaused then begin
    if not RunHelper(StagedCLI, 'pause-task', Code) or ((Code <> 0) and (Code <> 10) and (Code <> 11)) then begin
      Result := '无法准备 Legion Rust 启动任务。';
      Exit;
    end;
    ExistingTask := (Code = 10) or (Code = 11);
    LogonEnabled := Code = 11;
    TaskPaused := ExistingTask;
  end;
  if not RunHelper(StagedCLI, 'stop-agent', Code) or (Code <> 0) then begin
    Result := 'LegionAgent 仍在运行。请从系统托盘退出，或使用 LegionCLI shutdown 命令关闭后重试。';
    Exit;
  end;
  if not RunHelper(StagedCLI, 'prepare-storage', Code) or (Code <> 0) then begin
    Result := '无法准备 Legion Rust 受保护的数据存储目录。';
    Exit;
  end;
  if not RunHelper(StagedCLI, 'prepare-path ' + AddQuotes(WizardDirValue), Code) or
     ((Code <> 0) and (Code <> InstallDirectoryCreated)) then begin
    Result := InstallPathError();
    Exit;
  end;
  if Code = InstallDirectoryCreated then
    CreatedDirectory := WizardDirValue;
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
    RaiseException('无法注册 Legion Rust 按需启动任务。');
  Installed := True;
  if not WizardSilent then begin
    if not RunHelper(ExpandConstant('{app}\LegionCLI.exe'), 'launch', Code) or (Code <> 0) then
      MsgBox('Legion Rust 已安装完成。请通过开始菜单中的快捷方式启动应用。', mbInformation, MB_OK);
  end;
end;

procedure DeinitializeSetup();
var
  Code: Integer;
begin
  if TaskPaused and not Installed then
    RunHelper(StagedCLI, 'resume-task', Code);
  if not Installed and (CreatedDirectory <> '') then
    RemoveDir(CreatedDirectory);
end;

function InitializeUninstall(): Boolean;
var
  Code: Integer;
  DataChoice: Integer;
  Helper: String;
begin
  Helper := ExpandConstant('{app}\LegionCLI.exe');
  Result := False;
  if not RunHelper(Helper, 'check-uninstall', Code) or
     ((Code <> 0) and (Code <> LenovoStartupRecoveryPending)) then begin
    MsgBox('无法验证联想开机自启设置。请使用原安装账户卸载，详情请查看卸载日志。', mbError, MB_OK);
    Exit;
  end;
  if Code = LenovoStartupRecoveryPending then begin
    if UninstallSilent then begin
      Log('Lenovo startup recovery is pending. Run the interactive uninstaller to choose a recovery action.');
      Exit;
    end;
    LenovoStartupChoice := TaskDialogMsgBox('联想开机自启设置',
      'Legion Rust 保存了联想启动项的恢复记录。请选择卸载时如何处理这些设置。',
      mbConfirmation, MB_YESNOCANCEL, ['恢复原始状态并卸载（推荐）',
       '保持当前状态并卸载' + #10 + '保留恢复记录，重新安装后仍可恢复。',
       '取消卸载'], 0);
    if (LenovoStartupChoice <> IDYES) and (LenovoStartupChoice <> IDNO) then
      Exit;
  end;
  if not UninstallSilent then begin
    DataChoice := TaskDialogMsgBox('个人配置',
      '请选择是否保留当前用户的 Legion Rust 设置、游戏配置和插件。',
      mbConfirmation, MB_YESNOCANCEL, ['保留个人配置（推荐）', '删除个人配置', '取消卸载'], 0);
    if (DataChoice <> IDYES) and (DataChoice <> IDNO) then
      Exit;
    CleanUser := DataChoice = IDNO;
  end;
  if not RunHelper(Helper, 'pause-task', Code) or ((Code <> 0) and (Code <> 10) and (Code <> 11)) then begin
    MsgBox('无法禁用 Legion Rust 启动任务。', mbError, MB_OK);
    Exit;
  end;
  TaskPaused := (Code = 10) or (Code = 11);
  if not RunHelper(Helper, 'stop-agent', Code) or (Code <> 0) then begin
    RunHelper(Helper, 'resume-task', Code);
    MsgBox('LegionAgent 仍在运行。请从系统托盘退出后重试。', mbError, MB_OK);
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
      RaiseException('无法恢复全部联想开机自启设置。请重新运行卸载程序，重试恢复或选择保持当前状态。');
  end;
  if not RunHelper(ExpandConstant('{app}\LegionCLI.exe'), 'check-uninstall', Code) or
     ((Code <> 0) and ((Code <> LenovoStartupRecoveryPending) or (LenovoStartupChoice <> IDNO))) then
    RaiseException('无法验证联想启动项恢复结果。请重新运行卸载程序并选择处理方式。');
  Operation := 'clean-user keep';
  if CleanUser then
    Operation := 'clean-user delete';
  if not RunHelper(ExpandConstant('{app}\LegionCLI.exe'), Operation, Code) or (Code <> 0) then
    RaiseException('无法按所选方式清理 Legion Rust 用户数据。');
  if not RunHelper(ExpandConstant('{app}\LegionCLI.exe'), 'remove-task', Code) or (Code <> 0) then
    RaiseException('无法移除 Legion Rust 启动任务。');
  TaskPaused := False;
end;

procedure DeinitializeUninstall();
var
  Code: Integer;
begin
  if TaskPaused then
    RunHelper(ExpandConstant('{app}\LegionCLI.exe'), 'resume-task', Code);
end;
