Unicode true
RequestExecutionLevel admin
CRCCheck force
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"

!define ARP "Software\Microsoft\Windows\CurrentVersion\Uninstall\LTAC"
!define LOCATION "Software\LTAC\LTAC"
Name "LTAC"
OutFile "${OUTPUT}"
InstallDir "$PROGRAMFILES64\LTAC"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "LTAC"
VIAddVersionKey "FileDescription" "LTAC Setup"
VIAddVersionKey "CompanyName" "LTAC"
VIAddVersionKey "LegalCopyright" "LTAC contributors"
VIAddVersionKey "FileVersion" "${VERSION}"
!define MUI_ICON "..\resources\icons\app\icon.ico"
!define MUI_UNICON "..\resources\icons\app\icon.ico"
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION StartDesktop
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Korean"
!insertmacro MUI_LANGUAGE "Japanese"

Var UpdatePaused
!macro Service ACTION
  nsExec::ExecToLog '"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\Manage-Service.ps1" -Action ${ACTION} -InstallDirectory "$INSTDIR"'
  Pop $0
  ${If} $0 != 0
    SetErrorLevel 1
    Abort "LTAC service operation failed (${ACTION}, exit $0)."
  ${EndIf}
!macroend

!macro ScheduledTask ACTION
  nsExec::ExecToLog '"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\Update-LTAC.ps1" -Action ${ACTION} -InstallDirectory "$INSTDIR"'
  Pop $0
  ${If} $0 != 0
    SetErrorLevel 1
    Abort "LTAC scheduled task operation failed (${ACTION}, exit $0)."
  ${EndIf}
!macroend

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "LTAC requires 64-bit Windows."
    Abort
  ${EndIf}
  SetRegView 64
  SetShellVarContext all
  ; The previous installer recorded its actual destination here.
  ReadRegStr $0 HKLM "${LOCATION}" ""
  ${If} $0 != ""
    StrCpy $INSTDIR $0
  ${Else}
    StrCpy $INSTDIR "$PROGRAMFILES64\LTAC"
  ${EndIf}
  ; Only keep destinations below the 64-bit Program Files folder.
  ; Resolve a fresh destination without requiring the directory to exist.
  StrCpy $0 $INSTDIR
  System::Call 'kernel32::GetFullPathNameW(w r0, i ${NSIS_MAX_STRLEN}, w .r1, p 0) i .r2'
  ${If} $2 == 0
  ${OrIf} $2 >= ${NSIS_MAX_STRLEN}
    SetErrorLevel 1
    Abort "LTAC could not resolve its installation directory."
  ${EndIf}
  StrCpy $INSTDIR $1
  StrCpy $0 "$PROGRAMFILES64\"
  StrLen $1 $0
  StrCpy $2 "$INSTDIR" $1
  ${If} $2 != $0
    SetErrorLevel 1
    Abort "LTAC must be installed inside Program Files."
  ${EndIf}
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/P" $1
  ${IfNot} ${Errors}
    SetSilent silent
  ${EndIf}
FunctionEnd

Function StartDesktop
  ; Let the interactive Explorer shell open LTAC at the user's privilege level.
  ExecShell "open" "$WINDIR\explorer.exe" '$\"$INSTDIR\LTAC.exe$\"'
FunctionEnd

Function .onInstSuccess
  ${If} ${Silent}
    ${GetParameters} $0
    ClearErrors
    ${GetOptions} $0 "/R" $1
    ${IfNot} ${Errors}
      Call StartDesktop
    ${EndIf}
  ${EndIf}
FunctionEnd

!macro UpdateGuard ACTION
  nsExec::ExecToLog '"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\UpdateGuard.ps1" -Action ${ACTION} -InstallDirectory "$INSTDIR"'
  Pop $0
!macroend

Function .onInstFailed
  ; Only resume the previous updater if we aborted before replacing binaries.
  ${If} $UpdatePaused == 1
    !insertmacro UpdateGuard Resume
    SetErrorLevel 1
  ${EndIf}
FunctionEnd

Section "LTAC"
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/LTAC-AUTOUPDATE" $1
  ${If} ${Errors}
    ${If} ${FileExists} "$INSTDIR\Update-LTAC.ps1"
      InitPluginsDir
      File /oname=$PLUGINSDIR\UpdateGuard.ps1 "..\tools\Update-LTAC.ps1"
      !insertmacro UpdateGuard Pause
      ${If} $0 == 0
        StrCpy $UpdatePaused 1
      ${ElseIf} $0 != 2
        SetErrorLevel 1
        Abort "LTAC could not pause automatic updates."
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ClearErrors
  SetOutPath "$INSTDIR"
  File "..\tools\Manage-Service.ps1"
  ${If} ${Errors}
    SetErrorLevel 1
    Abort "LTAC setup could not prepare the service helper."
  ${EndIf}
  !insertmacro Service Stop
  StrCpy $UpdatePaused 0
  ClearErrors
  File "..\src-tauri\target\release\LTAC.exe"
  File "..\target\release\ltac-service.exe"
  File "..\tools\Update-LTAC.ps1"
  File "/oname=ltac-cli.exe" "..\target\release\ltac.exe"
  File "/oname=LTAC.ico" "..\resources\icons\app\icon.ico"
  File "/oname=Pretendard-OFL.txt" "..\resources\public\fonts\pretendard\OFL.txt"
  File "/oname=GPUI-Renderer-LICENSE.txt" "..\src-tauri\vendor\gpui_renderer_d3d11\LICENSE-APACHE"
  ${If} ${Errors}
    SetErrorLevel 1
    Abort "LTAC files could not be installed."
  ${EndIf}
  Delete "$INSTDIR\ltac-desktop.exe"
  !insertmacro Service Install
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKLM "${LOCATION}" "" "$INSTDIR"
  WriteRegStr HKLM "${ARP}" "DisplayName" "LTAC"
  WriteRegStr HKLM "${ARP}" "Publisher" "LTAC"
  WriteRegStr HKLM "${ARP}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${ARP}" "DisplayIcon" "$INSTDIR\LTAC.exe"
  WriteRegStr HKLM "${ARP}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${ARP}" "MainBinaryName" "LTAC.exe"
  WriteRegStr HKLM "${ARP}" "UninstallString" '$\"$INSTDIR\uninstall.exe$\"'
  WriteRegDWORD HKLM "${ARP}" "NoModify" 1
  WriteRegDWORD HKLM "${ARP}" "NoRepair" 1
  !insertmacro ScheduledTask RegisterStartup
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/LTAC-AUTOUPDATE" $1
  ${If} ${Errors}
    !insertmacro ScheduledTask Register
  ${EndIf}
  CreateShortCut "$SMPROGRAMS\LTAC.lnk" "$INSTDIR\LTAC.exe"
  CreateShortCut "$DESKTOP\LTAC.lnk" "$INSTDIR\LTAC.exe"
SectionEnd

Function un.onInit
  SetRegView 64
  SetShellVarContext all
FunctionEnd

Section "Uninstall"
  !insertmacro ScheduledTask Remove
  !insertmacro ScheduledTask RemoveStartup
  !insertmacro Service Remove
  Delete "$INSTDIR\LTAC.exe"
  Delete "$INSTDIR\ltac-service.exe"
  Delete "$INSTDIR\ltac-cli.exe"
  Delete "$INSTDIR\LTAC.ico"
  Delete "$INSTDIR\Pretendard-OFL.txt"
  Delete "$INSTDIR\GPUI-Renderer-LICENSE.txt"
  Delete "$INSTDIR\Manage-Service.ps1"
  Delete "$INSTDIR\Update-LTAC.ps1"
  Delete "$INSTDIR\uninstall.exe"
  Delete "$SMPROGRAMS\LTAC.lnk"
  Delete "$DESKTOP\LTAC.lnk"
  DeleteRegKey HKLM "${ARP}"
  DeleteRegKey HKLM "${LOCATION}"
  RMDir "$INSTDIR"
SectionEnd
