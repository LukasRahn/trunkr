# The update test

An installed Trunkr updates itself to the next version, on a Windows PC, with real setups and the real
app. One command, about two minutes and two debug builds:

```
npm ci --prefix ci/installer
node ci/installer/update-test/run.mjs
```

`run.mjs build` and `run.mjs play` do one half each. The pictures and logs of each start are in
`target/update-test/out`.

## What it plays

It builds and packs 0.0.1 and 0.0.2, makes a key pair for this run and a feed on 127.0.0.1, and installs
0.0.1. A script in the app's window does what a user does; a `ping` in a terminal shows whether the
terminal runs on.

1. An update signed with another key is refused, and its setup is not even downloaded.
2. A setup with one other byte is refused. Once the feed has the right one, "Check now" finds it, and
   closing the window installs it: 0.0.2 is there with nothing of 0.0.1 beside it, one uninstall entry,
   the data as before, the same `ping` in the same terminal.
3. 0.0.2 shows that terminal again. A setup that is altered on the PC after its download is not started.
4. An uninstall while the app is open ends the app and its terminals and keeps the data.
5. Installed again, everything is there. An uninstall with `--delete-user-data` leaves none of the app's
   folders, and does not touch the user's own.

It stops at the question "Restart & update?" and answers "Later": after "Restart & update" the setup
starts the app through Explorer, outside of the made-up home. Try that on a machine that is thrown
away afterwards.

## Why it is safe beside an installed Trunkr

- The setups are the real ones (`../electron-builder.yml`, `../build/installer.nsh`) under an identity of
  their own: another app id and so another uninstall entry, another name and folder, no shortcuts, and an
  older app to replace that nobody has.
- No setup is started before `run.mjs` has read in it that it names its own entries and none of the real
  ones. They are packed without compression for that.
- The app and the setups work in a made-up home in `target/update-test`, and reach only 127.0.0.1.
- The uninstall entries and the folders of the apps that are installed are compared before and after.

The app's window does open on the screen. No other program is touched.
