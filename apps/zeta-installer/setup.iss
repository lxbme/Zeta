; The Slint process keeps the user's token. Only this embedded package elevates.
[Setup]
AppId=Zeta.Windows
AppName=Zeta 输入法
AppVersion={#Version}
AppPublisher=Zeta
VersionInfoVersion={#Version}.0
SetupArchitecture=x64
ArchitecturesAllowed=x64os
PrivilegesRequired=admin
DefaultDirName={autopf}\Zeta
DisableProgramGroupPage=yes
DisableDirPage=yes
UsePreviousAppDir=no
SetupIconFile=..\..\brand\launcher\desktop\dark\zeta-dark.ico
UninstallDisplayIcon={app}\zeta-host.exe
OutputBaseFilename=Zeta-Deploy
Compression=lzma2/fast
SolidCompression=yes
CloseApplications=no
RestartApplications=no
SetupMutex=Global\Zeta.Windows.Deploy

[Languages]
Name: "zhcn"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[Dirs]
Name: "{app}"; Flags: uninsalwaysuninstall
Name: "{app}\tsf"; Flags: uninsalwaysuninstall

[Files]
Source: "{#Stage}\zeta-host.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\*.exe"; Excludes: "zeta-host.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\*.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "ui\assets\Inter-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\rime-data\*"; DestDir: "{app}\rime-data"; Flags: recursesubdirs ignoreversion
; Editors can retain a mapped TSF DLL after Win+Space. A changed DLL gets
; a new path and identical bytes need no replacement on repair.
Source: "{#Stage}\tsf\zeta_tsf.dll"; DestDir: "{app}\tsf\{#TsfId}"; Flags: regserver ignoreversion uninsrestartdelete; Check: NeedTsf

[Registry]
Root: HKLM; Subkey: "Software\Zeta"; ValueType: string; ValueName: "InstallDir"; ValueData: "{app}"; Flags: uninsdeletevalue uninsdeletekeyifempty

[Icons]
Name: "{commonprograms}\Zeta 控制中心"; Filename: "{app}\zeta-host.exe"; Parameters: "--control"; WorkingDir: "{app}"

[Code]
const
  ProgressMessage = $8000 + 273;
var
  Listener, LastProgress: Integer;

function PostThreadMessage(ThreadID, Msg: Cardinal; wParam, lParam: NativeInt): Boolean;
  external 'PostThreadMessageW@user32.dll stdcall setuponly';

procedure Notify(Stage, Progress: Integer);
begin
  if Listener <> 0 then
    PostThreadMessage(Listener, ProgressMessage, Stage, Progress);
end;

function NeedTsf: Boolean;
var
  Target, Registered: String;
begin
  Target := ExpandConstant('{app}\tsf\{#TsfId}\zeta_tsf.dll');
  Result := True;
  if FileExists(Target) and RegKeyExists(HKLM,
    'Software\Microsoft\CTF\TIP\{C7467881-C6B9-4A50-93A0-A6EE038782EB}\LanguageProfile\0x00000804\{93E89F6D-3E93-4F10-9A3A-128AB3F1592F}')
    and RegQueryStringValue(HKLM,
    'Software\Classes\CLSID\{C7467881-C6B9-4A50-93A0-A6EE038782EB}\InprocServer32',
    '', Registered) and (CompareText(Registered, Target) = 0) then
    Result := CompareText(GetSHA256OfFile(Target), '{#TsfId}') <> 0;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
  Owner: String;
begin
  Result := '安装位置不可用，请选择本机磁盘上的新文件夹。';
  Listener := StrToIntDef(ExpandConstant('{param:ZetaThread|0}'), 0);
  Owner := ExpandConstant('{param:ZetaOwner}');
  Notify(1, 5);
  ExtractTemporaryFile('zeta-host.exe');
  if Exec(ExpandConstant('{tmp}\zeta-host.exe'),
      '--prepare "' + ExpandConstant('{app}') + '" "' + Owner + '"',
      ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0) then
    Result := ''
  else begin
    Log(Format('Zeta preflight failed (%d)', [Code]));
    Notify(4, Code);
  end;
end;

procedure CurInstallProgressChanged(CurProgress, MaxProgress: Integer);
var
  P: Integer;
begin
  if MaxProgress > 0 then begin
    P := 6 + Round(69.0 * CurProgress / MaxProgress);
    if P > LastProgress then begin
      LastProgress := P;
      Notify(2, P);
    end;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Code: Integer;
begin
  if (CurUninstallStep = usUninstall) and FileExists(ExpandConstant('{app}\zeta-host.exe')) then
    if not Exec(ExpandConstant('{app}\zeta-host.exe'), '--uninstall',
        ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
      RaiseException('请退出 Zeta 控制中心后再卸载。');
end;
