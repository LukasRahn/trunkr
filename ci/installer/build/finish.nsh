; An update that is cut short. It takes the last version's files away before the new ones come, and where
; Windows shuts down in between, or the power goes, no app is left, and none that would try again. So an
; update has Windows start this setup once more at the next sign-in, and takes that back at its end.
; What such a start finds is the app's folder with some of its files or none, and with what the user has
; put there.
;
; Only in an install for this user alone: any program of the user can write what Windows starts at the
; sign-in, so it must not lead to a setup that asks for an administrator's rights.
!include FileFunc.nsh

!define SIGN_IN_KEY "Software\Microsoft\Windows\CurrentVersion\RunOnce"
!define FINISH_SWITCH "--finish-update"

; Once nothing of the last version runs any more, right before its files go.
!macro finishAtSignIn
  ${If} ${Silent}
  ${AndIf} ${isUpdated}
  ${AndIf} $installMode == "CurrentUser"
    ; `/D=` takes the rest of the line, without quotes.
    StrCpy $R0 '"$EXEPATH" --updated /S /currentuser ${FINISH_SWITCH} /D=$INSTDIR'
    StrLen $R1 $R0
    ; Windows takes no longer one there.
    ${If} $R1 <= 260
      WriteRegStr HKCU "${SIGN_IN_KEY}" "${PRODUCT_NAME} update" $R0
      ClearErrors
    ${EndIf}
  ${EndIf}
!macroend

; The app is whole: the new version, or the last one as it was.
!macro nothingToFinish
  DeleteRegValue HKCU "${SIGN_IN_KEY}" "${PRODUCT_NAME} update"
  ClearErrors
!macroend

; At the sign-in: the folder is the one the last version was in, even where only the user's files are left
; there to tell. So what is not ours in it ($R1, strangerInFolder) does not keep this setup out.
!macro finishBesideOthers
  ClearErrors
  ${GetParameters} $R2
  ${GetOptions} $R2 "${FINISH_SWITCH}" $R3
  ${IfNot} ${Errors}
    StrCpy $R1 ""
  ${EndIf}
  ClearErrors
!macroend

; At the sign-in: an app that is whole may be open by then, and is left alone. It has its program, which
; is the first file to go, and its entry, which comes after the last of them.
!macro finishOnlyWhatIsCut
  ClearErrors
  ${GetParameters} $R0
  ${GetOptions} $R0 "${FINISH_SWITCH}" $R1
  ${IfNot} ${Errors}
    ReadRegStr $R1 HKCU "${UNINSTALL_REGISTRY_KEY}" "UninstallString"
    ${If} $R1 != ""
    ${AndIf} ${FileExists} "$INSTDIR\${APP_EXECUTABLE_FILENAME}"
      Quit
    ${EndIf}
  ${EndIf}
  ClearErrors
!macroend
