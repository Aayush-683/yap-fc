; A running Claude Code session keeps yap-fc-mcp.exe open, which makes the file copy fail.
; Windows lets a running exe be renamed, so move it aside first: running sessions keep the old
; one until they restart, new sessions get the new one.
; The aside name is unique: sessions from an earlier update may still hold the previous one.
!macro NSIS_HOOK_PREINSTALL
  Delete "$INSTDIR\mcp\*.old"
  IfFileExists "$INSTDIR\mcp\yap-fc-mcp.exe" 0 +6
  Push $0
  GetTempFileName $0 "$INSTDIR\mcp"
  Delete $0
  Rename "$INSTDIR\mcp\yap-fc-mcp.exe" "$0.old"
  Pop $0
!macroend

!macro NSIS_HOOK_POSTINSTALL
  Delete /REBOOTOK "$INSTDIR\mcp\*.old"
!macroend
