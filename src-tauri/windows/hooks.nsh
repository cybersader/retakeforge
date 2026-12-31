!define REPLAY_PRODUCTNAME "RetakeForge Replay"
!define REPLAY_BUNDLEID "com.retakeforge.replay"
!define REPLAY_ARGS "--launcher replay"

; Sets System.AppUserModel.ID to com.retakeforge.replay on a Replay shortcut so Windows
; keeps RetakeForge Replay separate from RetakeForge in the taskbar with its own name.
!macro SetReplayLnkAppUserModelId shortcut
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r0 ""
  ${If} $0 P<> 0
    ${IUnknown::QueryInterface} $0 '("${IID_IPersistFile}",.r1)'
    ${If} $1 P<> 0
      Push "${shortcut}"
      ${IPersistFile::Load} $1 '(s, ${STGM_READWRITE})'
      ${IUnknown::QueryInterface} $0 '("${IID_IPropertyStore}",.r2)'
      ${If} $2 P<> 0
        System::Call 'Oleaut32::SysAllocString(w "${REPLAY_BUNDLEID}") p.r3'
        System::Call '*${SYSSTRUCT_PROPERTYKEY}(${PKEY_AppUserModel_ID})p.r4'
        System::Call '*${SYSSTRUCT_PROPVARIANT}(${VT_BSTR},,&i${NSIS_PTR_SIZE} $3)p.r5'
        ${IPropertyStore::SetValue} $2 '($4,$5)'

        System::Call 'Oleaut32::SysFreeString(p r3)'
        System::Free $4
        System::Free $5
        ${IPropertyStore::Commit} $2 ""
        ${IUnknown::Release} $2 ""
        Push "${shortcut}"
        ${IPersistFile::Save} $1 '(s,1)'
      ${EndIf}
      ${IUnknown::Release} $1 ""
    ${EndIf}
    ${IUnknown::Release} $0 ""
  ${EndIf}
!macroend

!macro DeleteReplayAppUserModelId
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_DestinationList} ${IID_ICustomDestinationList} r1 ""
  ${If} $1 P<> 0
    ${ICustomDestinationList::DeleteList} $1 '("${REPLAY_BUNDLEID}")'
    ${IUnknown::Release} $1 ""
  ${EndIf}
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ApplicationDestinations} ${IID_IApplicationDestinations} r1 ""
  ${If} $1 P<> 0
    ${IApplicationDestinations::SetAppID} $1 '("${REPLAY_BUNDLEID}")i.r0'
    ${If} $0 >= 0
      ${IApplicationDestinations::RemoveAllDestinations} $1 ''
    ${EndIf}
    ${IUnknown::Release} $1 ""
  ${EndIf}
!macroend

!macro CreateReplayShortcut shortcut
  SetOutPath $INSTDIR
  CreateShortcut "${shortcut}" "$INSTDIR\${MAINBINARYNAME}.exe" "${REPLAY_ARGS}" "$INSTDIR\${MAINBINARYNAME}.exe" 0 "" "" "${REPLAY_PRODUCTNAME}"
  !insertmacro SetReplayLnkAppUserModelId "${shortcut}"
!macroend

!macro NSIS_HOOK_PREFINISHPAGE
  Function CreateOrUpdateAllDesktopShortcuts
    Call CreateOrUpdateDesktopShortcut
    ${If} $NoShortcutMode <> 1
      ${If} ${FileExists} "$DESKTOP\${PRODUCTNAME}.lnk"
      ${OrIf} ${FileExists} "$DESKTOP\${REPLAY_PRODUCTNAME}.lnk"
        !insertmacro CreateReplayShortcut "$DESKTOP\${REPLAY_PRODUCTNAME}.lnk"
      ${EndIf}
    ${EndIf}
  FunctionEnd

  !undef MUI_FINISHPAGE_SHOWREADME_TEXT
  !define MUI_FINISHPAGE_SHOWREADME_TEXT "Create desktop shortcuts for both apps"
  !undef MUI_FINISHPAGE_SHOWREADME_FUNCTION
  !define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateOrUpdateAllDesktopShortcuts
  !define MUI_FINISHPAGE_TEXT "Both RetakeForge (for recording with OBS) and RetakeForge Replay (for delayed camera playback) have been installed in your Start menu.$\r$\n$\r$\nClick Finish to close Setup."
  !define MUI_FINISHPAGE_RUN_NOTCHECKED
  !define MUI_FINISHPAGE_RUN_TEXT "Open RetakeForge (recording with OBS)"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ${If} $NoShortcutMode <> 1
    !if "${STARTMENUFOLDER}" != ""
      ${If} $UpdateMode <> 1
      ${OrIf} ${FileExists} "$SMPROGRAMS\$AppStartMenuFolder\${REPLAY_PRODUCTNAME}.lnk"
      ${OrIf} ${FileExists} "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
        CreateDirectory "$SMPROGRAMS\$AppStartMenuFolder"
        !insertmacro CreateReplayShortcut "$SMPROGRAMS\$AppStartMenuFolder\${REPLAY_PRODUCTNAME}.lnk"
      ${EndIf}
    !else
      ${If} $UpdateMode <> 1
      ${OrIf} ${FileExists} "$SMPROGRAMS\${REPLAY_PRODUCTNAME}.lnk"
      ${OrIf} ${FileExists} "$SMPROGRAMS\${PRODUCTNAME}.lnk"
        !insertmacro CreateReplayShortcut "$SMPROGRAMS\${REPLAY_PRODUCTNAME}.lnk"
      ${EndIf}
    !endif

    ${If} ${FileExists} "$DESKTOP\${PRODUCTNAME}.lnk"
    ${OrIf} ${FileExists} "$DESKTOP\${REPLAY_PRODUCTNAME}.lnk"
      !insertmacro CreateReplayShortcut "$DESKTOP\${REPLAY_PRODUCTNAME}.lnk"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    !insertmacro DeleteReplayAppUserModelId

    !insertmacro MUI_STARTMENU_GETFOLDER Application $AppStartMenuFolder
    ${If} $AppStartMenuFolder != ""
      !insertmacro IsShortcutTarget "$SMPROGRAMS\$AppStartMenuFolder\${REPLAY_PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      Pop $ShortcutTargetMatches
      ${If} $ShortcutTargetMatches = 1
        !insertmacro UnpinShortcut "$SMPROGRAMS\$AppStartMenuFolder\${REPLAY_PRODUCTNAME}.lnk"
        Delete "$SMPROGRAMS\$AppStartMenuFolder\${REPLAY_PRODUCTNAME}.lnk"
        RMDir "$SMPROGRAMS\$AppStartMenuFolder"
      ${EndIf}
    ${EndIf}

    !insertmacro IsShortcutTarget "$SMPROGRAMS\${REPLAY_PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $ShortcutTargetMatches
    ${If} $ShortcutTargetMatches = 1
      !insertmacro UnpinShortcut "$SMPROGRAMS\${REPLAY_PRODUCTNAME}.lnk"
      Delete "$SMPROGRAMS\${REPLAY_PRODUCTNAME}.lnk"
    ${EndIf}

    !insertmacro IsShortcutTarget "$DESKTOP\${REPLAY_PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $ShortcutTargetMatches
    ${If} $ShortcutTargetMatches = 1
      !insertmacro UnpinShortcut "$DESKTOP\${REPLAY_PRODUCTNAME}.lnk"
      Delete "$DESKTOP\${REPLAY_PRODUCTNAME}.lnk"
    ${EndIf}
  ${EndIf}
!macroend
