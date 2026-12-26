Unicode true
!include "MUI2.nsh"
!include "x64.nsh"
!include "Sections.nsh"
!include "WinMessages.nsh"

Name "Indexer"
OutFile "..\dist\Indexer-Setup.exe"
InstallDir "$LOCALAPPDATA\Programs\Indexer"
RequestExecutionLevel user
SetCompressor /SOLID lzma
VIProductVersion "0.32.6.0"
VIAddVersionKey "ProductName" "Indexer"
VIAddVersionKey "FileDescription" "Indexer for Windows Setup"
VIAddVersionKey "FileVersion" "0.32.6"
VIAddVersionKey "LegalCopyright" "Indexer contributors"

!define MUI_ICON "indexer-setup.ico"
!define MUI_UNICON "indexer-setup.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\indexer.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Open Indexer settings"
!define MUI_FINISHPAGE_RUN_PARAMETERS "--settings"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

!define UninstallKey "Software\Microsoft\Windows\CurrentVersion\Uninstall\Indexer"
!define LegacyUninstallKey "Software\Microsoft\Windows\CurrentVersion\Uninstall\Keyhint"

!macro RemoveMenuOcr
  Delete "$INSTDIR\ocr\tessdata\configs\tsv"
  RMDir "$INSTDIR\ocr\tessdata\configs"
  Delete "$INSTDIR\ocr\tessdata\eng.traineddata"
  Delete "$INSTDIR\ocr\tessdata\spa.traineddata"
  Delete "$INSTDIR\ocr\tessdata\LICENSE"
  RMDir "$INSTDIR\ocr\tessdata"
  Delete "$INSTDIR\ocr\tesseract.exe"
  Delete "$INSTDIR\ocr\*.dll"
  Delete "$INSTDIR\ocr\*.txt"
  RMDir "$INSTDIR\ocr"
  Delete "$LOCALAPPDATA\Keyhint\ocr-menus.json"
  Delete "$LOCALAPPDATA\Keyhint\ocr-menus.tmp"
!macroend

Section "Indexer (required)" App
  SectionIn RO
  Call CloseRunningApp
  !insertmacro RemoveMenuOcr
  SetOutPath "$INSTDIR"
  File "..\target\release\indexer.exe"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortCut "$SMPROGRAMS\Indexer.lnk" "$INSTDIR\indexer.exe" "--settings"
  WriteRegStr HKCU "${UninstallKey}" "DisplayName" "Indexer"
  WriteRegStr HKCU "${UninstallKey}" "DisplayVersion" "0.32.6"
  WriteRegStr HKCU "${UninstallKey}" "DisplayIcon" "$INSTDIR\indexer.exe"
  WriteRegStr HKCU "${UninstallKey}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UninstallKey}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UninstallKey}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UninstallKey}" "NoModify" 1
  WriteRegDWORD HKCU "${UninstallKey}" "NoRepair" 1
  ReadRegStr $0 HKCU "${LegacyUninstallKey}" "InstallLocation"
  ${If} $0 == $INSTDIR
    Delete "$INSTDIR\keyhint.exe"
    Delete "$SMPROGRAMS\Keyhint.lnk"
    DeleteRegKey HKCU "${LegacyUninstallKey}"
  ${EndIf}
  Delete "$SMSTARTUP\Indexer.lnk"
  Delete "$SMSTARTUP\Keyhint.lnk"
SectionEnd

Section /o "Start Indexer when I sign in" Startup
  CreateShortCut "$SMSTARTUP\Indexer.lnk" "$INSTDIR\indexer.exe"
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${App} "Place keyboard hints over controls in the active window."
  !insertmacro MUI_DESCRIPTION_TEXT ${Startup} "Keep Indexer available in the notification area after you sign in."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "Indexer requires 64-bit Windows 11." /SD IDOK
    Abort
  ${EndIf}
  SetRegView 64
  ReadRegStr $0 HKLM "Software\Microsoft\Windows NT\CurrentVersion" "CurrentBuildNumber"
  IntCmp $0 22000 supported unsupported supported
  unsupported:
    MessageBox MB_ICONSTOP "Indexer requires Windows 11." /SD IDOK
    Abort
  supported:
    SetShellVarContext current
    ReadRegStr $0 HKCU "${UninstallKey}" "InstallLocation"
    ${If} $0 == ""
      ReadRegStr $0 HKCU "${LegacyUninstallKey}" "InstallLocation"
    ${EndIf}
    ${If} $0 != ""
      StrCpy $INSTDIR $0
    ${EndIf}
    IfFileExists "$SMSTARTUP\Indexer.lnk" startup_enabled
    IfFileExists "$SMSTARTUP\Keyhint.lnk" 0 done
  startup_enabled:
    !insertmacro SelectSection ${Startup}
  done:
FunctionEnd

!macro DefineCloseRunningApp Prefix
Function ${Prefix}CloseRunningApp
  FindWindow $0 "Keyhint.Message.081e7718"
  StrCmp $0 0 closed
  SendMessage $0 ${WM_CLOSE} 0 0 /TIMEOUT=1000
  StrCpy $1 0
  retry:
    Sleep 100
    FindWindow $0 "Keyhint.Message.081e7718"
    StrCmp $0 0 closed
    IntOp $1 $1 + 1
    IntCmp $1 30 failed retry failed
  failed:
    MessageBox MB_ICONSTOP "Exit Indexer from the notification area and try again." /SD IDOK
    Abort
  closed:
FunctionEnd
!macroend

!insertmacro DefineCloseRunningApp ""
!insertmacro DefineCloseRunningApp "un."

Section "Uninstall"
  SetRegView 64
  SetShellVarContext current
  Call un.CloseRunningApp
  Delete "$SMSTARTUP\Indexer.lnk"
  Delete "$SMPROGRAMS\Indexer.lnk"
  Delete "$INSTDIR\indexer.exe"
  Delete "$LOCALAPPDATA\Keyhint\outlook-index.sqlite3"
  Delete "$LOCALAPPDATA\Keyhint\outlook-index.sqlite3-wal"
  Delete "$LOCALAPPDATA\Keyhint\outlook-index.sqlite3-shm"
  Delete "$LOCALAPPDATA\Keyhint\gmail-account.bin"
  Delete "$LOCALAPPDATA\Keyhint\gmail-account.tmp"
  Delete "$LOCALAPPDATA\Keyhint\gmail-index.sqlite"
  Delete "$LOCALAPPDATA\Keyhint\gmail-index.sqlite-wal"
  Delete "$LOCALAPPDATA\Keyhint\gmail-index.sqlite-shm"
  Delete "$LOCALAPPDATA\Keyhint\gmail-index.sqlite-journal"
  Delete "$LOCALAPPDATA\Keyhint\microsoft-mail-account.bin"
  Delete "$LOCALAPPDATA\Keyhint\microsoft-mail-account.tmp"
  Delete "$LOCALAPPDATA\Keyhint\microsoft-mail.sqlite"
  Delete "$LOCALAPPDATA\Keyhint\microsoft-mail.sqlite-wal"
  Delete "$LOCALAPPDATA\Keyhint\microsoft-mail.sqlite-shm"
  Delete "$LOCALAPPDATA\Keyhint\microsoft-mail.sqlite-journal"
  Delete "$LOCALAPPDATA\Keyhint\cloud-files.sqlite"
  Delete "$LOCALAPPDATA\Keyhint\cloud-files.sqlite-wal"
  Delete "$LOCALAPPDATA\Keyhint\cloud-files.sqlite-shm"
  Delete "$LOCALAPPDATA\Keyhint\cloud-files.sqlite-journal"
  Delete "$LOCALAPPDATA\Keyhint\mail-app-links.sqlite"
  Delete "$LOCALAPPDATA\Keyhint\mail-app-links.sqlite-journal"
  Delete "$LOCALAPPDATA\Keyhint\slack-messages-account.bin"
  Delete "$LOCALAPPDATA\Keyhint\slack-messages-account.tmp"
  Delete "$LOCALAPPDATA\Keyhint\slack-messages-client-id.txt"
  Delete "$LOCALAPPDATA\Keyhint\slack-messages-client-id.tmp"
  Delete "$LOCALAPPDATA\Keyhint\slack-messages.sqlite"
  Delete "$LOCALAPPDATA\Keyhint\slack-messages.sqlite-wal"
  Delete "$LOCALAPPDATA\Keyhint\slack-messages.sqlite-shm"
  Delete "$LOCALAPPDATA\Keyhint\slack-messages.sqlite-journal"
  Delete "$LOCALAPPDATA\Keyhint\teams-messages-account.bin"
  Delete "$LOCALAPPDATA\Keyhint\teams-messages-account.tmp"
  Delete "$LOCALAPPDATA\Keyhint\teams-messages.sqlite"
  Delete "$LOCALAPPDATA\Keyhint\teams-messages.sqlite-wal"
  Delete "$LOCALAPPDATA\Keyhint\teams-messages.sqlite-shm"
  Delete "$LOCALAPPDATA\Keyhint\teams-messages.sqlite-journal"
  !insertmacro RemoveMenuOcr
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UninstallKey}"
SectionEnd
