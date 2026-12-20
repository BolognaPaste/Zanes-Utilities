'use strict';
// Drives the Electron app's vault code (vault-ipc.js) from plain Node, so the Rust tests can swap vault files with it.
// The password comes from the ZU_VAULT_PASSWORD environment variable.
//
//   node vault-interop.js make <vault> <file or folder>...   create a vault and add the items
//   node vault-interop.js read <vault> <outDir>               open a vault, extract everything, print the file list as JSON
const vault = require('../../../vault-ipc');

function harness() {
  const handlers = {};
  const ipcMain = {
    handle: (channel, fn) => {
      handlers[channel] = fn;
    }
  };
  const queue = { save: [], open: [] };
  const dialog = {
    showSaveDialog: async () => queue.save.shift(),
    showOpenDialog: async () => queue.open.shift(),
    showMessageBox: async () => ({ response: 1 })
  };
  vault.register(ipcMain, () => null, { dialog });
  const call = async (channel, request) => {
    const result = await handlers[channel]({}, request);
    if (!result || result.ok === false) throw new Error(channel + ': ' + ((result && result.error) || 'failed'));
    return result.data;
  };
  return { call, queue };
}

async function main() {
  const [command, file, ...rest] = process.argv.slice(2);
  const password = process.env.ZU_VAULT_PASSWORD;
  if (!password || !file) throw new Error('usage: ZU_VAULT_PASSWORD=... node vault-interop.js make|read <vault> ...');
  const { call, queue } = harness();

  if (command === 'make') {
    queue.save.push({ canceled: false, filePath: file });
    await call('vlt:create', { password });
    queue.open.push({ canceled: false, filePaths: rest });
    const added = await call('vlt:add', { kind: 'files' });
    await call('vlt:lock');
    process.stdout.write(JSON.stringify({ added: added.added, failed: added.failed }));
  } else if (command === 'read') {
    queue.open.push({ canceled: false, filePaths: [file] });
    await call('vlt:pick');
    const opened = await call('vlt:open', { file, password });
    queue.open.push({ canceled: false, filePaths: [rest[0]] });
    const extracted = await call('vlt:extract', { ids: opened.files.map(f => f.id) });
    await call('vlt:lock');
    const files = opened.files.map(({ name, size, mtime }) => ({ name, size, mtime }));
    process.stdout.write(JSON.stringify({ files, count: extracted.count, failed: extracted.failed }));
  } else {
    throw new Error('unknown command: ' + command);
  }
}

main().catch(err => {
  process.stderr.write(String((err && err.message) || err) + '\n');
  process.exit(1);
});
