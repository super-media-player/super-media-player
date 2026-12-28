; Windows installer of Super Media Player (built by scripts/package-windows.sh
; with makensis). Installs for all users into Program Files, adds Start menu
; and optional desktop shortcuts, "Open with" for media files, and an
; uninstaller in Settings → Apps.
;
; makensis -DVERSION=0.59.0 -DSTAGE=<folder with the app> -DOUT=<setup.exe> installer.nsi

Unicode true
SetCompressor /SOLID lzma
RequestExecutionLevel admin
ManifestDPIAware true
ManifestSupportedOS all
!include "LogicLib.nsh"
!include "MUI2.nsh"
!include "nsDialogs.nsh"
!include "x64.nsh"

!define APP "Super Media Player"
!define EXE "super-media-player.exe"
!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\SuperMediaPlayer"

Name "${APP}"
OutFile "${OUT}"
InstallDir "$PROGRAMFILES64\${APP}"
InstallDirRegKey HKLM "Software\SuperMediaPlayer" "InstallDir"
!define MUI_ICON "${STAGE}\smp.ico"
!define MUI_UNICON "${STAGE}\smp.ico"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_RIGHT
!define MUI_HEADERIMAGE_BITMAP "${__FILEDIR__}\header.bmp"
!define MUI_HEADERIMAGE_UNBITMAP "${__FILEDIR__}\header.bmp"
!define MUI_WELCOMEFINISHPAGE_BITMAP "${__FILEDIR__}\sidebar.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "${__FILEDIR__}\sidebar.bmp"
; "Run Super Media Player" on the last page. The installer runs as admin,
; and a player started straight from it would too: Windows then blocks files
; dragged from Explorer (a normal-user program) onto it. Explorer starts it
; as the signed-in user instead.
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION RunAsUser

Var PreviewDialog
Var PreviewImgCtrl
Var PreviewImgHandle
Var PreviewCaption
Var PreviewBtnVideo
Var PreviewBtnLibrary
Var PreviewBtnMusic
Var PreviewBtnDvd

!insertmacro MUI_PAGE_WELCOME
Page custom PreviewPageCreate PreviewPageLeave
!insertmacro MUI_PAGE_LICENSE "${STAGE}\LICENSE.txt"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "FileDescription" "${APP} installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "GPL-3.0-or-later"

; Offer the player in "Open with" for one file type.
!macro OpenWith EXT
  WriteRegStr HKLM "Software\Classes\${EXT}\OpenWithProgids" "SuperMediaPlayer.Media" ""
  WriteRegStr HKLM "Software\Classes\Applications\${EXE}\SupportedTypes" "${EXT}" ""
!macroend

!macro UnOpenWith EXT
  DeleteRegValue HKLM "Software\Classes\${EXT}\OpenWithProgids" "SuperMediaPlayer.Media"
!macroend

Function RunAsUser
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\${EXE}"'
FunctionEnd

Function ShowPreviewImage
  Pop $1 ; caption
  Pop $0 ; bitmap path
  ${If} $PreviewImgHandle != 0
    ${NSD_FreeImage} $PreviewImgHandle
    StrCpy $PreviewImgHandle 0
  ${EndIf}
  ${NSD_SetStretchedImage} $PreviewImgCtrl "$0" $PreviewImgHandle
  ${NSD_SetText} $PreviewCaption "$1"
FunctionEnd

Function OnPreviewVideo
  Pop $0 ; discard button HWND from NSD_OnClick
  Call ShowPreviewVideo
FunctionEnd

Function ShowPreviewVideo
  Push "$PLUGINSDIR\preview-video.bmp"
  Push "Video playback with clean floating controls, seek-bar previews and subtitles"
  Call ShowPreviewImage
FunctionEnd

Function OnPreviewLibrary
  Pop $0
  Push "$PLUGINSDIR\preview-library.bmp"
  Push "Media library with albums, artists, series, Continue watching and instant search"
  Call ShowPreviewImage
FunctionEnd

Function OnPreviewMusic
  Pop $0
  Push "$PLUGINSDIR\preview-music.bmp"
  Push "Music view with artwork, timed lyrics, beat line, equalizer and MilkDrop visuals"
  Call ShowPreviewImage
FunctionEnd

Function OnPreviewDvd
  Pop $0
  Push "$PLUGINSDIR\preview-dvd.bmp"
  Push "Interactive DVD menus, Blu-rays, audio CDs, casting and network shares"
  Call ShowPreviewImage
FunctionEnd

Function PreviewPageCreate
  InitPluginsDir
  File "/oname=$PLUGINSDIR\preview-video.bmp" "${__FILEDIR__}\preview-video.bmp"
  File "/oname=$PLUGINSDIR\preview-library.bmp" "${__FILEDIR__}\preview-library.bmp"
  File "/oname=$PLUGINSDIR\preview-music.bmp" "${__FILEDIR__}\preview-music.bmp"
  File "/oname=$PLUGINSDIR\preview-dvd.bmp" "${__FILEDIR__}\preview-dvd.bmp"

  !insertmacro MUI_HEADER_TEXT "Preview ${APP}" "A quick look at what you are installing"
  nsDialogs::Create 1018
  Pop $PreviewDialog
  ${If} $PreviewDialog == error
    Abort
  ${EndIf}

  StrCpy $PreviewImgHandle 0
  ; Centered 182u x 104u (~273x169 px at 96 DPI) matches the 1100:680 screenshot aspect ratio.
  ${NSD_CreateBitmap} 59u 2u 182u 104u ""
  Pop $PreviewImgCtrl

  ${NSD_CreateLabel} 8u 109u 284u 12u ""
  Pop $PreviewCaption

  ${NSD_CreateButton} 8u 123u 68u 14u "Video"
  Pop $PreviewBtnVideo
  ${NSD_OnClick} $PreviewBtnVideo OnPreviewVideo

  ${NSD_CreateButton} 80u 123u 68u 14u "Media library"
  Pop $PreviewBtnLibrary
  ${NSD_OnClick} $PreviewBtnLibrary OnPreviewLibrary

  ${NSD_CreateButton} 152u 123u 68u 14u "Music"
  Pop $PreviewBtnMusic
  ${NSD_OnClick} $PreviewBtnMusic OnPreviewMusic

  ${NSD_CreateButton} 224u 123u 68u 14u "DVD menus"
  Pop $PreviewBtnDvd
  ${NSD_OnClick} $PreviewBtnDvd OnPreviewDvd

  Call ShowPreviewVideo
  nsDialogs::Show
FunctionEnd

Function PreviewPageLeave
  ${If} $PreviewImgHandle != 0
    ${NSD_FreeImage} $PreviewImgHandle
    StrCpy $PreviewImgHandle 0
  ${EndIf}
FunctionEnd

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "${APP} needs 64-bit Windows."
    Abort
  ${EndIf}
  SetShellVarContext all
  SetRegView 64
FunctionEnd

Function .onVerifyInstDir
  ${If} "$INSTDIR" == "$PROGRAMFILES"
  ${OrIf} "$INSTDIR" == "$PROGRAMFILES64"
  ${OrIf} "$INSTDIR" == "$WINDIR"
  ${OrIf} "$INSTDIR" == "$SYSDIR"
    Abort
  ${EndIf}
  StrLen $0 "$INSTDIR"
  ${If} $0 <= 3
    Abort
  ${EndIf}
FunctionEnd

Function un.onInit
  SetShellVarContext all
  SetRegView 64
FunctionEnd

Section "${APP}" SecApp
  SectionIn RO
  SetOutPath "$INSTDIR"
  File /r "${STAGE}\*.*"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ; Up to 0.95 the shortcuts were only the current user's: replace them.
  StrCpy $0 0
  SetShellVarContext current
  Delete "$SMPROGRAMS\${APP}.lnk"
  ${If} ${FileExists} "$DESKTOP\${APP}.lnk"
    StrCpy $0 1
    Delete "$DESKTOP\${APP}.lnk"
  ${EndIf}
  SetShellVarContext all
  CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\${EXE}" "" "$INSTDIR\smp.ico"
  ${If} $0 == 1
    CreateShortcut "$DESKTOP\${APP}.lnk" "$INSTDIR\${EXE}" "" "$INSTDIR\smp.ico"
  ${EndIf}
  WriteRegStr HKLM "Software\SuperMediaPlayer" "InstallDir" "$INSTDIR"
  ; Settings → Apps
  WriteRegStr HKLM "${UNINST}" "DisplayName" "${APP}"
  WriteRegStr HKLM "${UNINST}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNINST}" "DisplayIcon" "$INSTDIR\smp.ico"
  WriteRegStr HKLM "${UNINST}" "Publisher" "Super Media Player"
  WriteRegStr HKLM "${UNINST}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKLM "${UNINST}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegStr HKLM "${UNINST}" "InstallLocation" "$INSTDIR"
  WriteRegDWORD HKLM "${UNINST}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINST}" "NoRepair" 1
  ; "Open with" for media files (Windows asks before it becomes the default).
  WriteRegStr HKLM "Software\Classes\Applications\${EXE}" "FriendlyAppName" "${APP}"
  WriteRegStr HKLM "Software\Classes\Applications\${EXE}\shell\open\command" "" '"$INSTDIR\${EXE}" "%1"'
  WriteRegStr HKLM "Software\Classes\SuperMediaPlayer.Media" "" "Media file"
  WriteRegStr HKLM "Software\Classes\SuperMediaPlayer.Media\DefaultIcon" "" "$INSTDIR\smp.ico"
  WriteRegStr HKLM "Software\Classes\SuperMediaPlayer.Media\shell\open\command" "" '"$INSTDIR\${EXE}" "%1"'
  !insertmacro OpenWith ".mp4"
  !insertmacro OpenWith ".mkv"
  !insertmacro OpenWith ".webm"
  !insertmacro OpenWith ".avi"
  !insertmacro OpenWith ".mov"
  !insertmacro OpenWith ".m4v"
  !insertmacro OpenWith ".ts"
  !insertmacro OpenWith ".mpg"
  !insertmacro OpenWith ".wmv"
  !insertmacro OpenWith ".flv"
  !insertmacro OpenWith ".mp3"
  !insertmacro OpenWith ".flac"
  !insertmacro OpenWith ".ogg"
  !insertmacro OpenWith ".opus"
  !insertmacro OpenWith ".m4a"
  !insertmacro OpenWith ".aac"
  !insertmacro OpenWith ".wav"
  !insertmacro OpenWith ".wma"
  !insertmacro OpenWith ".m3u"
  !insertmacro OpenWith ".m3u8"
  !insertmacro OpenWith ".pls"
  !insertmacro OpenWith ".iso"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, i 0, i 0)'
SectionEnd

Section /o "Desktop shortcut" SecDesktop
  CreateShortcut "$DESKTOP\${APP}.lnk" "$INSTDIR\${EXE}" "" "$INSTDIR\smp.ico"
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  Delete "$SMPROGRAMS\${APP}.lnk"
  Delete "$DESKTOP\${APP}.lnk"
  SetShellVarContext all
  SetRegView 64
  Delete "$SMPROGRAMS\${APP}.lnk"
  Delete "$DESKTOP\${APP}.lnk"
  DeleteRegKey HKLM "${UNINST}"
  DeleteRegKey HKLM "Software\SuperMediaPlayer"
  DeleteRegKey HKLM "Software\Classes\Applications\${EXE}"
  DeleteRegKey HKLM "Software\Classes\SuperMediaPlayer.Media"
  !insertmacro UnOpenWith ".mp4"
  !insertmacro UnOpenWith ".mkv"
  !insertmacro UnOpenWith ".webm"
  !insertmacro UnOpenWith ".avi"
  !insertmacro UnOpenWith ".mov"
  !insertmacro UnOpenWith ".m4v"
  !insertmacro UnOpenWith ".ts"
  !insertmacro UnOpenWith ".mpg"
  !insertmacro UnOpenWith ".wmv"
  !insertmacro UnOpenWith ".flv"
  !insertmacro UnOpenWith ".mp3"
  !insertmacro UnOpenWith ".flac"
  !insertmacro UnOpenWith ".ogg"
  !insertmacro UnOpenWith ".opus"
  !insertmacro UnOpenWith ".m4a"
  !insertmacro UnOpenWith ".aac"
  !insertmacro UnOpenWith ".wav"
  !insertmacro UnOpenWith ".wma"
  !insertmacro UnOpenWith ".m3u"
  !insertmacro UnOpenWith ".m3u8"
  !insertmacro UnOpenWith ".pls"
  !insertmacro UnOpenWith ".iso"
  Delete "$INSTDIR\${EXE}"
  Delete "$INSTDIR\libmpv-2.dll"
  Delete "$INSTDIR\yt-dlp.exe"
  Delete "$INSTDIR\qjs.exe"
  Delete "$INSTDIR\smp.ico"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\README.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, i 0, i 0)'
SectionEnd
