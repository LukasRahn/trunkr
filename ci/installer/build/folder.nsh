; The install folder: what in it is this app's, for the installer and the uninstaller. Everything here
; goes by the names below. What else lies in the folder is the user's: its programs run on, it is never
; deleted, and a folder that holds nothing but such things is not installed into. electron-builder's
; own macros know only the folder: they end what runs in it, and in one whose name starts the same, and
; delete it with all that is in it (app-builder-lib 26.15.3, templates/nsis).

; Every file a version of the app has put into its folder. One that a later version no longer has stays
; on the list, for the folder of an older one. A file missing here is left behind by the uninstall: the
; update test fails then.
!macro eachOwnFile DO
  !insertmacro ${DO} "${APP_EXECUTABLE_FILENAME}"
  !insertmacro ${DO} "trunkr-askpass.exe"
  !insertmacro ${DO} "trunkr-holder.exe"
  !insertmacro ${DO} "conpty.dll"
  !insertmacro ${DO} "OpenConsole.exe"
  !insertmacro ${DO} "LICENSE.txt"
  !insertmacro ${DO} "THIRD-PARTY-NOTICES.txt"
  !insertmacro ${DO} "resources\elevate.exe"
  !insertmacro ${DO} "${UNINSTALL_FILENAME}"
  ; What only a test's version has.
  !ifdef TEST_FILE
    !insertmacro ${DO} "${TEST_FILE}"
  !endif
!macroend

; ---- whether the setup may install into $INSTDIR

!macro isOwnFile NAME
  ${If} $R4 == "${NAME}"
    StrCpy $R4 ""
  ${EndIf}
!macroend

; What of $INSTDIR\SUB is not ours goes into $R1.
!macro findStrangers SUB
  FindFirst $R2 $R3 "$INSTDIR\${SUB}*.*"
  ${DoWhile} $R3 != ""
    ${If} $R3 != "."
    ${AndIf} $R3 != ".."
    ${AndIf} "${SUB}$R3" != "resources"
      StrCpy $R4 "${SUB}$R3"
      !insertmacro eachOwnFile isOwnFile
      ${If} $R4 != ""
        StrCpy $R1 $R4
      ${EndIf}
    ${EndIf}
    FindNext $R2 $R3
  ${Loop}
  FindClose $R2
!macroend

; $R1: something in $INSTDIR that is not ours, "" where the app may go in. That is a folder that is not
; there, is empty, or holds only files of ours (what an uninstall could not delete, an install that was
; cut short); and one the app is installed in, whatever the user has put beside it since: an update has
; to go in, and leaves that alone.
!macro strangerInFolder
  Function strangerInFolder
    StrCpy $R1 ""
    ReadRegStr $R2 SHELL_CONTEXT "${INSTALL_REGISTRY_KEY}" InstallLocation
    ${If} ${FileExists} "$INSTDIR\${UNINSTALL_FILENAME}"
      Return
    ${ElseIf} $R2 == $INSTDIR
    ${AndIf} ${FileExists} "$INSTDIR\${APP_EXECUTABLE_FILENAME}"
      Return
    ${EndIf}
    !insertmacro findStrangers ""
    !insertmacro findStrangers "resources\"
    ClearErrors
  FunctionEnd
!macroend

; ---- the app that runs from $INSTDIR

; Counts the programs of ours that run from $INSTDIR into $R0, and ends them where the stack says "end".
; Not the setup or the uninstaller that asks: this process is left out, and any uninstaller, as Windows
; starts the one in the folder, which goes on from a copy of itself and is still about to end. Windows
; says from which file a program runs. No PowerShell: that one needs seconds for each look, may be
; forbidden, and runs what an ordinary program can have put into the user's profile, here with an
; administrator's rights. $0 to $9 are free, as electron-builder's own look uses them.
!macro ownPrograms UN
  Function ${UN}ownPrograms
    Pop $R1
    StrCpy $R0 0
    StrCpy $9 $INSTDIR
    !insertmacro realPath $9
    StrCpy $9 "$9\"
    StrLen $8 $9
    System::Call 'kernel32::GetCurrentProcessId() i .r0'
    ; PROCESSENTRY32W: its size first, the process id third, the program's name last.
    System::Alloc 556
    Pop $1
    System::Call '*$1(i 556)'
    System::Call 'kernel32::CreateToolhelp32Snapshot(i 2, i 0) p .r2'
    System::Call 'kernel32::Process32FirstW(p r2, p r1) i .r3'
    ${DoWhile} $3 <> 0
      System::Call '*$1(i, i, i .r4, i, i, i, i, i, i, &w260 .R4)'
      ${If} $R4 != "${UNINSTALL_FILENAME}"
        !insertmacro eachOwnFile isOwnFile
      ${EndIf}
      ${If} $R4 == ""
      ${AndIf} $4 <> $0
        ; PROCESS_QUERY_LIMITED_INFORMATION. The id stays this program's as long as it is open.
        System::Call 'kernel32::OpenProcess(i 0x1000, i 0, i r4) p .r5'
        StrCpy $6 ""
        System::Call 'kernel32::QueryFullProcessImageNameW(p r5, i 0, w .r6, *i ${NSIS_MAX_STRLEN})'
        !insertmacro realPath $6
        StrCpy $7 $6 $8
        ; By the letters alone: compared as words, "ss" is the same as a sharp s.
        System::Call 'kernel32::CompareStringOrdinal(w r7, i -1, w r9, i -1, i 1) i .r7'
        StrCpy $R4 $6 "" $8
        !insertmacro eachOwnFile isOwnFile
        ${If} $7 = 2
        ${AndIf} $R4 == ""
          IntOp $R0 $R0 + 1
          ${If} $R1 == "end"
            ; SYNCHRONIZE | PROCESS_TERMINATE
            System::Call 'kernel32::OpenProcess(i 0x100001, i 0, i r4) p .r7'
            System::Call 'kernel32::TerminateProcess(p r7, i 1)'
            System::Call 'kernel32::WaitForSingleObject(p r7, i 3000)'
            System::Call 'kernel32::CloseHandle(p r7)'
          ${EndIf}
        ${EndIf}
        System::Call 'kernel32::CloseHandle(p r5)'
      ${EndIf}
      System::Call 'kernel32::Process32NextW(p r2, p r1) i .r3'
    ${Loop}
    System::Call 'kernel32::CloseHandle(p r2)'
    System::Free $1
  FunctionEnd
!macroend

; PATH as the file system itself has it: a folder can be a link to one on another drive, or be written with
; its short names ("PROGRA~1"). As it is where there is no such file.
!macro realPath PATH
  StrCpy $R5 ${PATH}
  ; To read nothing, whoever else has it open (7). OPEN_EXISTING, and FILE_FLAG_BACKUP_SEMANTICS for a folder.
  System::Call 'kernel32::CreateFileW(w R5, i 0, i 7, p 0, i 3, i 0x2000000, p 0) p .R6'
  System::Call 'kernel32::GetFinalPathNameByHandleW(p R6, w .R5, i ${NSIS_MAX_STRLEN}, i 0) i .r7'
  System::Call 'kernel32::CloseHandle(p R6)'
  ${If} $7 <> 0
    ; `\\?\C:\...`
    StrCpy ${PATH} $R5 "" 4
  ${EndIf}
!macroend

; Ends our programs in the folder, with the questions electron-builder's own macro asks
; (_CHECK_APP_RUNNING).
!macro endOwnPrograms
  !ifdef BUILD_UNINSTALLER
    !define OWN_PROGRAMS un.ownPrograms
  !else
    !define OWN_PROGRAMS ownPrograms
  !endif
  Push ""
  Call ${OWN_PROGRAMS}
  ${If} ${isUpdated}
    ; The app that started this update is about to end by itself.
    ${For} $R2 1 10
      ${If} $R0 = 0
        ${ExitFor}
      ${EndIf}
      Sleep 500
      Push ""
      Call ${OWN_PROGRAMS}
    ${Next}
  ${ElseIf} $R0 <> 0
    MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "$(appRunning)" /SD IDOK IDOK +2
    Quit
  ${EndIf}
  ${DoWhile} $R0 <> 0
    DetailPrint "$(appClosing)"
    ${For} $R2 1 3
      Push "end"
      Call ${OWN_PROGRAMS}
      Sleep 500
      Push ""
      Call ${OWN_PROGRAMS}
      ${If} $R0 = 0
        ${ExitFor}
      ${EndIf}
    ${Next}
    ${If} $R0 <> 0
      ; One with more rights than this process.
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$(appCannotBeClosed)" /SD IDCANCEL IDRETRY +2
      Quit
    ${EndIf}
  ${Loop}
!macroend

; ---- the uninstaller takes the files away

!macro moveFileAway NAME
  ${If} $R0 == ""
  ${AndIf} ${FileExists} "$INSTDIR\${NAME}"
  ${AndIfNot} ${FileExists} "$INSTDIR\${NAME}\*.*"
    ClearErrors
    Rename "$INSTDIR\${NAME}" "$PLUGINSDIR\old-install\${NAME}"
    ; To another drive Windows copies it, and says it is done where a program still runs from this one.
    ${If} ${Errors}
    ${OrIf} ${FileExists} "$INSTDIR\${NAME}"
      StrCpy $R0 "${NAME}"
      ; This program may run from there itself: where a policy forbids programs in the temporary
      ; folder, an update starts it in place.
      ${If} $R0 == "${UNINSTALL_FILENAME}"
        StrCpy $R0 ""
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

!macro moveFileBack NAME
  ${If} ${FileExists} "$PLUGINSDIR\old-install\${NAME}"
    Rename "$PLUGINSDIR\old-install\${NAME}" "$INSTDIR\${NAME}"
  ${EndIf}
!macroend

!macro deleteOwnFile NAME
  Delete "$INSTDIR\${NAME}"
!macroend

; electron-builder's place for it. As its own, an update takes all files or none: they are moved away
; first, and put back where one is in use, which the setup sees and tries again. The folder goes only
; once that left it empty.
!macro customRemoveFiles
  ${If} ${isUpdated}
    CreateDirectory "$PLUGINSDIR\old-install\resources"
    StrCpy $R0 ""
    !insertmacro eachOwnFile moveFileAway
    ${If} $R0 != ""
      DetailPrint "In use: $R0"
      !insertmacro eachOwnFile moveFileBack
      Abort
    ${EndIf}
  ${EndIf}
  ; Out of the folder, so that it can go.
  SetOutPath $TEMP
  !insertmacro eachOwnFile deleteOwnFile
  RMDir "$INSTDIR\resources"
  ; A folder that is a link to another one is the user's: without it, the next version goes somewhere else.
  StrCpy $R0 $INSTDIR
  System::Call 'kernel32::GetFileAttributesW(w R0) i .R0'
  IntOp $R0 $R0 & 0x400 ; FILE_ATTRIBUTE_REPARSE_POINT
  ${If} $R0 = 0
    RMDir "$INSTDIR"
  ${EndIf}
  ClearErrors
!macroend
