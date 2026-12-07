; Preserve all user data, databases, settings, and offline media across
; uninstalls, reinstalls, and NSIS <-> MSI migrations.
; Only remove disposable temporary P2P session cache.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    SetShellVarContext current
    RmDir /r "$TEMP\streambert-rs-p2p"
  ${EndIf}
!macroend
