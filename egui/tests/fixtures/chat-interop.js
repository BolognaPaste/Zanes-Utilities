'use strict';
// Drives the Electron app's chat code (chat-core.js, chat-server.js and chat-remote.js) from plain Node, so the Rust
// tests can swap state files with it and join each other's servers. Data protection is left out: files are read and
// written as plain text.
//
//   node chat-interop.js state <file>                 make a chat state with Electron's code and save it to <file>
//   node chat-interop.js rewrite <in> <out>           load <in> with Electron's code and save it again to <out>
//   node chat-interop.js check <file> <password>      load <file>; print the snapshot and whether <password> lets someone join
//   node chat-interop.js client <address> <password>  join a server with Electron's client, chat a little, print what happened
//   node chat-interop.js server <dir> <password>      run Electron's server; print its port, then on any input print the
//                                                     messages in #general and stop
const fs = require('fs');
const path = require('path');
const secure = require('../../../secure-store');

secure.readTextSync = file => fs.readFileSync(file, 'utf8');
secure.writeTextSync = (file, text) => {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, text);
};

const { ChatHub, HOST } = require('../../../chat-core');
const { ChatServer } = require('../../../chat-server');
const { RemoteClient } = require('../../../chat-remote');

const out = v => process.stdout.write(JSON.stringify(v) + '\n');
const sleep = ms => new Promise(r => setTimeout(r, ms));

async function main() {
  const [command, a, b] = process.argv.slice(2);
  if (command === 'state') {
    const hub = new ChatHub(a);
    hub.setServerName('Node ’s place');
    hub.setHostName('Nora');
    hub.setPassword('hunter22');
    hub.setNet(9123, true, false);
    const dev = hub.addChannel('Dev Talk', 'All about "code" \\ and more');
    const ann = hub.join({ name: 'Ann', password: 'hunter22', recover: 'b'.repeat(32) }, '10.0.0.1').me.id;
    hub.join({ name: 'Ben éè', password: 'hunter22' }, '10.0.0.2');
    hub.send(HOST, 'general', 'hello\nworld \u{1F600} <b>&amp;</b>');
    hub.send(ann, dev, 'tab\there, quote " and backslash \\ and   line');
    hub.send(HOST, 'off-topic', 'x'.repeat(50));
    hub.flush();
    out({ ok: true });
  } else if (command === 'rewrite') {
    const hub = new ChatHub(a);
    hub.file = b;
    hub.flush();
    out({ ok: true });
  } else if (command === 'check') {
    const hub = new ChatHub(a);
    const snap = hub.snapshot(HOST);
    let joined = false;
    try {
      joined = !!hub.join({ name: 'Checker', password: b }, '127.0.0.9').token;
    } catch {}
    out({ snap, joined, history: hub.history('general').messages.map(m => m.text) });
  } else if (command === 'client') {
    const events = [];
    const remote = new RemoteClient(
      ev => events.push(ev),
      path.join(require('os').tmpdir(), 'zu-chat-node-client-' + process.pid, 'remote.json')
    );
    const r = await remote.join(a, 'Nodey', b);
    const snap = await remote.snapshot();
    const before = await remote.history('general');
    await remote.send('general', 'hello from node');
    const deadline = Date.now() + 10000;
    while (!events.some(e => e.t === 'message' && e.msg.text === 'hello from node') && Date.now() < deadline) await sleep(50);
    const after = await remote.history('general');
    const mine = after.messages.find(m => m.text === 'hello from node');
    let refused = '';
    const host = before.messages.find(m => m.uid === 'host');
    if (host) {
      try {
        await remote.remove('general', host.id);
      } catch (e) {
        refused = e.message;
      }
    }
    remote.leave();
    out({
      server: r.name,
      me: snap.me,
      channels: snap.channels.map(c => c.name),
      before: before.messages.map(m => m.text),
      sawOwnMessage: events.some(e => e.t === 'message' && e.msg.text === 'hello from node'),
      mineId: mine ? mine.id : null,
      refused
    });
    // The client's last long poll would keep Node running until the server answers it.
    process.exit(0);
  } else if (command === 'server') {
    const hub = new ChatHub(path.join(a, 'state.json'));
    hub.setPassword(b);
    hub.send(HOST, 'general', 'welcome from the node host');
    const server = new ChatServer(hub, { root: path.join(__dirname, '..', '..', '..') });
    await server.start(0, false);
    out({ port: server.srv.address().port });
    process.stdin.once('data', () => {
      out({ general: hub.history('general').messages.map(m => ({ text: m.text, name: m.name })) });
      server.stop();
      process.exit(0);
    });
  } else {
    throw new Error('unknown command: ' + command);
  }
}

main().catch(err => {
  process.stderr.write(String((err && err.stack) || err) + '\n');
  process.exit(1);
});
