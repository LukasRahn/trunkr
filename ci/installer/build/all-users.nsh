; An install for all users runs with an administrator's rights, and any program of the user can write to
; that user's registry and local folder. electron-builder trusts both even then (app-builder-lib
; 26.15.3, templates/nsis): it starts whatever uninstaller the user's registry names, and copies the
; setup into a folder there, through a link too. Two of its macros (include/installUtil.nsh) are
; replaced for that. Included where the installer's section is about to use them, as that file comes
; after customHeader.

; An install for this user alone: as if there were none. The setup asked the user to uninstall it
; (waitForUninstall in installer.nsh).
!macroundef uninstallOldVersion
!macro uninstallOldVersion ROOT_KEY
  !if "${ROOT_KEY}" == "HKEY_CURRENT_USER"
    StrCpy $R0 0
    ClearErrors
  !else
    Push "${ROOT_KEY}"
    Call uninstallOldVersion
  !endif
!macroend

; What copies the setup into %LOCALAPPDATA%, where nothing of this app reads it.
!macroundef copyFile
!macro copyFile FROM TO
  ${If} $installMode != "all"
    ${StdUtils.GetParentPath} $R5 `${TO}`
    CreateDirectory `$R5`
    ClearErrors
    CopyFiles /SILENT `${FROM}` `${TO}`
  ${EndIf}
!macroend
