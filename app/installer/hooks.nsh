; A running Claude Code session keeps yap-fc-mcp.exe open, which makes the file copy fail.
; Windows lets a running exe be renamed, so move it aside first: running sessions keep the old
; one until they restart, new sessions get the new one.
!macro NSIS_HOOK_PREINSTALL
  Delete "$INSTDIR\mcp\yap-fc-mcp.exe.old"
  IfFileExists "$INSTDIR\mcp\yap-fc-mcp.exe" 0 +2
  Rename "$INSTDIR\mcp\yap-fc-mcp.exe" "$INSTDIR\mcp\yap-fc-mcp.exe.old"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  Delete /REBOOTOK "$INSTDIR\mcp\yap-fc-mcp.exe.old"
!macroend
