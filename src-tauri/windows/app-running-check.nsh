; Replacement for Tauri's CheckIfAppIsRunning (process.nsh, tauri-cli 2.13.1),
; included once from installer-hooks.nsh. It runs Tauri's Restart Manager check
; unchanged, but only when an idealauncher.exe process exists, so a security
; product holding the executable open no longer reads as "app is running".
; When upgrading tauri-cli, compare the body with the new process.nsh.

!macroundef CheckIfAppIsRunning
!macro CheckIfAppIsRunning executablePath productName
  !define UniqueID ${__LINE__}

  ; Replace {{product_name}} placeholder in the messages with the passed product name
  nsis_tauri_utils::StrReplace "$(appRunning)" "{{product_name}}" "${productName}"
  Pop $AppRunningMessage
  nsis_tauri_utils::StrReplace "$(appRunningOkKill)" "{{product_name}}" "${productName}"
  Pop $AppRunningPrompt
  nsis_tauri_utils::StrReplace "$(failedToKillApp)" "{{product_name}}" "${productName}"
  Pop $FailedToKillAppMessage

  ; FindProcess pushes 0 when a process with this image name is running
  Push $R0
  nsis_tauri_utils::FindProcess "${MAINBINARYNAME}.exe"
  Pop $R0
  ${If} $R0 = 0
    StrCpy $RestartManagerSession ""
    !insertmacro RestartManager_StartSession $RestartManagerSession
  ${Else}
    StrCpy $RestartManagerSession ""
  ${EndIf}
  Pop $R0
  ${If} $RestartManagerSession != ""
    ; The restart manager results have to stay in the registers,
    ; the System plugin can only write its output to one of them.
    ; `RestartManager_RegisterFile` writes its result to `$0`
    !insertmacro RestartManager_RegisterFile $RestartManagerSession "${executablePath}"
    ${If} $0 = 0
      System::Call 'RSTRTMGR::RmGetList(p $RestartManagerSession, *i .r1, *i .r2, p 0, *i .r3) i .r0'
      ; ERROR_SUCCESS means no running processes, ERROR_MORE_DATA means there're some
      ${If} $0 = ${ERROR_MORE_DATA}
        ; The installer doesn't have permission to shut down the app (for example when the app runs elevated),
        ; so RmShutdown would fail with ERROR_FAIL_SHUTDOWN. Ask the user to close it instead of offering to kill it.
        ; `RmGetList` writes the reboot reasons to `$3`
        IntOp $0 $3 & ${RmRebootReasonPermissionDenied}
        ${If} $0 <> 0
          nsis_tauri_utils::StrReplace "$(noPermissionToCloseApp)" "{{product_name}}" "${productName}"
          Pop $AppRunningMessage
          StrCpy $FailedToKillAppMessage $AppRunningMessage
          Goto kill_failed_${UniqueID}
        ${EndIf}
        IfSilent kill_${UniqueID} 0
        ${IfThen} $PassiveMode != 1 ${|} MessageBox MB_OKCANCEL $AppRunningPrompt IDOK kill_${UniqueID} IDCANCEL cancel_${UniqueID} ${|}
        kill_${UniqueID}:
          ; Call manually here to get the result
          ; !insertmacro RestartManager_Shutdown $RestartManagerSession
          System::Call 'RSTRTMGR::RmShutdown(p $RestartManagerSession, i ${RmForceShutdown}, p 0) i .r0'
          ${If} $0 = 0
            Goto app_check_done_${UniqueID}
          ${EndIf}
        kill_failed_${UniqueID}:
          IfSilent silent_${UniqueID} ui_${UniqueID}
          silent_${UniqueID}:
            !insertmacro WriteErrorToConsole "$AppRunningMessage$\n"
            !insertmacro RestartManager_EndSession $RestartManagerSession
            Abort
          ui_${UniqueID}:
            !insertmacro RestartManager_EndSession $RestartManagerSession
            Abort $FailedToKillAppMessage
        cancel_${UniqueID}:
          !insertmacro RestartManager_EndSession $RestartManagerSession
          Abort $AppRunningMessage
        app_check_done_${UniqueID}:
      ${EndIf}
    ${EndIf}
    !insertmacro RestartManager_EndSession $RestartManagerSession
  ${EndIf}

  !undef UniqueID
!macroend
