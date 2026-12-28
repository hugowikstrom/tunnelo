; Tunnelo för Windows. Byggs på Linux av paket/bygg.sh.
Unicode true
!include MUI2.nsh
!include x64.nsh
!include LogicLib.nsh
!include WinVer.nsh
ManifestSupportedOS all
Name "Tunnelo"
OutFile "${UT}"
InstallDir "$PROGRAMFILES64\Tunnelo"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
VIProductVersion "${VERSION}.0"
VIAddVersionKey ProductName "Tunnelo"
VIAddVersionKey FileDescription "Tunnelo"
VIAddVersionKey FileVersion "${VERSION}"
VIAddVersionKey ProductVersion "${VERSION}"
VIAddVersionKey LegalCopyright "Tunnelo"
!define AV "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tunnelo"
!define MUI_ICON "${KALLA}/tunnelo.ico"
!define MUI_UNICON "${KALLA}/tunnelo.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\tunnelo.exe"
!define MUI_FINISHPAGE_RUN_PARAMETERS "open"
!define MUI_FINISHPAGE_RUN_TEXT "$(KOR)"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Swedish"
LangString KOR ${LANG_ENGLISH} "Log in and approve this computer"
LangString KOR ${LANG_SWEDISH} "Logga in och godkänn datorn"
LangString GAMMAL ${LANG_ENGLISH} "Tunnelo needs 64-bit Windows 10 or later."
LangString GAMMAL ${LANG_SWEDISH} "Tunnelo behöver 64-bitars Windows 10 eller senare."
LangString MISS ${LANG_ENGLISH} "The Tunnelo service could not be started."
LangString MISS ${LANG_SWEDISH} "Tjänsten Tunnelo gick inte att starta."
LangString KVAR ${LANG_ENGLISH} "The Tunnelo service did not stop. Restart the computer and try again."
LangString KVAR ${LANG_SWEDISH} "Tjänsten Tunnelo stannade inte. Starta om datorn och prova igen."

Function .onInit
  ${IfNot} ${RunningX64}
  ${OrIfNot} ${AtLeastWin10}
    MessageBox MB_ICONSTOP "$(GAMMAL)" /SD IDOK
    Abort
  ${EndIf}
  SetRegView 64
FunctionEnd

Section
  SetOutPath $INSTDIR
  ${If} ${FileExists} "$INSTDIR\tunnelo.exe"
    nsExec::ExecToLog '"$INSTDIR\tunnelo.exe" stoppa'
    Pop $0
    ${If} $0 != 0
      MessageBox MB_ICONSTOP "$(KVAR)" /SD IDOK
      Abort
    ${EndIf}
  ${EndIf}
  ${If} ${IsNativeARM64}
    File /oname=tunnelo.exe "${KALLA}/tunnelo-windows-arm64.exe"
    File /oname=wintun.dll "${KALLA}/wintun-arm64.dll"
  ${Else}
    File /oname=tunnelo.exe "${KALLA}/tunnelo-windows-amd64.exe"
    File /oname=wintun.dll "${KALLA}/wintun-amd64.dll"
  ${EndIf}
  File "${KALLA}/tunnelo.ico"
  File /oname=wintun-license.txt "${KALLA}/wintun-license.txt"
  WriteUninstaller "$INSTDIR\avinstallera.exe"
  WriteRegStr HKLM "${AV}" DisplayName "Tunnelo"
  WriteRegStr HKLM "${AV}" DisplayVersion "${VERSION}"
  WriteRegStr HKLM "${AV}" Publisher "Tunnelo"
  WriteRegStr HKLM "${AV}" DisplayIcon "$INSTDIR\tunnelo.ico"
  WriteRegStr HKLM "${AV}" UninstallString '"$INSTDIR\avinstallera.exe"'
  WriteRegDWORD HKLM "${AV}" NoModify 1
  WriteRegDWORD HKLM "${AV}" NoRepair 1
  SetShellVarContext all
  CreateShortcut "$SMPROGRAMS\Tunnelo.lnk" "$INSTDIR\tunnelo.exe" "open" "$INSTDIR\tunnelo.ico" 0 SW_SHOWMINIMIZED
  nsExec::ExecToLog '"$INSTDIR\tunnelo.exe" installera'
  Pop $0
  ${If} $0 != 0
    MessageBox MB_ICONSTOP "$(MISS)" /SD IDOK
    Abort
  ${EndIf}
SectionEnd

Function un.onInit
  SetRegView 64
FunctionEnd

Section Uninstall
  nsExec::ExecToLog '"$INSTDIR\tunnelo.exe" avinstallera'
  Pop $0
  SetShellVarContext all
  Delete "$SMPROGRAMS\Tunnelo.lnk"
  Delete /REBOOTOK "$INSTDIR\tunnelo.exe"
  Delete /REBOOTOK "$INSTDIR\wintun.dll"
  Delete "$INSTDIR\wintun-license.txt"
  Delete "$INSTDIR\tunnelo.ico"
  Delete "$INSTDIR\avinstallera.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKLM "${AV}"
SectionEnd
