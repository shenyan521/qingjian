; Public release version. Cargo, npm and Tauri use the SemVer equivalent 0.0.1.
!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayVersion" "0.01"
!macroend
