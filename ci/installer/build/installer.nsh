; Custom NSIS include (electron-builder.yml `nsis.include`). electron-builder inserts customHeader once
; its own macros are there, customInit into the installer's .onInit (after initMultiUser),
; customPageAfterChangeDir before the page that installs, customCheckAppRunning at the start of the
; install and of the uninstall, customUnInstallCheck into handleUninstallResult, customInstall at the end
; of the install section (after files, registry and shortcuts, right before the app is started), and
; customUnInstall and then customRemoveFiles into the uninstall section.

; #1043 - a banner while an UPDATE installs silently.
;
; Every Windows update runs this installer with `--updated /S`, and a silent NSIS install has NO
; window at all: measured 68s from the old app quitting to the new one starting, with no window and
; no taskbar entry. Meanwhile the installer moves the old $INSTDIR aside and unpacks the new one, so
; Trunkr.exe briefly does not exist.
; Trunkr looks crashed, the user clicks the pinned taskbar shortcut, and Windows answers "the item
; has been changed or moved" and offers to DELETE the pin. The banner says what is going on.
;
; Why not isSilent=false instead: this is the assisted installer (oneClick: false). With --updated it
; skips the directory page but still asks "install for whom?" and shows the finish page,
; and --force-run (the relaunch after "Restart & update" / the startup gate) only acts on a SILENT
; install. Every update would need clicks and would no longer reopen the app.
;
; Only ${Silent} AND ${isUpdated}: a fresh or interactive install is untouched (it has its own UI,
; and a scripted `/S` deployment wants none). Not in the UAC inner instance: a silent update of a
; per-machine install re-launches this installer elevated, and the outer process - which waits for
; the inner one, and so keeps its banner up - already shows one.
;
; HWND_TOPMOST: without it the banner can open BEHIND other windows, as it did in a probe launched
; without foreground rights - and the ordinary-quit install may well run without them, since the
; user has moved on by then. Topmost makes it visible either way. SWP_NOACTIVATE only keeps OUR
; SetWindowPos from activating it: the banner dialog activates itself when it is created if the
; installer holds foreground rights. That is harmless - then the focus was on the Trunkr window
; that just closed.
!define UPDATE_BANNER_TEXT "Updating Trunkr..."

!include "${__FILEDIR__}\folder.nsh"
!include "${__FILEDIR__}\finish.nsh"
; By a file of its own, as a macro cannot define another one.
!define ALL_USERS_NSH "${__FILEDIR__}\all-users.nsh"

!macro customHeader
  !ifdef BUILD_UNINSTALLER
    !insertmacro ownPrograms "un."
  !else
    !insertmacro ownPrograms ""
    !insertmacro strangerInFolder
  !endif
!macroend

; Whether the app is open: in the installer before the last version is removed, in the uninstaller
; before anything else.
!macro customCheckAppRunning
  !ifndef BUILD_UNINSTALLER
    !include "${ALL_USERS_NSH}"
  !endif
  !insertmacro endOwnPrograms
  !ifndef BUILD_UNINSTALLER
    !insertmacro finishAtSignIn
  !endif
!macroend

!macro customInit
  !insertmacro finishOnlyWhatIsCut
  !insertmacro followOlderAppsMode
  !insertmacro updateThisUsersApp
  !insertmacro checkSilentFolder
  ${If} ${Silent}
  ${AndIf} ${isUpdated}
  ${AndIfNot} ${UAC_IsInnerInstance}
    Banner::show "${UPDATE_BANNER_TEXT}"
    ; getWindow pushes the HWND; Exch/Pop borrow $0 for it without clobbering the caller's $0.
    Banner::getWindow
    Exch $0
    ; HWND_TOPMOST (-1); 0x13 = SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE
    System::Call 'user32::SetWindowPos(p r0, p -1, i 0, i 0, i 0, i 0, i 0x13)'
    Pop $0
  ${EndIf}
!macroend

; The banner is taken down in two places, and otherwise dies with the installer process (it runs
; on its own thread; measured: gone on exit, exit code 0, $PLUGINSDIR cleaned up):
;  - customInstall: files, registry and shortcuts are in place, Trunkr.exe exists again and the
;    pin works, so the banner's job is done. It must not still sit on top when the template starts
;    the new Trunkr right after (the template HideWindow's its own window there for the same
;    reason: "otherwise app window will be in background").
;  - right before the one error box a silent update can still show (the uninstall check below).
; Found BY TITLE instead of Banner::destroy, because on a per-machine update both points run in the
; elevated INNER instance while the banner belongs to the OUTER one, and Banner::destroy only
; reaches the calling process's own banner. FindWindow + SW_HIDE works across processes (measured
; between two processes at the same integrity level; an elevated caller is not blocked by UIPI
; either, but that case is not measured). With no banner anywhere (a fresh or interactive install,
; which reaches customInstall too) FindWindow returns 0 and ShowWindow on 0 is a no-op (measured:
; exit code 0, twice in a row). $R9 is a scratch register: electron-builder's own flag tests
; (${isUpdated} and the rest) overwrite it all the time.
!macro hideUpdateBanner
  FindWindow $R9 "#32770" "${UPDATE_BANNER_TEXT}"
  ShowWindow $R9 ${SW_HIDE}
!macroend

!macro customInstall
  !insertmacro nothingToFinish
  !insertmacro hideUpdateBanner
!macroend

; The one box a silent update can still show. handleUninstallResult (app-builder-lib's
; templates/nsis/include/installUtil.nsh) raises `MessageBox MB_OK "$(uninstallFailed): $R0"` with
; NO /SD when the old version's uninstaller keeps failing (e.g. customRemoveFiles cannot move a busy
; file), so it appears even under /S - NOT topmost, i.e. underneath our topmost banner - and the
; installer then waits on it forever, with "Updating Trunkr..." on screen for good. The only hook
; is customUnInstallCheck, and defining it REPLACES the default check (the template inserts it and
; then Returns). So this macro is that default check VERBATIM plus one hideUpdateBanner before the
; box, and nothingToFinish, as the last version is whole again then: compare it with the installed
; template when electron-builder's version changes.
!macro updateBannerUninstallCheck
  IfErrors 0 +3
  DetailPrint `Uninstall was not successful. Not able to launch uninstaller!`
  Return

  ${if} $R0 != 0
    !insertmacro nothingToFinish
    !insertmacro hideUpdateBanner
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(uninstallFailed): $R0"
    DetailPrint `Uninstall was not successful. Uninstaller error code: $R0.`
    SetErrorLevel 2
    Quit
  ${endif}
!macroend

!macro customUnInstallCheck
  !insertmacro updateBannerUninstallCheck
  !insertmacro uninstallOlderApp
!macroend

; The app had another name before, and with it another appId: to the template an install of it is a
; stranger, and both would stand side by side. So this runs that one's own uninstaller, as the
; template's uninstallOldVersion runs the last version's: silently and in its update mode
; (`--updated /KEEP_APP_DATA`), which deletes no data - the app moves that at its first start
; (trunkr_config::rename). Never with a switch that deletes any. The checks above are the place for
; it: the last one before the new files are unpacked, so nothing of theirs is removed where both
; have one folder, and only reached once this install is known to go on.
;
; Where that uninstaller fails (a file in use, a policy), the older app stays beside this one, and
; the next update tries again: no reason to stop. A per-machine install of it is only seen by a
; per-machine install of this one (SHELL_CONTEXT): removing it takes the rights that one has. So
; that is what this install is then, unless told otherwise (followOlderAppsMode).
;
; The key is electron-builder's GUID of the former appId; `takeover.test.mjs` sets its own.
!ifndef OLDER_APP_KEY
  !define OLDER_APP_KEY "b17bc380-4a7f-59fa-8591-5404dacd14b0"
!endif
!define OLDER_APP_UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\${OLDER_APP_KEY}"
; Its name and its program's.
!define OLDER_APP_NAME "Manifold"

; The app with the uninstall entry KEY in ROOT: its uninstaller in $R1, "" where there is none.
!macro findUninstaller ROOT KEY
  ReadRegStr $R1 ${ROOT} "${KEY}" "UninstallString"
  ${If} $R1 != ""
    ; `"<folder>\Uninstall <name>.exe" /currentuser`
    Push $R1
    Call GetInQuotes
    Pop $R1
  ${EndIf}
  ${If} $R1 != ""
  ${AndIfNot} ${FileExists} "$R1"
    StrCpy $R1 ""
  ${EndIf}
!macroend

; The older app that is installed as this one will be: its uninstaller in $R1, and its folder in $R2.
!macro findOlderApp
  !insertmacro findUninstaller SHELL_CONTEXT "${OLDER_APP_UNINSTALL}"
  ${If} $R1 != ""
    ReadRegStr $R2 SHELL_CONTEXT "Software\${OLDER_APP_KEY}" "InstallLocation"
    ${If} $R2 == ""
      Push $R1
      Call GetFileParent
      Pop $R2
    ${EndIf}
  ${EndIf}
!macroend

; An older app that is installed for all users makes this install one for all users too, where
; nothing says otherwise (an install of this app, `/currentuser`): beside a per-user install it would
; stay, find its data moved away and offer this update again and again. A silent install then elevates
; by itself, as each of the older app's updates did (installer.nsi goes by $hasPerMachineInstallation);
; any other one has "for all users" chosen on its page.
!macro followOlderAppsMode
  ${If} $hasPerUserInstallation == "0"
  ${AndIf} $hasPerMachineInstallation == "0"
    ReadRegStr $R1 HKLM "${OLDER_APP_UNINSTALL}" "UninstallString"
    ReadRegStr $R2 HKCU "${OLDER_APP_UNINSTALL}" "UninstallString"
    ${If} $R1 != ""
    ${AndIf} $R2 == ""
      ${If} ${Silent}
        StrCpy $hasPerMachineInstallation "1"
      ${Else}
        !insertmacro setInstallModePerAllUsers
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

; This app installed twice, for this user and for all users: an update goes into this user's, as an install
; by hand has it chosen. installer.nsi has a silent one go into the other, and this user's app, which no
; setup for all users removes (waitForUninstall), would offer the same update again and again.
!macro updateThisUsersApp
  ${If} ${Silent}
  ${AndIf} ${isUpdated}
  ${AndIf} $hasPerUserInstallation == "1"
    StrCpy $hasPerMachineInstallation "0"
  ${EndIf}
!macroend

; An install by hand while the older app is open waits until the user has closed it. In its update
; mode that one's uninstaller asks nothing: it ends the app with all that runs in it, or, where it
; misses it, takes the files away under it. Asked right before the page that installs, so a Cancel
; leaves everything as it was, and in a page of its own, as the template skips its own check in the
; elevated instance. That the app runs shows in its program: it cannot be opened for writing then.
!macro waitForOlderApp
  !insertmacro findOlderApp
  ${If} $R1 != ""
    ${DoWhile} ${FileExists} "$R2\${OLDER_APP_NAME}.exe"
      ClearErrors
      FileOpen $R0 "$R2\${OLDER_APP_NAME}.exe" a
      ${IfNot} ${Errors}
        FileClose $R0
        ${ExitDo}
      ${EndIf}
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION \
        "${OLDER_APP_NAME} is still open. Close it, then try again." /SD IDCANCEL IDRETRY +2
      Quit
    ${Loop}
    ClearErrors
  ${EndIf}
!macroend

; An install for all users beside NAME, this app or the older one, that is installed for this user alone
; (entry KEY): there would be two of them, and an update of the one goes into the other. The user
; uninstalls it. The setup does not: it has an administrator's rights now, and any program of the user
; can have written there which uninstaller to start (all-users.nsh). A silent setup leaves it.
!macro waitForUninstall KEY NAME
  ${Do}
    !insertmacro findUninstaller HKCU "${KEY}"
    ${If} $R1 == ""
      ${ExitDo}
    ${EndIf}
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION \
      "${NAME} is installed for you alone. Uninstall it in Windows' settings, then try again." /SD IDCANCEL IDRETRY +2
    Quit
  ${Loop}
!macroend

; Not into a folder that holds something else (strangerInFolder).
!define OTHER_FILES "$INSTDIR has other files in it. Choose another folder."

; Asked right before the page that installs.
!macro customPageAfterChangeDir
  Page custom beforeInstallPage

  Function beforeInstallPage
    ; The folder as the install takes it, with the app's name added.
    Call instFilesPre
    Call strangerInFolder
    ${If} $R1 != ""
      MessageBox MB_OK|MB_ICONEXCLAMATION "${OTHER_FILES}" /SD IDOK
      ; Back to the page that chooses it.
      SendMessage $HWNDPARENT 0x408 -1 0
      Abort
    ${EndIf}
    ${If} $installMode == "all"
      !insertmacro waitForUninstall "${OLDER_APP_UNINSTALL}" "${OLDER_APP_NAME}"
      !insertmacro waitForUninstall "${UNINSTALL_REGISTRY_KEY}" "${PRODUCT_NAME}"
    ${EndIf}
    !insertmacro waitForOlderApp
    ; Only the questions, no page.
    Abort
  FunctionEnd
!macroend

; A silent setup has no pages, and takes the folder of the last install, the default one, or the command
; line's as it is.
!macro checkSilentFolder
  ${If} ${Silent}
    ; For all users: the one that asks for the rights installs nothing, and the one that has them turns
    ; to the folder for all users only in its section (installer.nsi).
    ${If} $hasPerMachineInstallation == "1"
    ${AndIf} ${UAC_IsAdmin}
      !insertmacro setInstallModePerAllUsers
    ${EndIf}
    StrCpy $R1 ""
    ${If} $hasPerMachineInstallation != "1"
    ${OrIf} ${UAC_IsAdmin}
      Call strangerInFolder
      !insertmacro finishBesideOthers
    ${EndIf}
    ${If} $R1 != ""
      ; An update says why it does not go in; a script reads the exit code.
      ${If} ${isUpdated}
        MessageBox MB_OK|MB_ICONEXCLAMATION "${OTHER_FILES}"
      ${EndIf}
      SetErrorLevel 2
      Quit
    ${EndIf}
  ${EndIf}
!macroend

!macro uninstallOlderApp
  !insertmacro findOlderApp
  ${If} $R1 != ""
    ${If} $installMode == "CurrentUser"
      StrCpy $R3 "/currentuser"
    ${Else}
      StrCpy $R3 "/allusers"
    ${EndIf}
    ; From a copy, as its folder goes.
    CopyFiles /SILENT "$R1" "$PLUGINSDIR\older-uninstaller.exe"
    ${For} $R4 1 5
      ClearErrors
      ExecWait '"$PLUGINSDIR\older-uninstaller.exe" /S /KEEP_APP_DATA $R3 --updated _?=$R2' $R0
      ${If} ${Errors}
        StrCpy $R0 "not started"
      ${EndIf}
      ${If} $R0 == 0
        ${ExitFor}
      ${EndIf}
      Sleep 1000
    ${Next}
    DetailPrint "The older version's uninstaller: $R0"
    ClearErrors
  ${EndIf}
!macroend

; #363 - "delete my data" at the uninstall.
;
; electron-builder's own switch (`deleteAppDataOnUninstall`, `--delete-app-data`) is not used: its
; template deletes $APPDATA\<name> and knows nothing else of ours (app-builder-lib 26.15.3,
; templates/nsis/uninstaller.nsh). Instead the app itself deletes, as
; `Trunkr.exe --delete-user-data` (trunkr_pulse::uninstall, where `cargo test` reaches it): the
; data folder, the updater's folder, the app's folder in the home folder and the Pulse hook, under
; the app's former name too, the hook's registration first, and what Trunkr put among other agents'
; files. customUnInstall runs before the template removes the files, so the exe is still there.
;
; Deleted only when the user asked:
;  - never at an update: every update runs the OLD uninstaller with `--updated /S /KEEP_APP_DATA`
;    (installUtil.nsh, uninstallOldVersion), and an interactive install over an older one does too;
;  - never at a silent uninstall (/S, as the updates run it): the question's /SD answer is No;
;  - otherwise a Yes/No question, No by default; or `--delete-user-data` on the command line, the
;    explicit yes a scripted (silent) uninstall can give. `--updated` wins over it.
; Per-machine install: the elevated uninstaller deletes the data of the account it runs as.
;
; Terminals kept running run from the data folder, so removing the app does not end them, and
; nothing would show them any more, nor the agents in them. The delete ends them first; every other
; uninstall that is no update does it with `Trunkr.exe --end-kept-terminals`, which also takes
; Trunkr's servers out of Codex's and Gemini CLI's files: their program is gone then.
!define DELETE_DATA_PROMPT "Also delete your Trunkr data on this PC, including Claude logins and transcripts?"
!define DELETE_DATA_FAILED "Some Trunkr data could not be deleted."

!macro customUnInstall
  StrCpy $R2 "0"
  ${IfNot} ${isUpdated}
    ClearErrors
    ${GetParameters} $R0
    ${GetOptions} $R0 "--delete-user-data" $R1
    ${IfNot} ${Errors}
      StrCpy $R2 "1"
    ${Else}
      MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "${DELETE_DATA_PROMPT}" /SD IDNO IDNO +2
      StrCpy $R2 "1"
    ${EndIf}
  ${EndIf}
  ${If} $R2 == "1"
    DetailPrint "Deleting the user's Trunkr data"
    ClearErrors
    ExecWait '"$INSTDIR\${APP_EXECUTABLE_FILENAME}" --delete-user-data' $R0
    ${If} ${Errors}
    ${OrIf} $R0 != 0
      DetailPrint "Not all user data deleted: $R0"
      MessageBox MB_OK|MB_ICONEXCLAMATION "${DELETE_DATA_FAILED}" /SD IDOK
    ${EndIf}
  ${ElseIfNot} ${isUpdated}
    DetailPrint "Ending the agents and terminals that still run"
    ExecWait '"$INSTDIR\${APP_EXECUTABLE_FILENAME}" --end-kept-terminals'
    ClearErrors
  ${EndIf}
  ; The setups an install and the updater keep are nobody's data. Not with an administrator's rights,
  ; which an install for all users has here: any program of the user can have made a link of the folder.
  ${IfNot} ${isUpdated}
  ${AndIf} $installMode == "CurrentUser"
    !insertmacro nothingToFinish
    Delete "$LOCALAPPDATA\${APP_PACKAGE_NAME}-updater\installer.exe"
    Delete "$LOCALAPPDATA\${APP_PACKAGE_NAME}-updater\pending\*.exe"
    Delete "$LOCALAPPDATA\${APP_PACKAGE_NAME}-updater\pending\*.part"
    RMDir "$LOCALAPPDATA\${APP_PACKAGE_NAME}-updater\pending"
    RMDir "$LOCALAPPDATA\${APP_PACKAGE_NAME}-updater"
    ClearErrors
  ${EndIf}
!macroend
