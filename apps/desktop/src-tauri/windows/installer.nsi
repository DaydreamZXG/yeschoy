Unicode true
ManifestSupportedOS all
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma
SetCompressorDictSize 32

!ifndef APP_EXE
  !error "APP_EXE is required"
!endif
!ifndef OUTPUT_EXE
  !error "OUTPUT_EXE is required"
!endif
!ifndef APP_ICON
  !error "APP_ICON is required"
!endif
!ifndef APP_VERSION
  !error "APP_VERSION is required"
!endif
!ifndef WEBVIEW2_BOOTSTRAPPER
  !error "WEBVIEW2_BOOTSTRAPPER is required"
!endif

!include "MUI2.nsh"
!include "FileFunc.nsh"
; 完成页之后 .onInstSuccess 会自己打开 YesChoy，这个包没有“运行”勾选框。
!define MUI_FINISHPAGE_TEXT "YesChoy 已经装到这台电脑上，点“完成”就会打开它。"
!include "installer-hooks.nsh"

Name "YesChoy"
OutFile "${OUTPUT_EXE}"
InstallDir "$LOCALAPPDATA\Programs\YesChoy"
; Tauri 生成的安装包把它的安装位置记在 Software\yeschoy\YesChoy 的默认值里，
; 这个安装包另用一个键，两种包都装着时卸载一个不会抹掉另一个的记录。
InstallDirRegKey HKCU "Software\yeschoy\YesChoyStandalone" "InstallDir"
BrandingText "YesChoy ${APP_VERSION}"
Icon "${APP_ICON}"
UninstallIcon "${APP_ICON}"

VIProductVersion "${APP_VERSION}.0"
VIAddVersionKey /LANG=2052 "ProductName" "YesChoy"
VIAddVersionKey /LANG=2052 "CompanyName" "YesChoy contributors"
VIAddVersionKey /LANG=2052 "FileDescription" "YesChoy 安装程序"
VIAddVersionKey /LANG=2052 "FileVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=2052 "ProductVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=2052 "LegalCopyright" "Copyright (c) YesChoy contributors"

!define MUI_ABORTWARNING
!define MUI_WELCOMEFINISHPAGE_BITMAP "installer-sidebar.bmp"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_BITMAP "installer-header.bmp"
!define MUI_HEADERIMAGE_UNBITMAP "installer-header.bmp"
!define MUI_ICON "${APP_ICON}"
; installer-hooks.nsh 已经给 Tauri 的包定义过一次。
!undef MUI_UNICON
!define MUI_UNICON "${APP_ICON}"
!insertmacro MUI_PAGE_WELCOME
!define MUI_PAGE_HEADER_TEXT "装在哪里"
!define MUI_PAGE_HEADER_SUBTEXT "一般用默认位置就好。"
!define MUI_DIRECTORYPAGE_TEXT_TOP "YesChoy 会装到下面这个文件夹。一般不用改，直接点“安装”。"
!insertmacro MUI_PAGE_DIRECTORY
!define MUI_PAGE_HEADER_TEXT "正在安装"
!define MUI_PAGE_HEADER_SUBTEXT "一般十几秒就好，别关这个窗口。"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!define MUI_PAGE_HEADER_TEXT "卸载 YesChoy"
!define MUI_PAGE_HEADER_SUBTEXT "从这台电脑上删掉 YesChoy。"
!define MUI_UNCONFIRMPAGE_TEXT_TOP "如果还有应用接着野菜API，建议先在 YesChoy 里把它们放回去再卸载，原来的设置才会恢复。"
!insertmacro MUI_UNPAGE_CONFIRM
!define MUI_PAGE_HEADER_TEXT "正在卸载"
!define MUI_PAGE_HEADER_SUBTEXT "马上就好。"
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"
SetFont /LANG=${LANG_SIMPCHINESE} "Microsoft YaHei UI" 9

; Tauri v2 passes /UPDATE for updater launches. Reuse the actual 64-bit
; registration and run without an unattended welcome/directory wizard.
Function .onInit
  SetRegView 64
  ReadRegStr $R0 HKCU "Software\yeschoy\YesChoyStandalone" "InstallDir"
  StrCmp $R0 "" +2
  StrCpy $INSTDIR $R0
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/UPDATE" $R1
  IfErrors kaifan_manual_install
  SetSilent silent
kaifan_manual_install:
FunctionEnd

; 以前用过两个名字：发布过的“野菜API”，和只出过测试版的“开饭”。新文件都写好
; 之后，把这两个名字留下的程序、快捷方式和登记清掉，免得用户电脑上出现两个
; 客户端。只删我们自己放的那几个文件；目录里还有别的东西就留着（RMDir 不带
; /r，只删空目录）。卸载列表里 com.yeschoy.desktop 那一条现在是我们自己的，不删。
; 登录、密钥和接入记录不在这里，由客户端第一次启动时搬。
Function KaifanRetireOldName
  Push $R0
  ReadRegStr $R0 HKCU "Software\野菜API" "InstallDir"
  StrCmp $R0 "" 0 +2
  StrCpy $R0 "$LOCALAPPDATA\Programs\野菜API"
  Delete "$R0\野菜API.exe"
  Delete "$R0\卸载野菜API.exe"
  RMDir "$R0"
  Delete "$DESKTOP\野菜API.lnk"
  Delete "$SMPROGRAMS\野菜API\野菜API.lnk"
  Delete "$SMPROGRAMS\野菜API\卸载野菜API.lnk"
  RMDir "$SMPROGRAMS\野菜API"
  DeleteRegKey HKCU "Software\野菜API"
  ; “开饭”有两种装法：内测包（Tauri 生成的安装器）和独立安装包，都清。
  Call KaifanRetireTestBuild
  ReadRegStr $R0 HKCU "Software\Kaifan" "InstallDir"
  StrCmp $R0 "" 0 +2
  StrCpy $R0 "$LOCALAPPDATA\Programs\开饭"
  Delete "$R0\开饭.exe"
  Delete "$R0\卸载开饭.exe"
  RMDir "$R0"
  Delete "$DESKTOP\开饭.lnk"
  Delete "$SMPROGRAMS\开饭\开饭.lnk"
  Delete "$SMPROGRAMS\开饭\卸载开饭.lnk"
  RMDir "$SMPROGRAMS\开饭"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.kaifan.desktop"
  DeleteRegKey HKCU "Software\Classes\kaifan"
  DeleteRegKey HKCU "Software\Kaifan"
  Pop $R0
FunctionEnd

; YesChoy 的界面靠 WebView2 显示。Win11 自带，Server 和精简版系统可能没有，
; 没有就打不开。这里和 Tauri 的包一样查三处登记，缺了就运行微软的在线安装器。
!define WEBVIEW2_APP_GUID "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
Function KaifanEnsureWebView2
  Push $R0
  Push $R1
  ReadRegStr $R0 HKLM "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\${WEBVIEW2_APP_GUID}" "pv"
  Call KaifanWebView2Present
  StrCmp $R0 "" 0 kaifan_webview2_done
  ReadRegStr $R0 HKLM "SOFTWARE\Microsoft\EdgeUpdate\Clients\${WEBVIEW2_APP_GUID}" "pv"
  Call KaifanWebView2Present
  StrCmp $R0 "" 0 kaifan_webview2_done
  ReadRegStr $R0 HKCU "SOFTWARE\Microsoft\EdgeUpdate\Clients\${WEBVIEW2_APP_GUID}" "pv"
  Call KaifanWebView2Present
  StrCmp $R0 "" 0 kaifan_webview2_done
  DetailPrint "正在安装 YesChoy 需要的 WebView2 组件……"
  InitPluginsDir
  File "/oname=$PLUGINSDIR\MicrosoftEdgeWebview2Setup.exe" "${WEBVIEW2_BOOTSTRAPPER}"
  ClearErrors
  ExecWait '"$PLUGINSDIR\MicrosoftEdgeWebview2Setup.exe" /silent /install' $R1
  IfErrors kaifan_webview2_failed
  StrCmp $R1 "0" 0 kaifan_webview2_failed
  DetailPrint "WebView2 组件装好了。"
  Goto kaifan_webview2_done
kaifan_webview2_failed:
  DetailPrint "WebView2 组件没装上（$R1）。"
  IfSilent kaifan_webview2_done
  MessageBox MB_ICONEXCLAMATION|MB_OK "YesChoy 需要的 WebView2 组件没装上，YesChoy 可能打不开。请检查网络后重新运行这个安装程序，或从微软官网下载安装“Microsoft Edge WebView2 运行时”。"
kaifan_webview2_done:
  Pop $R1
  Pop $R0
FunctionEnd

; 登记的版本号是空的或 0.0.0.0 都算没装，把 $R0 清空。
Function KaifanWebView2Present
  StrCmp $R0 "0.0.0.0" 0 +2
  StrCpy $R0 ""
FunctionEnd

Section "安装 YesChoy" SEC_MAIN
  ; This must remain the first runtime instruction: no file, shortcut or
  ; registry mutation is allowed while an older executable is still mapped.
  Call KaifanEnsureStopped
  SetShellVarContext current
  SetRegView 64
  SetOutPath "$INSTDIR"
  File /oname=YesChoy.exe "${APP_EXE}"
  WriteUninstaller "$INSTDIR\卸载 YesChoy.exe"
  WriteRegStr HKCU "Software\yeschoy\YesChoyStandalone" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.yeschoy.desktop" "DisplayName" "YesChoy"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.yeschoy.desktop" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.yeschoy.desktop" "Publisher" "YesChoy contributors"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.yeschoy.desktop" "DisplayIcon" "$INSTDIR\YesChoy.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.yeschoy.desktop" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.yeschoy.desktop" "UninstallString" '"$INSTDIR\卸载 YesChoy.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.yeschoy.desktop" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.yeschoy.desktop" "NoRepair" 1
  ; Station connect deep link (mirrors WiX deep_link_protocols registration).
  WriteRegStr HKCU "Software\Classes\yeschoy" "" "URL:yeschoy protocol"
  WriteRegStr HKCU "Software\Classes\yeschoy" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\yeschoy\DefaultIcon" "" "$INSTDIR\YesChoy.exe,0"
  WriteRegStr HKCU "Software\Classes\yeschoy\shell\open\command" "" '"$INSTDIR\YesChoy.exe" "%1"'
  CreateDirectory "$SMPROGRAMS\YesChoy"
  CreateShortcut "$SMPROGRAMS\YesChoy\YesChoy.lnk" "$INSTDIR\YesChoy.exe" "" "$INSTDIR\YesChoy.exe" 0
  CreateShortcut "$SMPROGRAMS\YesChoy\卸载 YesChoy.lnk" "$INSTDIR\卸载 YesChoy.exe"
  CreateShortcut "$DESKTOP\YesChoy.lnk" "$INSTDIR\YesChoy.exe" "" "$INSTDIR\YesChoy.exe" 0
  Call KaifanEnsureWebView2
  Call KaifanFollowLoginItem
  Call KaifanRetireOldName
SectionEnd

; Every managed connection points at a loopback gateway hosted by YesChoy.
; Upgrades deliberately stop the old process before replacing its executable,
; so a successful install must restore that gateway without relying on an
; optional finish-page checkbox. This also covers silent/manual upgrades.
Function .onInstSuccess
  ClearErrors
  ; A silent installer itself runs hidden. `Exec` inherits that startup state,
  ; which leaves the freshly restarted desktop assistant invisible after an
  ; automatic or /S upgrade. Ask Explorer to launch it explicitly in the
  ; normal shown state so the user gets an immediate, observable result.
  ; The installer owns the foreground; without handing that right on, the
  ; new window opens behind Explorer when "Run YesChoy" is ticked.
  System::Call "user32::AllowSetForegroundWindow(i -1)"
  ExecShell "open" "$INSTDIR\YesChoy.exe" "" SW_SHOWNORMAL
  IfErrors 0 kaifan_launch_done
  IfSilent kaifan_launch_done
  MessageBox MB_ICONEXCLAMATION|MB_OK "YesChoy 已安装完成，但未能自动启动。请从桌面或开始菜单打开 YesChoy，再继续使用 Codex、Claude 等已接入应用。"

kaifan_launch_done:
FunctionEnd

; 卸载时 YesChoy 还开着，YesChoy.exe 删不掉，卸载程序却照样报成功，目录里留着它。
; 先请它自己退出（和升级用同一个事件），不行再让 Windows 关掉这一个文件的占用者。
Function un.KaifanStopForUninstall
  Push $0
  Push $1

kaifan_un_check:
  StrCpy $1 0
  IfFileExists "$INSTDIR\YesChoy.exe" 0 kaifan_un_stopped
  System::Call 'kernel32::CreateFileW(w "$INSTDIR\YesChoy.exe", i 0x40000000, i 0, p 0, i 3, i 0x80, p 0) p.r0'
  StrCmp $0 -1 kaifan_un_running
  System::Call 'kernel32::CloseHandle(p r0)'
  Goto kaifan_un_stopped

kaifan_un_running:
  IfSilent kaifan_un_request
  MessageBox MB_ICONEXCLAMATION|MB_OKCANCEL "YesChoy 还开着。点“确定”会先让它退出，再继续卸载。" IDOK kaifan_un_request
  Abort

kaifan_un_request:
  System::Call 'kernel32::OpenEventW(i 0x0002, i 0, w "${KAIFAN_INSTALLER_SHUTDOWN_EVENT}") p.r0'
  StrCmp $0 0 kaifan_un_force
  System::Call 'kernel32::SetEvent(p r0)'
  System::Call 'kernel32::CloseHandle(p r0)'
  StrCpy $1 100

kaifan_un_wait:
  Sleep 250
  System::Call 'kernel32::CreateFileW(w "$INSTDIR\YesChoy.exe", i 0x40000000, i 0, p 0, i 3, i 0x80, p 0) p.r0'
  StrCmp $0 -1 0 kaifan_un_released
  IntOp $1 $1 - 1
  IntCmp $1 0 kaifan_un_force kaifan_un_force kaifan_un_wait

kaifan_un_force:
  !insertmacro RestartManager_ShutdownFile "$INSTDIR\YesChoy.exe" $0
  StrCpy $1 40

kaifan_un_force_wait:
  Sleep 250
  System::Call 'kernel32::CreateFileW(w "$INSTDIR\YesChoy.exe", i 0x40000000, i 0, p 0, i 3, i 0x80, p 0) p.r0'
  StrCmp $0 -1 0 kaifan_un_released
  IntOp $1 $1 - 1
  IntCmp $1 0 kaifan_un_failed kaifan_un_failed kaifan_un_force_wait

kaifan_un_failed:
  IfSilent kaifan_un_abort
  MessageBox MB_ICONSTOP|MB_RETRYCANCEL "关不掉正在运行的 YesChoy，还没删任何东西。请在任务栏右下角的 YesChoy 图标上点“退出”，或在任务管理器里结束“YesChoy.exe”，再点“重试”。" IDRETRY kaifan_un_check

kaifan_un_abort:
  Pop $1
  Pop $0
  Abort

kaifan_un_released:
  System::Call 'kernel32::CloseHandle(p r0)'
  Sleep 300

kaifan_un_stopped:
  Pop $1
  Pop $0
FunctionEnd

Section "Uninstall"
  Call un.KaifanStopForUninstall
  SetShellVarContext current
  SetRegView 64
  Delete "$DESKTOP\YesChoy.lnk"
  Delete "$SMPROGRAMS\YesChoy\YesChoy.lnk"
  Delete "$SMPROGRAMS\YesChoy\卸载 YesChoy.lnk"
  RMDir "$SMPROGRAMS\YesChoy"
  Delete "$INSTDIR\YesChoy.exe"
  Delete "$INSTDIR\卸载 YesChoy.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.yeschoy.desktop"
  DeleteRegKey HKCU "Software\yeschoy\YesChoyStandalone"
  DeleteRegKey /ifempty HKCU "Software\yeschoy"
  DeleteRegKey HKCU "Software\Classes\kaifan"
  DeleteRegKey HKCU "Software\Classes\yeschoy"
  ; 「开机自动启动」登记的是刚删掉的这个程序（值名和客户端 login_item.rs 里的一致）。
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "YesChoy"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "YesChoy"
SectionEnd
