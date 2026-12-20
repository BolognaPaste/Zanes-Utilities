#!/usr/bin/env node
// agent-monitor: a live terminal dashboard for Claude Code workflows, agents and usage.
// Zero dependencies. Reads ~/.claude (projects/*, sessions/*) read-only.
// Keys: ↑/↓ or j/k pick workflow · PgUp/PgDn scroll agents · r rescan · q quit
'use strict';

const fs = require('fs');
const path = require('path');
const os = require('os');

const CLAUDE = process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude');
const PROJECTS = path.join(CLAUDE, 'projects');
const SESSIONS = path.join(CLAUDE, 'sessions');
const TICK_MS = 1000;
const SCAN_MS = 3000;
const BLOCK_MS = 5 * 3600 * 1000;

// ── palette (24-bit) ────────────────────────────────────────────────────────
const rgb = (h) => { const n = parseInt(h.slice(1), 16); return [n >> 16, (n >> 8) & 255, n & 255]; };
const fg = (h) => `\x1b[38;2;${rgb(h).join(';')}m`;
const bg = (h) => `\x1b[48;2;${rgb(h).join(';')}m`;
const C = {
  bg: '#0b0f17', panel: '#0e1420', border: '#24324a', title: '#5eead4', dim: '#5b6b85', text: '#c9d4e5',
  hi: '#ffffff', cyan: '#22d3ee', mag: '#e879f9', green: '#4ade80', yellow: '#facc15', red: '#f87171',
  blue: '#60a5fa', orange: '#fb923c', sel: '#16233a',
};
const BOLD = '\x1b[1m';

// ── screen buffer ───────────────────────────────────────────────────────────
class Screen {
  constructor(w, h) { this.w = w; this.h = h; this.ch = []; this.st = []; for (let y = 0; y < h; y++) { this.ch.push(Array(w).fill(' ')); this.st.push(Array(w).fill(fg(C.text) + bg(C.bg))); } }
  put(x, y, s, style, maxW) {
    if (y < 0 || y >= this.h) return 0;
    const chars = Array.from(String(s));
    let lim = Math.min(chars.length, maxW == null ? Infinity : Math.max(0, maxW));
    if (maxW != null && chars.length > lim && lim > 0) { chars[lim - 1] = '…'; }
    let i = 0;
    for (; i < lim; i++) { const cx = x + i; if (cx < 0) continue; if (cx >= this.w) break; this.ch[y][cx] = chars[i]; this.st[y][cx] = style; }
    return i;
  }
  fill(x, y, w, h, style) { for (let j = y; j < y + h; j++) this.put(x, j, ' '.repeat(Math.max(0, w)), style); }
  flush() {
    let out = '\x1b[H';
    for (let y = 0; y < this.h; y++) {
      let last = '';
      for (let x = 0; x < this.w; x++) { const s = this.st[y][x]; if (s !== last) { out += '\x1b[0m' + s; last = s; } out += this.ch[y][x]; }
      if (y < this.h - 1) out += '\r\n';
    }
    process.stdout.write(out + '\x1b[0m');
  }
}

const S = (f, b = C.panel, extra = '') => fg(f) + bg(b) + extra;

function box(scr, x, y, w, h, title, accent = C.cyan, subtitle = '') {
  const b = S(C.border), t = S(accent, C.panel, BOLD);
  scr.fill(x, y, w, h, S(C.text));
  scr.put(x, y, '╭' + '─'.repeat(w - 2) + '╮', b);
  for (let j = 1; j < h - 1; j++) { scr.put(x, y + j, '│', b); scr.put(x + w - 1, y + j, '│', b); }
  scr.put(x, y + h - 1, '╰' + '─'.repeat(w - 2) + '╯', b);
  if (title) { scr.put(x + 2, y, '┤', b); const n = scr.put(x + 3, y, ` ${title} `, t, w - 8); scr.put(x + 3 + n, y, '├', b); }
  if (subtitle) { const s = ` ${subtitle} `; scr.put(x + w - 2 - Array.from(s).length, y, s, S(C.dim), w - 10); }
}

function bar(scr, x, y, w, frac, colA, colB) {
  frac = Math.max(0, Math.min(1, frac || 0));
  const full = frac * w;
  for (let i = 0; i < w; i++) {
    const on = i < Math.floor(full); const part = !on && i < full;
    const c = mix(colA, colB, w <= 1 ? 0 : i / (w - 1));
    if (on) scr.put(x + i, y, '█', S(c));
    else if (part) scr.put(x + i, y, '▌', S(c));
    else scr.put(x + i, y, '·', S(C.border));
  }
}
function mix(a, b, t) { const A = rgb(a), B = rgb(b); return '#' + A.map((v, i) => Math.round(v + (B[i] - v) * t).toString(16).padStart(2, '0')).join(''); }

const SPARK = '▁▂▃▄▅▆▇█';
function spark(scr, x, y, vals, colA, colB) {
  const max = Math.max(1, ...vals);
  vals.forEach((v, i) => { const k = v <= 0 ? -1 : Math.min(7, Math.floor((v / max) * 7.999)); scr.put(x + i, y, k < 0 ? '·' : SPARK[k], S(k < 0 ? C.border : mix(colA, colB, k / 7))); });
}

// ── formatting ──────────────────────────────────────────────────────────────
const fmtN = (n) => n >= 1e9 ? (n / 1e9).toFixed(2) + 'B' : n >= 1e6 ? (n / 1e6).toFixed(1) + 'M' : n >= 1e3 ? (n / 1e3).toFixed(1) + 'k' : String(Math.round(n));
function fmtAgo(ms) { const s = Math.max(0, Math.round(ms / 1000)); if (s < 60) return s + 's'; const m = Math.floor(s / 60); if (m < 60) return m + 'm'; const h = Math.floor(m / 60); if (h < 48) return h + 'h' + String(m % 60).padStart(2, '0'); return Math.floor(h / 24) + 'd'; }
function fmtDur(ms) { const m = Math.max(0, Math.round(ms / 60000)); return Math.floor(m / 60) + 'h ' + String(m % 60).padStart(2, '0') + 'm'; }
const shortModel = (m) => !m ? '?' : m.replace(/^claude-/, '').replace(/-(\d+)-(\d+).*$/, ' $1.$2').replace(/-\d{8}$/, '');
const oneLine = (s) => String(s || '').replace(/\s+/g, ' ').trim();

// ── incremental jsonl reader ────────────────────────────────────────────────
const fileState = new Map(); // file -> {off, rest, usage:{in,out,cr,cw}, lastTs}
const seenMsg = new Set();
const usageEvents = []; // {t, model, in, out, cr, cw}
let latestLimit = null; // {resetsAt, type, status, t}

function readNew(file, onLine) {
  let st; try { st = fs.statSync(file); } catch { return null; }
  let fsx = fileState.get(file);
  if (!fsx || st.size < fsx.off) { fsx = { off: 0, rest: '', usage: { in: 0, out: 0, cr: 0, cw: 0 }, mtime: 0, first: 0, msgs: new Map(), tools: {}, calls: 0 }; fileState.set(file, fsx); }
  fsx.mtime = st.mtimeMs;
  if (st.size === fsx.off) return fsx;
  const fd = fs.openSync(file, 'r');
  try {
    const CH = 4 << 20;
    while (fsx.off < st.size) {
      const len = Math.min(CH, st.size - fsx.off); const buf = Buffer.alloc(len);
      fs.readSync(fd, buf, 0, len, fsx.off); fsx.off += len;
      const txt = fsx.rest + buf.toString('utf8'); const lines = txt.split('\n'); fsx.rest = lines.pop();
      for (const ln of lines) if (ln) onLine(ln, fsx);
    }
  } finally { fs.closeSync(fd); }
  return fsx;
}

function onUsageLine(ln, fsx) {
  if (ln.includes('"isApiErrorMessage":true') && ln.includes('"quotaLimits"')) {
    try { const o = JSON.parse(ln); const q = o.quotaLimits; const t = Date.parse(o.timestamp) || 0;
      if (q && q.resetsAt && (!latestLimit || t > latestLimit.t)) latestLimit = { resetsAt: q.resetsAt * 1000, type: q.rateLimitType, status: q.status, t }; } catch {}
  }
  if (!fsx.first) { const ts = /"timestamp":"([^"]+)"/.exec(ln); if (ts) fsx.first = Date.parse(ts[1]) || 0; }
  if (!ln.includes('"usage"') || !ln.includes('"assistant"')) return;
  let o; try { o = JSON.parse(ln); } catch { return; }
  const m = o.message; if (o.type !== 'assistant' || !m || !m.usage || m.model === '<synthetic>') return;
  const key = (m.id || '') + ':' + (o.requestId || '');
  const u = m.usage; const e = { t: Date.parse(o.timestamp) || 0, model: m.model, in: u.input_tokens || 0, out: u.output_tokens || 0, cr: u.cache_read_input_tokens || 0, cw: u.cache_creation_input_tokens || 0 };
  if (m.model) fsx.model = m.model;
  // One message is written as several lines (one per content block), each repeating its usage: keep the latest per message.
  if (fsx.msgs) {
    fsx.msgs.set(key, e);
    let i = 0, ou = 0, cr = 0, cw = 0; for (const x of fsx.msgs.values()) { i += x.in; ou += x.out; cr += x.cr; cw += x.cw; }
    fsx.usage = { in: i, out: ou, cr, cw };
    if (Array.isArray(m.content)) for (const c of m.content) if (c && c.type === 'tool_use') { fsx.calls++; fsx.tools[c.name] = (fsx.tools[c.name] || 0) + 1; }
  }
  if (seenMsg.has(key)) return; seenMsg.add(key); usageEvents.push(e);
}

function walk(dir, out = []) {
  let ents; try { ents = fs.readdirSync(dir, { withFileTypes: true }); } catch { return out; }
  for (const d of ents) { const p = path.join(dir, d.name); if (d.isDirectory()) walk(p, out); else if (d.name.endsWith('.jsonl') && d.name !== 'journal.jsonl') out.push(p); }
  return out;
}

// ── model of workflows / agents / sessions ──────────────────────────────────
const wfNames = new Map(); // runId -> {name, summary}
const sessionTitles = new Map();
let workflows = []; let liveSessions = [];

function tailText(file, bytes = 96 * 1024) {
  try { const st = fs.statSync(file); const len = Math.min(bytes, st.size); const buf = Buffer.alloc(len); const fd = fs.openSync(file, 'r'); fs.readSync(fd, buf, 0, len, st.size - len); fs.closeSync(fd); return buf.toString('utf8'); } catch { return ''; }
}

function describeTool(name, inp = {}) {
  const pick = inp.description || inp.file_path || inp.pattern || inp.command || inp.query || inp.url || inp.prompt || inp.skill || '';
  let s = oneLine(pick);
  if (inp.file_path) s = path.basename(inp.file_path);
  return `${name}${s ? ': ' + s : ''}`;
}

// The latest few things an agent did, newest first.
function agentActivities(file, max = 4) {
  const out = [];
  const lines = tailText(file).split('\n').reverse();
  for (const ln of lines) {
    if (out.length >= max) break;
    if (!ln.startsWith('{') || !ln.includes('"assistant"')) continue;
    let o; try { o = JSON.parse(ln); } catch { continue; }
    if (o.type !== 'assistant' || !o.message || !Array.isArray(o.message.content)) continue;
    const t = Date.parse(o.timestamp) || 0;
    if (o.isApiErrorMessage) { out.push({ t, kind: 'err', text: oneLine(o.message.content.map((c) => c.text || '').join(' ')) }); continue; }
    const c = o.message.content;
    const tu = [...c].reverse().find((x) => x.type === 'tool_use');
    if (tu) { out.push({ t, kind: 'tool', text: describeTool(tu.name, tu.input) }); continue; }
    const tx = [...c].reverse().find((x) => x.type === 'text' && x.text);
    if (tx) { out.push({ t, kind: 'text', text: oneLine(tx.text) }); continue; }
    if (c.some((x) => x.type === 'thinking') && !out.length) out.push({ t, kind: 'think', text: 'thinking…' });
  }
  return out;
}
const agentActivity = (file) => agentActivities(file, 1)[0] || null;

function readJSON(f) { try { return JSON.parse(fs.readFileSync(f, 'utf8')); } catch { return null; } }
function pidAlive(pid) { try { process.kill(pid, 0); return true; } catch (e) { return e.code === 'EPERM'; } }

function harvestNames(sessionFile) {
  // cheap regex over new lines only (uses its own offset)
  const key = sessionFile + '#names';
  let st = fileState.get(key); let size; try { size = fs.statSync(sessionFile).size; } catch { return; }
  if (!st || size < st.off) { st = { off: 0 }; fileState.set(key, st); }
  if (size === st.off) return;
  const fd = fs.openSync(sessionFile, 'r'); const buf = Buffer.alloc(size - st.off); fs.readSync(fd, buf, 0, buf.length, st.off); fs.closeSync(fd);
  st.off = size;
  const txt = buf.toString('utf8');
  const re = /"workflowName":"([^"]*)","runId":"(wf_[^"]+)"(?:,"summary":"((?:[^"\\]|\\.)*)")?/g; let m;
  while ((m = re.exec(txt))) wfNames.set(m[2], { name: m[1], summary: m[3] ? m[3].replace(/\\n/g, ' ') : '' });
  const re2 = /"runId":"(wf_[^"]+)"[^{}]*?"workflowName":"([^"]*)"/g;
  while ((m = re2.exec(txt))) if (!wfNames.has(m[1])) wfNames.set(m[1], { name: m[2], summary: '' });
}

function scan() {
  const now = Date.now();
  const files = walk(PROJECTS);
  for (const f of files) readNew(f, onUsageLine);

  // live sessions
  liveSessions = [];
  try {
    for (const n of fs.readdirSync(SESSIONS)) {
      if (!n.endsWith('.json')) continue; const s = readJSON(path.join(SESSIONS, n)); if (!s) continue;
      sessionTitles.set(s.sessionId, s.name || '');
      if (pidAlive(s.pid)) liveSessions.push(s);
    }
  } catch {}
  liveSessions.sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0));

  const wfs = [];
  let projDirs = []; try { projDirs = fs.readdirSync(PROJECTS); } catch {}
  for (const p of projDirs) {
    const pdir = path.join(PROJECTS, p); let ents; try { ents = fs.readdirSync(pdir, { withFileTypes: true }); } catch { continue; }
    for (const d of ents) {
      if (!d.isDirectory()) continue;
      const sid = d.name; const sub = path.join(pdir, sid, 'subagents');
      const parent = path.join(pdir, sid + '.jsonl');
      if (!fs.existsSync(sub)) continue;
      harvestNames(parent);
      const ct = readJSON(path.join(pdir, sid, 'custom-title.json'));
      const sTitle = sessionTitles.get(sid) || (ct && (ct.title || ct.customTitle)) || sid.slice(0, 8);
      const project = p.replace(/^[A-Z]--/, '').replace(/-/g, '/');
      // workflow runs
      const wroot = path.join(sub, 'workflows');
      let runs = []; try { runs = fs.readdirSync(wroot); } catch {}
      for (const run of runs) wfs.push(loadRun(path.join(wroot, run), run, sTitle, project, now));
      // plain Agent-tool subagents in this session
      let loose = []; try { loose = fs.readdirSync(sub).filter((n) => /^agent-.*\.jsonl$/.test(n)); } catch {}
      if (loose.length) wfs.push(loadLoose(sub, loose, sid, sTitle, project, now));
    }
  }
  wfs.sort((a, b) => (b.running - a.running) || (b.last - a.last));
  workflows = wfs;
}

// A short readable line for an agent's result: a structured result shows its most telling text field.
function resultText(r) {
  if (typeof r === 'string') return r;
  if (!r || typeof r !== 'object') return String(r);
  for (const k of ['summary', 'verdict', 'status', 'diagnosis', 'title', 'area', 'name']) if (typeof r[k] === 'string' && r[k]) return r[k];
  const s = Object.values(r).find((v) => typeof v === 'string' && v);
  if (s) return s;
  const keys = Object.keys(r); return keys.length ? `{ ${keys.slice(0, 5).join(', ')}${keys.length > 5 ? ', …' : ''} }` : '{}';
}

function agentFromFile(dir, id, journalState, now) {
  const f = path.join(dir, `agent-${id}.jsonl`);
  const meta = readJSON(path.join(dir, `agent-${id}.meta.json`)) || {};
  const fsx = fileState.get(f) || { usage: { in: 0, out: 0, cr: 0, cw: 0 }, mtime: 0, first: 0, msgs: new Map(), tools: {}, calls: 0 };
  let mtime = fsx.mtime; if (!mtime) { try { mtime = fs.statSync(f).mtimeMs; } catch { mtime = 0; } }
  const recent = agentActivities(f, 4);
  const act = recent[0] || null;
  let state = journalState || 'running';
  if (state === 'running' && act && act.kind === 'err') state = 'failed';
  if (state === 'running' && now - mtime > 10 * 60 * 1000) state = 'stale';
  if (meta.finished && state === 'running') state = 'done';
  if (state === 'running' && act && act.kind === 'tool' && /^(SubagentHandback|StructuredOutput)/.test(act.text)) state = 'done';
  return { id, label: meta.description || meta.label || id, phase: meta.workflowPhase || '', type: meta.agentType || '', model: meta.model || fsx.model || meta.pickedEffortModel || '', state, act, recent, last: mtime, usage: fsx.usage,
    start: fsx.first || 0, turns: fsx.msgs ? fsx.msgs.size : 0, calls: fsx.calls || 0, tools: Object.entries(fsx.tools || {}).sort((a, b) => b[1] - a[1]).slice(0, 4) };
}

function loadRun(dir, run, sTitle, project, now) {
  const journal = path.join(dir, 'journal.jsonl'); const byId = new Map(); const order = [];
  let launched = 0;
  try {
    for (const ln of fs.readFileSync(journal, 'utf8').split('\n')) {
      if (!ln) continue; let o; try { o = JSON.parse(ln); } catch { continue; }
      if (o.type === 'launched') launched++;
      if (!o.agentId) continue;
      if (!byId.has(o.agentId)) { order.push(o.agentId); byId.set(o.agentId, { label: o.label, phase: o.phase }); }
      const a = byId.get(o.agentId);
      if (o.label) a.label = o.label; if (o.phase) a.phase = o.phase;
      if (o.type === 'result' && o.result !== undefined) a.result = oneLine(resultText(o.result)).slice(0, 240);
      if (o.type === 'failed') a.error = oneLine(String(o.error || o.message || o.reason || 'failed')).slice(0, 240);
      a.state = o.type === 'started' ? 'running' : o.type === 'result' ? 'done' : o.type === 'failed' ? 'failed' : a.state;
    }
  } catch {}
  // agents present on disk but not in the journal yet
  try { for (const n of fs.readdirSync(dir)) { const m = /^agent-(.+)\.jsonl$/.exec(n); if (m && !byId.has(m[1])) { order.push(m[1]); byId.set(m[1], {}); } } } catch {}
  const agents = order.map((id) => { const j = byId.get(id); const a = agentFromFile(dir, id, j.state, now); if (j.label) a.label = j.label; if (j.phase) a.phase = j.phase; a.result = j.result || ''; a.error = j.error || ''; return a; });
  return summarize({ id: run, kind: 'workflow', name: (wfNames.get(run) || {}).name || 'workflow', summary: (wfNames.get(run) || {}).summary || '', session: sTitle, project, agents, resumes: Math.max(0, launched - 1) });
}

function loadLoose(dir, names, sid, sTitle, project, now) {
  const agents = names.map((n) => agentFromFile(dir, n.slice(6, -6), null, now)).map((a) => {
    if (a.state === 'running' && a.act && a.act.kind === 'text' && now - a.last > 20 * 1000) a.state = 'done';
    return a;
  });
  return summarize({ id: 'agents:' + sid.slice(0, 8), kind: 'agents', name: 'subagents', summary: '', session: sTitle, project, agents, resumes: 0 });
}

function summarize(w) {
  w.phases = [...new Set(w.agents.map((a) => a.phase).filter(Boolean))];
  w.agents.sort((a, b) => rank(a.state) - rank(b.state) || b.last - a.last);
  w.count = { running: 0, done: 0, failed: 0, stale: 0 };
  for (const a of w.agents) w.count[a.state] = (w.count[a.state] || 0) + 1;
  w.running = w.count.running > 0 ? 1 : 0;
  w.last = Math.max(0, ...w.agents.map((a) => a.last));
  w.first = Math.min(...w.agents.map((a) => a.last).filter(Boolean), Date.now());
  w.tokens = w.agents.reduce((s, a) => s + a.usage.in + a.usage.out + a.usage.cr + a.usage.cw, 0);
  w.out = w.agents.reduce((s, a) => s + a.usage.out, 0);
  return w;
}
const rank = (s) => ({ running: 0, stale: 1, failed: 2, done: 3 })[s] ?? 4;

// ── usage maths ─────────────────────────────────────────────────────────────
function usageStats(now) {
  usageEvents.sort((a, b) => a.t - b.t);
  // 5-hour blocks: start at the hour of the first message after the previous block ends
  const blocks = []; let cur = null;
  for (const e of usageEvents) {
    if (!cur || e.t >= cur.end) { const s = new Date(e.t); s.setMinutes(0, 0, 0); cur = { start: +s, end: +s + BLOCK_MS, tok: 0, out: 0, n: 0, last: 0 }; blocks.push(cur); }
    cur.tok += e.in + e.out + e.cr + e.cw; cur.out += e.out; cur.n++; cur.last = e.t;
  }
  const active = cur && now < cur.end ? cur : null;
  const peak = Math.max(1, ...blocks.map((b) => b.tok));
  const day0 = new Date(now); day0.setHours(0, 0, 0, 0);
  const week0 = +day0 - 6 * 864e5;
  const sum = (since) => { const r = { tok: 0, in: 0, out: 0, cr: 0, cw: 0, n: 0, models: {} }; for (const e of usageEvents) if (e.t >= since) { const t = e.in + e.out + e.cr + e.cw; r.tok += t; r.in += e.in; r.out += e.out; r.cr += e.cr; r.cw += e.cw; r.n++; const k = shortModel(e.model); r.models[k] = (r.models[k] || 0) + t; } return r; };
  const hours = Array(48).fill(0); const h0 = now - 48 * 3600e3;
  for (const e of usageEvents) if (e.t >= h0) hours[Math.min(47, Math.floor((e.t - h0) / 3600e3))] += e.out;
  const burn = active && active.n ? active.tok / Math.max(1, (now - active.start) / 60000) : 0;
  return { active, peak, today: sum(+day0), week: sum(week0), hours, burn, blocks: blocks.length };
}

// ── render ──────────────────────────────────────────────────────────────────
let sel = 0; let agentScroll = 0; let lastScan = 0; let frame = 0;
const SPIN = '⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏';
const STATE_STYLE = { running: [C.cyan, '●'], done: [C.green, '✓'], failed: [C.red, '✗'], stale: [C.yellow, '◌'] };

function render() {
  const W = Math.max(60, process.stdout.columns || 120), H = Math.max(20, process.stdout.rows || 40);
  const now = Date.now(); const scr = new Screen(W, H);
  scr.fill(0, 0, W, H, S(C.text, C.bg));

  // header
  const hdr = S(C.hi, C.bg, BOLD);
  scr.put(1, 0, '◆', S(C.mag, C.bg)); scr.put(3, 0, 'AGENT MONITOR', hdr);
  scr.put(17, 0, '· claude code workflows & usage', S(C.dim, C.bg));
  const run = workflows.reduce((s, w) => s + w.count.running, 0);
  const pill = ` ${run ? SPIN[frame % SPIN.length] : '○'} ${run} agent${run === 1 ? '' : 's'} running `;
  const clock = new Date(now).toLocaleTimeString();
  scr.put(W - 2 - clock.length, 0, clock, S(C.dim, C.bg));
  scr.put(W - 4 - clock.length - Array.from(pill).length, 0, pill, S(C.bg, run ? C.cyan : C.border, BOLD));

  const U = usageStats(now);
  const topH = 9; const leftW = Math.max(34, Math.floor(W * 0.36));

  // usage: current block
  const ux = 0, uw = Math.floor(W * 0.5);
  box(scr, ux, 1, uw, topH, 'USAGE · 5h WINDOW', C.mag, U.active ? 'resets ' + new Date(U.active.end).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' }) : 'idle');
  let y = 2;
  if (U.active) {
    const left = U.active.end - now; const el = now - U.active.start;
    scr.put(ux + 2, y, 'tokens', S(C.dim)); scr.put(ux + 11, y, fmtN(U.active.tok), S(C.hi, C.panel, BOLD)); scr.put(ux + 20, y, `out ${fmtN(U.active.out)} · ${U.active.n} calls`, S(C.dim)); y++;
    scr.put(ux + 2, y, 'vs peak', S(C.dim)); bar(scr, ux + 11, y, uw - 20, U.active.tok / U.peak, C.cyan, C.mag); scr.put(ux + uw - 8, y, (100 * U.active.tok / U.peak).toFixed(0).padStart(4) + '%', S(C.text)); y++;
    scr.put(ux + 2, y, 'window', S(C.dim)); bar(scr, ux + 11, y, uw - 20, el / BLOCK_MS, C.blue, C.cyan); scr.put(ux + uw - 8, y, fmtDur(left).padStart(6), S(C.text)); y++;
    scr.put(ux + 2, y, 'burn', S(C.dim)); scr.put(ux + 11, y, `${fmtN(U.burn)}/min`, S(U.burn > U.peak / 300 ? C.orange : C.green)); y++;
  } else { scr.put(ux + 2, y, 'no activity in the current 5-hour window', S(C.dim)); y += 4; }
  if (latestLimit && latestLimit.resetsAt > now && latestLimit.status === 'rejected') {
    scr.put(ux + 2, y, `⚠ ${latestLimit.type || ''} limit hit — resets ${new Date(latestLimit.resetsAt).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })}`, S(C.red, C.panel, BOLD), uw - 4);
  }
  y = 1 + topH - 2;
  scr.put(ux + 2, y, '48h', S(C.dim)); spark(scr, ux + 6, y, U.hours.slice(-(uw - 9)), C.blue, C.mag);

  // usage: today / week / models
  const vx = uw, vw = W - uw;
  box(scr, vx, 1, vw, topH, 'TOTALS', C.cyan, `${U.blocks} windows logged`);
  y = 2;
  const row = (lbl, r) => { scr.put(vx + 2, y, lbl, S(C.dim)); scr.put(vx + 10, y, fmtN(r.tok).padStart(7), S(C.hi, C.panel, BOLD)); scr.put(vx + 19, y, `in ${fmtN(r.in + r.cw)}  out ${fmtN(r.out)}  cache ${fmtN(r.cr)}`, S(C.text), vw - 21); y++; };
  row('today', U.today); row('7 days', U.week); y++;
  const models = Object.entries(U.week.models).sort((a, b) => b[1] - a[1]).slice(0, topH - 5);
  const mcol = [C.mag, C.cyan, C.blue, C.green, C.yellow];
  models.forEach(([m, t], i) => { scr.put(vx + 2, y, m.padEnd(12).slice(0, 12), S(mcol[i % 5])); bar(scr, vx + 15, y, vw - 26, t / (U.week.tok || 1), mcol[i % 5], mix(mcol[i % 5], C.hi, 0.4)); scr.put(vx + vw - 9, y, fmtN(t).padStart(7), S(C.text)); y++; });

  // workflows list
  const midY = 1 + topH; const midH = H - midY - 1;
  box(scr, 0, midY, leftW, midH, 'WORKFLOWS', C.title, `${workflows.length}`);
  if (sel >= workflows.length) sel = Math.max(0, workflows.length - 1);
  const rowsPer = 3; const vis = Math.floor((midH - 2) / rowsPer);
  const start = Math.max(0, Math.min(sel - Math.floor(vis / 2), workflows.length - vis));
  workflows.slice(start, start + vis).forEach((w, i) => {
    const idx = start + i; const yy = midY + 1 + i * rowsPer; const isSel = idx === sel; const b = isSel ? C.sel : C.panel;
    scr.fill(1, yy, leftW - 2, rowsPer - 1, S(C.text, b));
    const [col, icon] = w.count.running ? [C.cyan, SPIN[frame % SPIN.length]] : w.count.failed && !w.count.done ? STATE_STYLE.failed : w.count.failed ? [C.yellow, '!'] : STATE_STYLE.done;
    scr.put(1, yy, isSel ? '▌' : ' ', S(C.mag, b));
    scr.put(3, yy, icon, S(col, b, BOLD)); scr.put(5, yy, w.name, S(isSel ? C.hi : C.text, b, BOLD), leftW - 18);
    const ago = fmtAgo(now - w.last); scr.put(leftW - 2 - ago.length, yy, ago, S(C.dim, b));
    const tot = w.agents.length; const bw = Math.max(6, Math.min(14, leftW - 30));
    bar(scr, 5, yy + 1, bw, tot ? w.count.done / tot : 0, C.green, C.cyan);
    scr.put(6 + bw, yy + 1, `${w.count.done}/${tot}`, S(C.text, b));
    let info = `${w.id.replace(/^wf_/, '')} · ${w.session}`; if (w.count.failed) info = `${w.count.failed}✗ · ` + info;
    scr.put(12 + bw, yy + 1, info, S(C.dim, b), leftW - 14 - bw);
  });
  if (!workflows.length) scr.put(2, midY + 1, 'no workflow runs found under ' + PROJECTS, S(C.dim), leftW - 4);

  // agents of selected workflow
  const ax = leftW, aw = W - leftW; const w = workflows[sel];
  box(scr, ax, midY, aw, midH, w ? `AGENTS · ${w.name}` : 'AGENTS', C.mag, w ? `${fmtN(w.tokens)} tok` + (w.phases.length ? ` · ${w.phases.join(' › ')}` : '') : '');
  if (w) {
    let yy = midY + 1;
    if (w.summary) { scr.put(ax + 2, yy, w.summary, S(C.dim), aw - 4); yy++; }
    const cnt = `running ${w.count.running}   done ${w.count.done}   failed ${w.count.failed}${w.count.stale ? '   stale ' + w.count.stale : ''}${w.resumes ? '   resumed ×' + w.resumes : ''}`;
    scr.put(ax + 2, yy, cnt, S(C.text)); yy++;
    scr.put(ax + 2, yy, '─'.repeat(aw - 4), S(C.border)); yy++;
    const per = 2; const avail = Math.floor((midY + midH - 1 - yy) / per);
    agentScroll = Math.max(0, Math.min(agentScroll, w.agents.length - avail));
    w.agents.slice(agentScroll, agentScroll + avail).forEach((a) => {
      const [col, icon0] = STATE_STYLE[a.state] || [C.dim, '?']; const icon = a.state === 'running' ? SPIN[(frame + a.id.charCodeAt(1)) % SPIN.length] : icon0;
      scr.put(ax + 2, yy, icon, S(col, C.panel, BOLD));
      const tag = a.phase ? `[${a.phase}] ` : ''; const n = scr.put(ax + 4, yy, tag, S(C.mag), 16);
      scr.put(ax + 4 + n, yy, a.label, S(C.hi, C.panel, BOLD), aw - 34 - n);
      const right = `${shortModel(a.model)}  ${fmtN(a.usage.out).padStart(6)} out  ${fmtAgo(now - a.last).padStart(5)}`;
      scr.put(ax + aw - 2 - right.length, yy, right, S(C.dim));
      const act = a.act ? a.act.text : '—'; const actCol = !a.act ? C.dim : a.act.kind === 'err' ? C.red : a.act.kind === 'tool' ? C.cyan : a.act.kind === 'think' ? C.yellow : C.text;
      scr.put(ax + 4, yy + 1, a.state === 'done' ? '└ ' : '↳ ', S(C.border));
      scr.put(ax + 6, yy + 1, act, S(a.state === 'running' ? actCol : C.dim), aw - 8);
      yy += per;
    });
    if (w.agents.length > avail) scr.put(ax + aw - 16, midY + midH - 1, ` ${agentScroll + 1}-${Math.min(w.agents.length, agentScroll + avail)}/${w.agents.length} `, S(C.dim));
  }

  // footer
  const live = liveSessions.slice(0, 3).map((s) => `${s.status === 'busy' ? '●' : '○'} ${s.name || s.sessionId.slice(0, 8)}`).join('  ');
  scr.put(1, H - 1, '↑↓ workflow  PgUp/PgDn agents  r rescan  q quit', S(C.dim, C.bg));
  const ls = live ? `sessions: ${live}` : 'no live sessions'; scr.put(W - 1 - Math.min(Array.from(ls).length, W - 52), H - 1, ls, S(C.blue, C.bg), W - 52);
  scr.flush();
}

// ── snapshot / daemon (feeds the Claude Code panel mod) ─────────────────────
const OUT_DIR = path.join(CLAUDE, 'agent-monitor');
const SNAP = path.join(OUT_DIR, 'snapshot.json');
const PIDF = path.join(OUT_DIR, 'daemon.pid');

function snapshot() {
  const now = Date.now(); const U = usageStats(now);
  const limit = latestLimit && latestLimit.resetsAt > now && latestLimit.status === 'rejected' ? { resetsAt: latestLimit.resetsAt, type: latestLimit.type } : null;
  return {
    t: now,
    usage: { active: U.active && { start: U.active.start, end: U.active.end, tok: U.active.tok, out: U.active.out, n: U.active.n }, peak: U.peak, burn: U.burn, hours: U.hours,
      today: { tok: U.today.tok, out: U.today.out }, week: { tok: U.week.tok, out: U.week.out, models: Object.entries(U.week.models).sort((a, b) => b[1] - a[1]).slice(0, 4) }, limit },
    workflows: workflows.slice(0, 8).map((w) => ({ id: w.id, kind: w.kind, name: w.name, summary: w.summary.slice(0, 200), session: w.session, count: w.count, last: w.last, tokens: w.tokens, phases: w.phases, resumes: w.resumes,
      agents: w.agents.slice(0, 40).map((a) => ({ id: a.id, label: a.label, phase: a.phase, type: a.type || '', model: shortModel(a.model), state: a.state, last: a.last, out: a.usage.out,
        in: a.usage.in, cr: a.usage.cr, cw: a.usage.cw, start: a.start || 0, turns: a.turns || 0, calls: a.calls || 0, tools: a.tools || [],
        result: (a.result || '').slice(0, 240), error: (a.error || '').slice(0, 240),
        act: a.act && { kind: a.act.kind, text: a.act.text.slice(0, 160) }, recent: (a.recent || []).slice(0, 4).map((r) => ({ kind: r.kind, text: r.text.slice(0, 160) })) })) })),
    sessions: liveSessions.slice(0, 4).map((s) => ({ name: s.name || s.sessionId.slice(0, 8), status: s.status })),
  };
}

function writeSnap() {
  const txt = JSON.stringify(snapshot()); const tmp = SNAP + '.' + process.pid + '.tmp';
  try { fs.writeFileSync(tmp, txt); fs.renameSync(tmp, SNAP); } catch { try { fs.writeFileSync(SNAP, txt); fs.rmSync(tmp, { force: true }); } catch {} }
}

function daemonAlive() { const pid = parseInt((() => { try { return fs.readFileSync(PIDF, 'utf8'); } catch { return ''; } })(), 10); return pid && pid !== process.pid && pidAlive(pid); }

function runDaemon() {
  fs.mkdirSync(OUT_DIR, { recursive: true });
  if (daemonAlive()) process.exit(0);
  fs.writeFileSync(PIDF, String(process.pid));
  const selfM = fs.statSync(__filename).mtimeMs; let idleSince = 0;
  const loop = () => {
    try { if (fs.statSync(__filename).mtimeMs !== selfM) process.exit(0); } catch { process.exit(0); } // script edited: let --ensure start the new one
    try { const p = parseInt(fs.readFileSync(PIDF, 'utf8'), 10); if (p !== process.pid) process.exit(0); } catch {}
    try { scan(); writeSnap(); } catch {}
    if (liveSessions.length) idleSince = 0; else if (!idleSince) idleSince = Date.now(); else if (Date.now() - idleSince > 120e3) process.exit(0);
  };
  process.on('exit', () => { try { if (parseInt(fs.readFileSync(PIDF, 'utf8'), 10) === process.pid) fs.rmSync(PIDF); } catch {} });
  loop(); setInterval(loop, 2000);
}

function ensureDaemon() {
  fs.mkdirSync(OUT_DIR, { recursive: true });
  if (!daemonAlive()) {
    const { spawn } = require('child_process');
    spawn(process.execPath, [__filename, '--daemon'], { detached: true, stdio: 'ignore', windowsHide: true }).unref();
  }
  process.stdout.write(SNAP);
}

// ── main loop ───────────────────────────────────────────────────────────────
function cleanup() { process.stdout.write('\x1b[0m\x1b[?25h\x1b[?1049l'); }
function tick() {
  const now = Date.now();
  if (now - lastScan >= SCAN_MS) { try { scan(); } catch (e) { /* keep running */ } lastScan = now; }
  frame++; render();
}

if (require.main === module) {
  if (process.argv.includes('--daemon')) { runDaemon(); return; }
  if (process.argv.includes('--ensure')) { ensureDaemon(); process.exit(0); }
  if (process.argv.includes('--json')) { scan(); process.stdout.write(JSON.stringify(snapshot(), null, 1)); process.exit(0); }
  if (process.argv.includes('--once')) { scan(); render(); process.stdout.write('\n'); process.exit(0); }
  process.stdout.write('\x1b[?1049h\x1b[?25l\x1b[2J');
  process.on('exit', cleanup); process.on('SIGINT', () => process.exit(0));
  process.stdout.on('resize', () => { process.stdout.write('\x1b[2J'); render(); });
  if (process.stdin.isTTY) {
    process.stdin.setRawMode(true); process.stdin.resume(); process.stdin.setEncoding('utf8');
    process.stdin.on('data', (k) => {
      if (k === 'q' || k === '\u0003' || k === '\x1b') process.exit(0);
      else if (k === '\x1b[A' || k === 'k') { sel = Math.max(0, sel - 1); agentScroll = 0; }
      else if (k === '\x1b[B' || k === 'j') { sel = Math.min(workflows.length - 1, sel + 1); agentScroll = 0; }
      else if (k === '\x1b[5~') agentScroll = Math.max(0, agentScroll - 5);
      else if (k === '\x1b[6~') agentScroll += 5;
      else if (k === 'r') lastScan = 0;
      render();
    });
  }
  tick(); setInterval(tick, TICK_MS);
}
