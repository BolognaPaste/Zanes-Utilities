// Loopback only. This fixture echoes bytes and holds files in memory. It never executes commands.
const { Server, utils } = require('ssh2');
const status = utils.sftp.STATUS_CODE;
const keys = utils.generateKeyPairSync('ed25519');
const login = utils.generateKeyPairSync('ed25519', { passphrase: 'example', cipher: 'aes256-ctr', rounds: 2 });
const publicKey = utils.parseKey(login.public);
require('fs').writeFileSync(process.argv[2], login.private, { flag: 'wx' });
const files = new Map([['/sample.txt', Buffer.from('fixture contents')]]);
const server = new Server({ hostKeys: [keys.private] }, client => {
  client.on('error', () => {});
  client.on('authentication', ctx => {
    if (ctx.method === 'password' && ctx.username === 'fixture' && ctx.password === 'example') ctx.accept();
    else if (
      ctx.method === 'publickey' &&
      ctx.username === 'testkey' &&
      publicKey.getPublicSSH().equals(ctx.key.data) &&
      (!ctx.signature || publicKey.verify(ctx.blob, ctx.signature) === true)
    )
      ctx.accept();
    else if (ctx.method === 'keyboard-interactive' && ctx.username === 'challenge') {
      ctx.prompt([{ prompt: 'Example input', echo: false }], answers => (answers[0] === 'answer' ? ctx.accept() : ctx.reject()));
    } else ctx.reject(['password', 'publickey', 'keyboard-interactive']);
  });
  client.on('ready', () =>
    client.on('session', accept => {
      const session = accept();
      session.on('pty', yes => yes());
      session.on('window-change', yes => yes?.());
      session.on('shell', yes => {
        const stream = yes();
        stream.on('data', data => stream.write(data));
      });
      session.on('sftp', yes => {
        const s = yes();
        const attrs = data => ({ mode: 0o100644, size: data.length, uid: 0, gid: 0, atime: 1, mtime: 1 });
        const ok = id => s.status(id, status.OK);
        const missing = id => s.status(id, status.NO_SUCH_FILE);
        let listed = false;
        s.on('REALPATH', id => s.name(id, [{ filename: '/', longname: '/', attrs: { mode: 0o40755 } }]));
        s.on('OPENDIR', id => s.handle(id, Buffer.from('/')));
        s.on('READDIR', id => {
          if (listed) return s.status(id, status.EOF);
          listed = true;
          s.name(
            id,
            Array.from(files, ([path, b]) => ({ filename: path.slice(1), longname: path.slice(1), attrs: attrs(b) }))
          );
        });
        s.on('LSTAT', (id, path) => (files.has(path) ? s.attrs(id, attrs(files.get(path))) : missing(id)));
        s.on('OPEN', (id, path, flags) => {
          if (flags & utils.sftp.OPEN_MODE.CREAT) files.set(path, Buffer.alloc(0));
          if (files.has(path)) s.handle(id, Buffer.from(path));
          else missing(id);
        });
        s.on('READ', (id, h, offset, length) => {
          const data = files.get(h.toString()).subarray(offset, offset + length);
          if (data.length) s.data(id, data);
          else s.status(id, status.EOF);
        });
        s.on('WRITE', (id, h, offset, data) => {
          const path = h.toString();
          files.set(path, Buffer.concat([files.get(path).subarray(0, offset), data]));
          ok(id);
        });
        s.on('CLOSE', ok);
        s.on('RENAME', (id, a, b) => {
          files.set(b, files.get(a));
          files.delete(a);
          ok(id);
        });
        s.on('REMOVE', (id, path) => {
          files.delete(path);
          ok(id);
        });
      });
    })
  );
});
server.listen(0, '127.0.0.1', () => console.log(server.address().port));
process.stdin.resume();
process.stdin.on('end', () => process.exit(0));
setTimeout(() => process.exit(1), 60000).unref();
