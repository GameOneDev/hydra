; The Windows setup (fork): installs the contents of a release zip, per user
; and without administrator rights, to %LOCALAPPDATA%\Programs\Hydra Neo,
; with Start menu and desktop shortcuts and an "Installed apps" entry.
; build-installer.sh compiles it from a (signed) release zip:
;
;   makensis -DAPP_DIR=<the zip's Hydra folder> -DVERSION=5.0.3-beta.1
;     -DVERSION_NUMERIC=5.0.3.0 -DARCH=x64|arm64 -DOUT_FILE=<setup.exe>
;     -DICON=<hydra.ico> hydra.nsi
;
; Hydra updates itself from the zip afterwards (hydra-update swaps the files
; in this folder), so the folder must keep the zip's layout and executable
; name. The folder is upstream's: electron_cleanup.rs tells it apart from
; the Electron app's Programs\Hydra.
;
; Electron Hydra (v4) installs this setup as its update (electron-updater's
; NsisUpdater) and runs it with:
;   --updated               ignored
;   /S                      silent (NSIS)
;   --force-run             start Hydra once installed
;   /D=<dir>                ignored: the folder is always the one above (the
;                           Electron app's folder is removed by the cleanup)
;   --package-file=<path>   ignored
; On quit it passes only --updated /S: Hydra isn't started, and the Electron
; app's taskbar pins and login item still start the Electron app. So an
; --updated /S run without --force-run starts Hydra once, hidden in the tray
; (--hidden), and Hydra's electron_cleanup.rs removes the Electron app (in
; builds made with HYDRA_ELECTRON_CLEANUP=1: every release, beta and stable,
; not per-commit builds). An --updated /S run of the
; version already installed does nothing: each quit of a remaining Electron
; app would otherwise reinstall it and close a running Hydra.
; Hydra registers the hydralauncher:// handler itself when it starts.

Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!ifndef APP_DIR | VERSION | VERSION_NUMERIC | ARCH | OUT_FILE | ICON
  !error "define APP_DIR, VERSION, VERSION_NUMERIC, ARCH, OUT_FILE and ICON (see build-installer.sh)"
!endif

!define EXE "Hydra Neo.exe"
!define PRODUCT "Hydra"
!define PUBLISHER "Hydra"
!define UNINSTALLER "Uninstall Hydra Neo.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\HydraNeo"
!define PROTOCOL_KEY "Software\Classes\hydralauncher"
!define SHORTCUT "Hydra.lnk"
; half-second steps: ask Hydra to close, force it after 5 s, give up after 20 s
!define CLOSE_FORCE_STEP 10
!define CLOSE_GIVE_UP_STEP 40

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"

Name "${PRODUCT}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Hydra Neo"
BrandingText "${PRODUCT} ${VERSION}"
ShowInstDetails nevershow
ShowUninstDetails nevershow

VIProductVersion "${VERSION_NUMERIC}"
VIFileVersion "${VERSION_NUMERIC}"
VIAddVersionKey "ProductName" "${PRODUCT}"
VIAddVersionKey "FileDescription" "${PRODUCT} setup"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Apache License 2.0 with Commons Clause"

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Start Hydra"

!insertmacro MUI_PAGE_INSTFILES
; a page's custom functions are defined right before it
!define MUI_PAGE_CUSTOMFUNCTION_SHOW FinishShow
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Var ForceRun
; 1: Electron Hydra's update run (--updated)
Var Updated

; Waits until the installed Hydra Neo.exe can be written: asks a running
; Hydra to close (taskkill without /F), then forces it. A running program
; can't be opened for writing.
!macro CLOSE_HYDRA un
Function ${un}CloseHydra
  Push $0
  Push $1
  StrCpy $0 0
  ${Do}
    ${IfNot} ${FileExists} "$INSTDIR\${EXE}"
      ${Break}
    ${EndIf}
    ClearErrors
    FileOpen $1 "$INSTDIR\${EXE}" a
    ${IfNot} ${Errors}
      FileClose $1
      ${Break}
    ${EndIf}
    ${If} $0 == 0
      ${IfNot} ${Silent}
        MessageBox MB_OKCANCEL|MB_ICONINFORMATION "Hydra is running. Choose OK to close it and continue." /SD IDOK IDOK +2
        Quit
      ${EndIf}
      nsExec::Exec '"$SYSDIR\taskkill.exe" /IM "${EXE}"'
      Pop $1
    ${ElseIf} $0 == ${CLOSE_FORCE_STEP}
      nsExec::Exec '"$SYSDIR\taskkill.exe" /F /IM "${EXE}"'
      Pop $1
    ${ElseIf} $0 >= ${CLOSE_GIVE_UP_STEP}
      MessageBox MB_ICONSTOP "Hydra is still running. Close it and run the setup again." /SD IDOK
      SetErrorLevel 2
      Quit
    ${EndIf}
    Sleep 500
    IntOp $0 $0 + 1
  ${Loop}
  Pop $1
  Pop $0
FunctionEnd
!macroend
!insertmacro CLOSE_HYDRA ""
!insertmacro CLOSE_HYDRA "un."

Function .onInit
  ; /D= is ignored: always this folder
  StrCpy $INSTDIR "$LOCALAPPDATA\Programs\Hydra Neo"
  StrCpy $ForceRun 0
  StrCpy $Updated 0
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "--force-run" $1
  ${IfNot} ${Errors}
    StrCpy $ForceRun 1
  ${EndIf}
  ClearErrors
  ${GetOptions} $0 "--updated" $1
  ${IfNot} ${Errors}
    StrCpy $Updated 1
  ${EndIf}
  ; Electron Hydra's silent update with this version already installed
  ${If} $Updated == 1
  ${AndIf} ${Silent}
  ${AndIf} $ForceRun == 0
  ${AndIf} ${FileExists} "$INSTDIR\${EXE}"
    ReadRegStr $1 HKCU "${UNINSTALL_KEY}" "DisplayVersion"
    ${If} $1 == "${VERSION}"
      SetErrorLevel 0
      Quit
    ${EndIf}
  ${EndIf}
!if "${ARCH}" == "arm64"
  ${IfNot} ${IsNativeARM64}
    MessageBox MB_ICONSTOP "This setup is for Windows on Arm. Download the x64 setup instead." /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}
!else
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "Hydra needs 64-bit Windows." /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}
!endif
FunctionEnd

Section "Hydra" SecMain
  SectionIn RO
  Call CloseHydra
  SetOutPath "$INSTDIR"
  File /r "${APP_DIR}\*"
  WriteUninstaller "$INSTDIR\${UNINSTALLER}"

  ; Electron Hydra's update (--updated) replaces its desktop shortcut, which
  ; has the same name, but doesn't add one the user deleted
  ${If} $Updated == 0
  ${OrIf} ${FileExists} "$DESKTOP\${SHORTCUT}"
    CreateShortcut "$DESKTOP\${SHORTCUT}" "$INSTDIR\${EXE}"
  ${EndIf}
  CreateShortcut "$SMPROGRAMS\${SHORTCUT}" "$INSTDIR\${EXE}"

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${PRODUCT}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" '"$INSTDIR\${EXE}",0'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\${UNINSTALLER}"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\${UNINSTALLER}" /S'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "https://github.com/GameOneDev/hydra"
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" "$0"
SectionEnd

; after the last page (and at the end of a silent install)
Function .onInstSuccess
  ${If} $ForceRun == 1
    SetOutPath "$INSTDIR"
    Exec '"$INSTDIR\${EXE}"'
  ${ElseIf} $Updated == 1
  ${AndIf} ${Silent}
    ; Electron Hydra installed this on quit: Hydra starts once, in the tray,
    ; to take over from the Electron app (see the top of this file)
    SetOutPath "$INSTDIR"
    Exec '"$INSTDIR\${EXE}" --hidden'
  ${EndIf}
FunctionEnd

; --force-run starts Hydra anyway: no "Start Hydra" box
Function FinishShow
  ${If} $ForceRun == 1
    SendMessage $mui.FinishPage.Run ${BM_SETCHECK} ${BST_UNCHECKED} 0
    ShowWindow $mui.FinishPage.Run ${SW_HIDE}
  ${EndIf}
FunctionEnd

; Deletes the shortcut on the stack when it starts this install's Hydra:
; the Electron app's shortcuts have the same name. One whose target can't be
; read stays. The path goes through an environment variable, so quotes in it
; (a user name) can't break the PowerShell command.
Function un.DeleteOwnShortcut
  Exch $0
  Push $1
  Push $2
  ${If} ${FileExists} $0
    System::Call 'kernel32::SetEnvironmentVariable(t "HYDRA_SHORTCUT", t r0)i'
    nsExec::ExecToStack '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "[Console]::Out.Write((New-Object -ComObject WScript.Shell).CreateShortcut($$env:HYDRA_SHORTCUT).TargetPath)"'
    Pop $1
    Pop $2
    ${If} $1 == 0
    ${AndIf} $2 == "$INSTDIR\${EXE}"
      Delete $0
    ${EndIf}
  ${EndIf}
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

Section "Uninstall"
  Call un.CloseHydra
  Push "$DESKTOP\${SHORTCUT}"
  Call un.DeleteOwnShortcut
  Push "$SMPROGRAMS\${SHORTCUT}"
  Call un.DeleteOwnShortcut
  ; the hydralauncher:// handler, when it is this install's
  ReadRegStr $0 HKCU "${PROTOCOL_KEY}\shell\open\command" ""
  StrCpy $1 '"$INSTDIR\${EXE}"'
  StrLen $2 $1
  StrCpy $0 $0 $2
  ${If} $0 == $1
    DeleteRegKey HKCU "${PROTOCOL_KEY}"
  ${EndIf}
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  ; the whole folder only when it is Hydra's (the user data lives elsewhere)
  ${If} ${FileExists} "$INSTDIR\${EXE}"
    RMDir /r "$INSTDIR"
  ${Else}
    Delete "$INSTDIR\${UNINSTALLER}"
    RMDir "$INSTDIR"
  ${EndIf}
SectionEnd
