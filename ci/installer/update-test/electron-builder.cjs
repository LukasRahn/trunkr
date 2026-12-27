// The real installer (../electron-builder.yml) under an identity of its own, for run.mjs: another
// appId, and with it another uninstall entry, another product name and folder, no shortcuts, and
// nothing compressed, so run.mjs can read in the built setup which entries it knows.
const { readFileSync } = require('node:fs')
const { join } = require('node:path')
const { load } = require('js-yaml')

const real = load(readFileSync(join(__dirname, '..', 'electron-builder.yml'), 'utf8'))

module.exports = {
  ...real,
  appId: 'dev.trunkr.app.e2e',
  productName: 'TrunkrE2E',
  // The name is the folder in %LOCALAPPDATA% where a setup keeps a copy of itself.
  extraMetadata: { name: 'trunkr-e2e', version: process.env.UPDATE_TEST_VERSION },
  compression: 'store',
  directories: { ...real.directories, output: process.env.UPDATE_TEST_DIST },
  win: { ...real.win, artifactName: 'Trunkr-${version}-setup.${ext}' },
  nsis: {
    ...real.nsis,
    include: join(__dirname, 'installer.nsh'),
    createDesktopShortcut: false,
    createStartMenuShortcut: false,
  },
}
