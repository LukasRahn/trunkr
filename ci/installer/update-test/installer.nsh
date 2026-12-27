; The real installer's include for the setups of the update test (run.mjs), which must never touch an
; app that is installed on this PC: the older app they look for has an entry nobody has.
!define OLDER_APP_KEY "trunkr-e2e-older"
; What only one version has, by which the test tells them apart.
!define TEST_FILE "only-${VERSION}.txt"
!include "${__FILEDIR__}\..\build\installer.nsh"
!if "${OLDER_APP_KEY}" != "trunkr-e2e-older"
  !error "this setup knows the real older app"
!endif
!if "${APP_ID}" != "dev.trunkr.app.e2e"
  !error "this setup has the real app's identity"
!endif
