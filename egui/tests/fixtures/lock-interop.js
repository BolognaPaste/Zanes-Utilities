'use strict';
// Drives the Electron app's app-lock code (lock-ipc.js) from plain Node, so the Rust tests can swap password files
// with it. The password comes from the ZU_LOCK_PASSWORD environment variable.
//
//   node lock-interop.js write <file> <N>   hash the password with scrypt cost N and save it as the Electron app does
//   node lock-interop.js check <file>       load the file as the Electron app does and check the password against it
const { randomBytes } = require('crypto');
const lock = require('../../../lock-ipc')._test;

async function main() {
  const [command, file, n] = process.argv.slice(2);
  const password = process.env.ZU_LOCK_PASSWORD;
  if (password === undefined || !file) throw new Error('usage: ZU_LOCK_PASSWORD=... node lock-interop.js write|check <file> [N]');

  if (command === 'write') {
    const salt = randomBytes(16);
    const cfg = { salt: salt.toString('hex'), N: Number(n), r: 8, p: 1, auto: 15 };
    cfg.hash = (await lock.derive(password, salt, cfg)).toString('hex');
    lock.save(file, cfg);
    process.stdout.write(JSON.stringify({ ok: true }));
  } else if (command === 'check') {
    const cfg = lock.load(file);
    if (!cfg) throw new Error('the Electron app refused the file');
    lock.setState(cfg);
    const result = await lock.check(password);
    process.stdout.write(JSON.stringify({ ok: result.ok, auto: cfg.auto, N: cfg.N }));
  } else {
    throw new Error('unknown command: ' + command);
  }
}

main().catch(err => {
  process.stderr.write(String((err && err.message) || err) + '\n');
  process.exit(1);
});
