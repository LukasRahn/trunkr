; Whether the app runs, for the installer and the uninstaller: electron-builder's FIND_PROCESS
; (app-builder-lib 26.15.3, templates/nsis/include/allowOnlyOneInstallerInstance.nsh) with one change.
; That one counts the programs that run from the install folder with `(…).Count -gt 0`, and in Windows
; PowerShell a single one has no `Count`: with nothing but the app open it said that nothing runs, and
; an uninstall took the files away under the app. The folder also ends in a backslash here, so a
; folder beside it whose name only starts the same is not meant.
!macroundef FIND_PROCESS
!macro FIND_PROCESS _FILE _RETURN
  ${If} $IsPowerShellAvailable == 0
    nsExec::Exec `"$PowerShellPath" -C "if (Get-CimInstance -ClassName Win32_Process | ? {$$_.Path -and $$_.Path.StartsWith('$INSTDIR\', 'CurrentCultureIgnoreCase')}) { exit 0 } else { exit 1 }"`
  ${Else}
    nsExec::Exec `"$CmdPath" /C tasklist /FI "USERNAME eq %USERNAME%" /FI "IMAGENAME eq ${_FILE}" /FO CSV /NH | "$SYSDIR\findstr.exe" /B /I /C:"\"${_FILE}\""`
  ${EndIf}
  Pop ${_RETURN}
!macroend
