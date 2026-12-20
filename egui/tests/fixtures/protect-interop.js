'use strict';
// Drives the Electron app's data protection (secure-store.js and keystore.js) from plain Node, so the Rust tests can
// swap encrypted files and key files with it. Windows protection (safeStorage) is reported as unavailable, so the keys
// are kept "plain" or, with ZU_PROTECT_PASSWORD set, locked with that password.
//
//   node protect-interop.js write <dir> <file> <text>   save <text> to <dir>/<file> as the Electron app does
//   node protect-interop.js read <dir> <file>           read <dir>/<file> as the Electron app does
//   node protect-interop.js use-password <dir>          lock the keys in <dir> with ZU_PROTECT_PASSWORD
//   node protect-interop.js status <dir>                print which mode the keys are in
const path = require('path');
const secure = require('../../../secure-store');

const password = process.env.ZU_PROTECT_PASSWORD;

async function open(dir) {
  const handlers = {};
  secure.register(
    { on: () => {} },
    { handle: (name, fn) => (handlers[name] = fn) },
    {
      app: { getPath: () => dir, on: () => {} },
      safeStorage: { isEncryptionAvailable: () => false },
      trusted: () => true,
      isLocked: () => false
    }
  );
  if (secure.passwordMode() && !(await handlers['store:status']()).on) {
    if (!password || !(await secure.unlockWithPassword(password))) throw new Error('the Electron app refused the password');
  }
  return handlers;
}

async function main() {
  const [command, dir, file, text] = process.argv.slice(2);
  if (!dir) throw new Error('usage: node protect-interop.js write|read|use-password|status <dir> [file] [text]');
  const handlers = await open(dir);
  if (command === 'write') {
    secure.writeTextSync(path.join(dir, file), text);
    process.stdout.write(JSON.stringify({ ok: true }));
  } else if (command === 'read') {
    process.stdout.write(JSON.stringify({ text: secure.readTextSync(path.join(dir, file)) }));
  } else if (command === 'use-password') {
    const r = await secure.usePassword(password);
    if (!r.ok) throw new Error(r.error);
    process.stdout.write(JSON.stringify({ ok: true }));
  } else if (command === 'status') {
    process.stdout.write(JSON.stringify(await handlers['store:status']()));
  } else {
    throw new Error('unknown command: ' + command);
  }
}

main().catch(err => {
  process.stderr.write(String((err && err.message) || err) + '\n');
  process.exit(1);
});
