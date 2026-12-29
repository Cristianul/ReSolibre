!ifdef NSIS_WIN32_MAKENSIS
  ; Standard Windows NSIS ships a 32-bit installer stub for the x64 payload.
  Unicode true
!else
  Target amd64-unicode
!endif
RequestExecutionLevel admin
Name "ReSolibre"
OutFile "ReSolibre-Setup.exe"
SetCompressor zlib
Icon "resolibre.ico"
UninstallIcon "resolibre.ico"
InstallDir "$PROGRAMFILES64\ReSolibre"
!define APPKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\ReSolibre"
!define PLAYER "$INSTDIR\resolibre-desktop.exe"
!include "MUI2.nsh"
!include "x64.nsh"
!define MUI_ICON "resolibre.ico"
!define MUI_UNICON "resolibre.ico"
!define MUI_WELCOMEPAGE_TEXT "Install ReSolibre for all users in $PROGRAMFILES64\ReSolibre.$\r$\n$\r$\nClose ReSolibre before continuing. Your music and personal settings stay in place."
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "payload\licenses\LICENSE"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

# Ignore command-line directory overrides and reject unresolved shell folders.
!macro SelectInstallDirectory
  ${IfNot} ${RunningX64}
    Abort "ReSolibre requires 64-bit Windows."
  ${EndIf}
  SetShellVarContext all
  SetRegView 64
  StrCpy $INSTDIR "$PROGRAMFILES64\ReSolibre"
  StrCpy $0 "$INSTDIR" 2 1
  StrCmp $0 ":\" +2
    Abort "Cannot locate the system Program Files directory."
  IfFileExists "${PLAYER}" 0 ready
  ClearErrors
  FileOpen $0 "${PLAYER}" a
  IfErrors 0 +2
    Abort "Close ReSolibre and try again."
  FileClose $0
  ready:
!macroend

Section "ReSolibre and Start Menu shortcut"
  SectionIn RO
  !insertmacro SelectInstallDirectory
  SetOutPath "$INSTDIR"
  ClearErrors
  !include "install.nsh"
  IfErrors 0 +2
    Abort "Unable to install all application files."
  SetOutPath "$INSTDIR"
  ClearErrors
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$SMPROGRAMS\ReSolibre.lnk" "${PLAYER}"
  WriteRegStr HKLM "${APPKEY}" "DisplayName" "ReSolibre"
  WriteRegStr HKLM "${APPKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${APPKEY}" "DisplayIcon" "${PLAYER}"
  WriteRegStr HKLM "${APPKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${APPKEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKLM "${APPKEY}" "NoModify" 1
  WriteRegDWORD HKLM "${APPKEY}" "NoRepair" 1
  IfErrors 0 +2
    Abort "Unable to register ReSolibre."
SectionEnd

Section "Desktop shortcut"
  SetShellVarContext all
  SetRegView 64
  ClearErrors
  CreateShortcut "$DESKTOP\ReSolibre.lnk" "${PLAYER}"
  IfErrors 0 +2
    Abort "Unable to create the desktop shortcut."
  WriteRegDWORD HKLM "${APPKEY}" "DesktopShortcut" 1
SectionEnd

Section "Uninstall"
  !insertmacro SelectInstallDirectory
  Delete "$SMPROGRAMS\ReSolibre.lnk"
  ReadRegDWORD $0 HKLM "${APPKEY}" "DesktopShortcut"
  StrCmp $0 1 0 +2
    Delete "$DESKTOP\ReSolibre.lnk"
  !include "remove.nsh"
  DeleteRegKey HKLM "${APPKEY}"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
SectionEnd
