// Run the original calculations without Electron or a DOM.
const fs = require('node:fs');
const vm = require('node:vm');
const source = fs.readFileSync(require.resolve('../../../optimizer-ui.js'), 'utf8');
const sample = require('./optimizer-pc.json');
const evaluate = vm.runInNewContext(
  source.slice(source.indexOf('const PRESET'), source.indexOf('const TW')) +
    source.slice(source.indexOf('function gpuInfo'), source.indexOf('function tips')) +
    `(s => {
    const a = analyze(s);
    return {tiers:[a.tier,a.gpu.t,a.ct,a.rt], best:a.gpu.g.name, plans:['quality','balanced','fps'].map(goal => {
      const rows = recs(a, goal);
      return { rows:rows.map(([k,v]) => [k,v]), cfg:rows.cfg };
    })};
  })`
);
const cases = [sample, { ...sample, gpus: [] }];
for (const name of [
  'RTX 2080',
  'RTX 3060 Ti',
  'RTX 4070 Super Laptop',
  'RTX 5090',
  'GTX 960',
  'GTX 1070',
  'GTX 1650',
  'Radeon RX 580',
  'Radeon RX 5700 XT',
  'RX 6600',
  'AMD RX 7900',
  'Radeon RX 9070 XT',
  'Intel Arc A770',
  'Arc B580',
  'Intel Arc Graphics',
  'AMD Radeon 780M',
  'Radeon 680M',
  'Intel UHD Graphics',
  'Other'
]) {
  for (const [cores, threads, gb, vram, h, hz] of [
    [2, 4, 4, 1, 720, 60],
    [6, 8, 12, 4, 1080, 75],
    [8, 16, 24, 8, 1440, 144],
    [16, 32, 64, 16, 2160, 240],
    [16, 32, 6, 6, 0, 0]
  ]) {
    cases.push({
      cpu: { cores, threads },
      ram: { gb },
      gpus: [
        { name: 'Virtual Display', vram: 32, w: h * 2, h, hz },
        { name, vram }
      ]
    });
  }
}
process.stdout.write(JSON.stringify(cases.map(s => [s, evaluate(s)])));
