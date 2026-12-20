; IdeaLauncher NSIS installer hooks (bundle.windows.nsis.installerHooks).
;
; Tauri's CheckIfAppIsRunning asks the Windows Restart Manager which processes
; hold idealauncher.exe open. Security software such as the McAfee firewall
; (mc-fw-host, a SYSTEM process) keeps a handle on every program it watches,
; so the check reported the app as running, could not close McAfee, and the
; install, update or uninstall aborted with "Insufficient permissions to close
; IdeaLauncher". The patched check below only consults the Restart Manager
; when an idealauncher.exe process is actually running.

!define IL_HOOKS_DIR "${__FILEDIR__}"

; The hooks are included before process.nsh defines CheckIfAppIsRunning, so
; the replacement is swapped in from the first hook, which runs before the
; first use of the macro in both the installer and the uninstaller.
!macro IL_PATCH_APP_RUNNING_CHECK
  !ifndef IL_APP_RUNNING_CHECK_PATCHED
    !define IL_APP_RUNNING_CHECK_PATCHED
    !include "${IL_HOOKS_DIR}\app-running-check.nsh"
  !endif
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro IL_PATCH_APP_RUNNING_CHECK
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro IL_PATCH_APP_RUNNING_CHECK
!macroend
