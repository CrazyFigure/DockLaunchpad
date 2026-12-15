Unicode true
RequestExecutionLevel user
!include "MUI2.nsh"
!include "WinMessages.nsh"

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\DockLaunchpad"
!define RECOVERY_FILE "$LOCALAPPDATA\DockLaunchpad\taskbar_recovery.json"

Name "DockLaunchpad"
OutFile "${SETUP_EXE}"
InstallDir "$LOCALAPPDATA\Programs\DockLaunchpad"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
SetCompressor /SOLID lzma
VIProductVersion "${PE_VERSION}"
VIAddVersionKey /LANG=2052 "ProductName" "DockLaunchpad"
VIAddVersionKey /LANG=2052 "FileDescription" "DockLaunchpad 安装程序"
VIAddVersionKey /LANG=2052 "CompanyName" "CrazyFigure"
VIAddVersionKey /LANG=2052 "FileVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=2052 "ProductVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=2052 "LegalCopyright" "Copyright (C) CrazyFigure"

!define MUI_ICON "${APP_ICON}"
!define MUI_WELCOMEPAGE_TITLE "安装 DockLaunchpad"
!define MUI_WELCOMEPAGE_TEXT "将 DockLaunchpad 安装到当前用户账户，并在开始菜单中添加程序和恢复 Windows 任务栏的入口。"
!define MUI_FINISHPAGE_RUN "$INSTDIR\DockLaunchpad.exe"
!define MUI_FINISHPAGE_RUN_TEXT "打开 DockLaunchpad"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

; 等待窗口所属进程退出，确保主程序已完成退出清理且守护进程释放 EXE。
!macro WaitForProcess ready close
    StrCmp $0 0 ${ready}
    System::Call 'user32::GetWindowThreadProcessId(p r0, *i .r1)i'
    ; SYNCHRONIZE 仅取得等待权限，不终止用户进程。
    System::Call 'kernel32::OpenProcess(i 0x00100000, i 0, i r1)p.r2'
    StrCmp $2 0 blocked
    !if ${close} == 1
        ; 让应用先撤销顶部栏、恢复 Windows 任务栏并保存配置。
        System::Call 'user32::PostMessageW(p r0, i ${WM_CLOSE}, p 0, p 0)i'
    !endif
    System::Call 'kernel32::WaitForSingleObject(p r2, i 10000)i.r3'
    System::Call 'kernel32::CloseHandle(p r2)i'
    StrCmp $3 0 ${ready} blocked
!macroend

!macro RequireClosed
retry:
    StrCpy $4 0
    IfFileExists "${RECOVERY_FILE}" 0 find_main
    StrCpy $4 1
find_main:
    FindWindow $0 "DockLaunchpadMain"
    !insertmacro WaitForProcess wait_guard 1
wait_guard:
    FindWindow $0 "DockLaunchpadGuard"
    !insertmacro WaitForProcess check_recovery 0
check_recovery:
    ; 异常退出可能遗留恢复记录，复用已有命令恢复任务栏后再替换程序。
    IfFileExists "${RECOVERY_FILE}" 0 check_taskbar
    IfFileExists "$INSTDIR\DockLaunchpad.exe" 0 blocked
    ExecWait '"$INSTDIR\DockLaunchpad.exe" --restore-taskbar' $0
    StrCmp $0 0 0 blocked
    IfFileExists "${RECOVERY_FILE}" blocked
check_taskbar:
    ; 只有程序接管过任务栏时，才要求安装前确认主任务栏已恢复。
    StrCmp $4 0 ready
    FindWindow $0 "Shell_TrayWnd"
    System::Call 'user32::IsWindowVisible(p r0)i.r1'
    StrCmp $1 0 blocked ready
blocked:
    IfSilent failed
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "请从系统托盘退出 DockLaunchpad，并确认 Windows 任务栏已恢复，再点击「重试」。" IDRETRY retry
failed:
    SetErrorLevel 2
    Abort
ready:
!macroend

Section "DockLaunchpad"
    SetShellVarContext current
    !insertmacro RequireClosed
    SetOutPath "$INSTDIR"
    ClearErrors
    File /oname=DockLaunchpad.exe "${APP_EXE}"
    IfErrors 0 application_written
    SetErrorLevel 3
    Abort "无法写入 DockLaunchpad.exe。请关闭 DockLaunchpad 后重试。"
application_written:
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    CreateDirectory "$SMPROGRAMS\DockLaunchpad"
    CreateShortCut "$SMPROGRAMS\DockLaunchpad\DockLaunchpad.lnk" "$INSTDIR\DockLaunchpad.exe"
    CreateShortCut "$SMPROGRAMS\DockLaunchpad\恢复 Windows 任务栏.lnk" "$INSTDIR\DockLaunchpad.exe" "--restore-taskbar"

    ; 已安装或运行过的用户沿用启动选择。全新安装默认随 Windows 登录启动。
    ReadRegStr $0 HKCU "${UNINSTALL_KEY}" "InstallLocation"
    StrCmp $0 "" 0 refresh_startup
    IfFileExists "$LOCALAPPDATA\DockLaunchpad\config.json" refresh_startup
    IfFileExists "$LOCALAPPDATA\DockLaunchpad\config.json.bak" refresh_startup
    IfFileExists "$SMSTARTUP\DockLaunchpad.lnk" refresh_startup
    CreateShortCut "$SMSTARTUP\DockLaunchpad.lnk" "$INSTDIR\DockLaunchpad.exe" "--background"
    Goto register
refresh_startup:
    ExecWait '"$INSTDIR\DockLaunchpad.exe" --installer-refresh-startup' $0
    StrCmp $0 0 register
    DetailPrint "已有开机启动项未能更新，可在 DockLaunchpad 设置中重新启用。"

register:
    ; 仅注册当前 Windows 用户的卸载入口。
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "DockLaunchpad"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${APP_VERSION}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "CrazyFigure"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\DockLaunchpad.exe"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
    WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '$\"$INSTDIR\Uninstall.exe$\" /S'
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
    SetShellVarContext current
    !insertmacro RequireClosed
    IfFileExists "$INSTDIR\DockLaunchpad.exe" 0 cleanup
    ExecWait '"$INSTDIR\DockLaunchpad.exe" --installer-remove-startup' $0
    StrCmp $0 0 cleanup
    DetailPrint "开机启动项未能清理。"

cleanup:
    ; 保留用户的配置和安装路径中的其他文件。
    Delete "$SMPROGRAMS\DockLaunchpad\DockLaunchpad.lnk"
    Delete "$SMPROGRAMS\DockLaunchpad\恢复 Windows 任务栏.lnk"
    RMDir "$SMPROGRAMS\DockLaunchpad"
    Delete "$INSTDIR\DockLaunchpad.exe"
    Delete "$INSTDIR\Uninstall.exe"
    DeleteRegKey HKCU "${UNINSTALL_KEY}"
    RMDir "$INSTDIR"
SectionEnd
