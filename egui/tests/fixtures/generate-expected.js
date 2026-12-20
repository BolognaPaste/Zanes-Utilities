'use strict';
// Records what the Electron app's JavaScript crash analyzer (crash-core.js + xml-deep.js) returns for every fixture
// in this folder, as expected.json. The Rust port must reproduce it (tests/golden.rs).
// Run from the repo root while the Electron app still exists:  node egui/tests/fixtures/generate-expected.js
const fs = require('fs');
const path = require('path');
const { launch } = require('../../../tests/e2e/helpers');
const dump = require('../../../test/helpers/minidump');

const dir = __dirname;
const write = (name, bytes) => fs.writeFileSync(path.join(dir, name), bytes);

// Binary fixtures are built here so they can be rebuilt; the text fixtures are written by hand.
const game = { name: 'D:\\Games\\StarRunner\\StarRunner.exe', base: 0x7ff600000000n, size: 0x2000000 };
const system = { name: 'C:\\Windows\\System32\\ntdll.dll', base: 0x7ffb10000000n, size: 0x200000 };
const overlay = { name: 'C:\\Program Files (x86)\\Steam\\GameOverlayRenderer64.dll', base: 0x7ffb20000000n, size: 0x100000 };
const anticheat = { name: 'C:\\Games\\StarRunner\\EasyAntiCheat\\EasyAntiCheat_x64.dll', base: 0x7ffb30000000n, size: 0x100000 };
const nvidia = { name: 'C:\\Windows\\System32\\DriverStore\\nvwgf2umx.dll', base: 0x7ffa00000000n, size: 0x4000000 };
write('dump-null-read-in-game.dmp', dump.build({ addr: 0x7ff600123456n, params: [0n, 0x18n], mods: [game, system, overlay, anticheat] }));
write(
  'dump-write-in-nvidia.dmp',
  dump.build({ addr: 0x7ffa00001000n, params: [1n, 0x7ffa12345678n], mods: [game, nvidia, overlay, overlay] })
);
write('dump-dep-outside-modules.dmp', dump.build({ addr: 0x1234n, params: [8n, 0x1234n], mods: [game, system] }));
write(
  'dump-runtime-stack-overflow.dmp',
  dump.build({ code: 0xc00000fd, addr: 0x7ffb10001234n, params: [], mods: [game, system], arch: 12 })
);
write(
  'dump-unknown-code-x86.dmp',
  dump.build({ code: 0xdeadbeef, addr: 0x401000n, params: [], ts: 0, mods: [], arch: 0, os: [6, 1, 7601] })
);
write('dump-truncated.dmp', dump.build({ mods: [game, system] }).subarray(0, 90));
write('kernel.dmp', Buffer.concat([Buffer.from('PAGEDU64', 'latin1'), Buffer.alloc(120)]));
write('data.bin', Buffer.concat([Buffer.from('RIFF', 'latin1'), Buffer.alloc(60), Buffer.from('WAVEfmt ', 'latin1')]));
write('wide.txt', Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(fs.readFileSync(path.join(dir, 'game.txt'), 'utf8'), 'utf16le')]));
write('empty.txt', Buffer.alloc(0));

(async () => {
  const names = fs
    .readdirSync(dir)
    .filter(n => !n.endsWith('.js') && !n.endsWith('.json'))
    .sort();
  const { page, close } = await launch();
  const expected = {};
  try {
    // Opening the tool loads xml-deep.js, which defines window.anXml.
    const group = page.locator('nav details.ng:has(.nv[data-p="crash"])');
    if ((await group.count()) && !(await group.evaluate(d => d.open))) await group.locator('summary').click();
    await page.click('.nv[data-p="crash"]');
    await page.waitForFunction(() => typeof window.anXml === 'function');
    for (const name of names) {
      const bytes = [...fs.readFileSync(path.join(dir, name))];
      expected[name] = await page.evaluate(
        async ({ name, bytes }) => {
          let r = await scanFile(new File([new Uint8Array(bytes)], name));
          if (r.xml !== undefined) r = window.anXml(name, r.xml);
          const div = document.createElement('div');
          div.innerHTML = r.html || '';
          const rows = title => {
            const h = [...div.querySelectorAll('h3')].find(x => x.textContent === title);
            let el = h && h.nextElementSibling;
            while (el && !el.querySelector('table')) el = el.nextElementSibling;
            return el ? [...el.querySelectorAll('tr')].slice(1).map(tr => [...tr.children].map(td => td.textContent)) : [];
          };
          return {
            err: r.err || null,
            findings: r.findings.map(f => ({ s: f.s, t: f.t, w: f.w, x: f.x, e: f.e || null })),
            facts: r.facts,
            key: r.key || [],
            mods: r.mods || [],
            stack: rows('Call stack'),
            timeline: rows('Event timeline'),
            tree: [...div.querySelectorAll('.xt summary, .xt .xt-l')].map(e => e.textContent),
            treeTruncated: !!div.querySelector('.xt > p.fx')
          };
        },
        { name, bytes }
      );
    }
  } finally {
    await close();
  }
  fs.writeFileSync(path.join(dir, 'expected.json'), JSON.stringify(expected, null, 1) + '\n');
  console.log('wrote expected.json for ' + names.length + ' fixtures: ' + names.join(', '));
})();
