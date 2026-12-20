export const meta = {
  name: 'plan-and-build',
  description: 'Opus 5.5 plans, reviews and diagnoses; Sonnet 5.5 (high effort) builds each step as soon as Opus finishes its spec, and waits whenever it catches up',
  whenToUse:
    'A code change big enough to plan (feature, refactor, migration). args: {task} or a task string. Optional: context, verify (commands), survey (areas to map first), planOnly, plan (build an approved plan), critique (whole-plan Opus pass before any building; default only with planOnly), surveys/outline/specs (reuse results from a stopped run), maxFixRounds, sequential, effort, ultracode (default true).',
  phases: [
    { title: 'Survey', detail: 'optional: Opus 5.5 maps each listed area of the code in parallel', model: 'claude-opus-5-5' },
    { title: 'Plan', detail: 'Opus 5.5 designs the change and outlines the build steps', model: 'claude-opus-5-5' },
    { title: 'Detail', detail: 'Opus 5.5 writes each step\'s spec, in build order; each one goes to Sonnet the moment it is done', model: 'claude-opus-5-5' },
    { title: 'Critique', detail: 'optional: a whole-plan Opus 5.5 pass before any code is written (planOnly, or critique: true)', model: 'claude-opus-5-5' },
    { title: 'Build', detail: 'Sonnet 5.5 (high) builds each step once its spec and its dependencies are ready, overlapping Opus', model: 'claude-sonnet-5-5' },
    { title: 'Review', detail: 'Opus 5.5 reviews each step against its spec; Sonnet fixes what it finds', model: 'claude-opus-5-5' },
    { title: 'Verify', detail: 'Opus 5.5 runs the checks and diagnoses failures; Sonnet fixes them', model: 'claude-opus-5-5' }
  ]
}

// Opus does all the thinking and never edits files (the read-only Plan agent type enforces that); Sonnet writes all the
// code and makes no design decisions of its own. Opus specs, Sonnet builds, Opus reviews, Sonnet fixes, Opus verifies.
//
// Run it:   Workflow({scriptPath: '.claude/workflows/plan-and-build.js', args: {task: 'what to build', verify: 'npm test'}})
// Big job:  args {task, planOnly: true} returns the plan without touching code; read it, then run again with
//           args {plan: <that plan>} to build exactly that plan (the Plan and Critique phases are skipped).
// Big codebase: args {survey: ['area 1: what to read', ...]} has an Opus agent map each area before planning.
// Planning:  Opus outlines the steps, then one Opus agent per step writes its full spec, so no single answer has to
//            hold the whole plan.
// Overlap:   the spec writers start in build order, and Sonnet starts building a step the moment its spec is written
//            and the steps it depends on are built and reviewed. When Sonnet catches up with Opus it simply waits for
//            the next spec, so it never builds from a guess. Opus reviews finished steps while Sonnet builds the next.
//            Steps that touch the same file never run at once (a lock per file, also covering files a spec adds).
//            The whole-plan critique would have to finish before any code, so it runs only with planOnly or
//            critique: true.
// Options:  context (extra notes for the planner), verify (command or list), maxFixRounds (default 2),
//           sequential (build one step at a time), critique (see above), effort ({survey, plan, detail, critique,
//           review, verify, code} overrides), ultracode (default true; false drops the ULTRACODE brief below).
// Pick up a stopped run (Workflow can only resume runs from the same session): pass what already finished as
//           surveys (array of survey results), outline (the outline result) and specs ({stepId: spec result});
//           those agents are skipped and the rest runs as normal.
// Changes are left uncommitted for you to review.
//
// Usage (2026-11-14): no blocking critique by default, step specs at high effort instead of xhigh, reviews at medium,
// surveys at medium, a spec writer that fails is retried once instead of a critique rewriting it, and the ultracode
// brief no longer tells agents that token cost is no constraint or to read every file in full.
//
// Ultracode: subagents never get the session's ultracode mode, not even with the keyword in their prompt, and they
// have no Workflow or Agent tool (checked 2026-11-01). So every agent, Sonnet coders included, gets the ultracode
// standard as a brief instead. Effort is a separate setting.
const OPUS = 'claude-opus-5-5'
const SONNET = 'claude-sonnet-5-5'

const opts = typeof args === 'string' ? { task: args } : args || {}
if (!opts.task && !opts.plan) throw new Error('Give the workflow a task: args: {task: "what to build"}, or {plan} from an earlier planOnly run.')
const task = opts.task || opts.plan.summary
const context = opts.context ? '\n\nExtra context from the user:\n' + opts.context : ''
const maxFixRounds = Number.isInteger(opts.maxFixRounds) ? opts.maxFixRounds : 2
const userVerify = [].concat(opts.verify || [])
const useCritique = opts.critique === undefined ? !!opts.planOnly : !!opts.critique
const EFFORT = {
  survey: 'medium',
  plan: 'xhigh',
  detail: 'high',
  critique: 'xhigh',
  review: 'medium',
  verify: 'high',
  code: 'high',
  ...(opts.effort || {})
}

const STEP = {
  type: 'object',
  properties: {
    id: { type: 'string', description: 'Short unique id, e.g. "s1"' },
    title: { type: 'string' },
    files: { type: 'array', items: { type: 'string' }, description: 'Every file this step creates, edits or deletes (repo-relative)' },
    dependsOn: { type: 'array', items: { type: 'string' }, description: 'Ids of steps that must be finished first' },
    spec: {
      type: 'string',
      description:
        'Complete, self-contained instructions for the coder: exact paths, names, signatures, data shapes, behaviour, error handling, edge cases, which existing helpers to reuse, the style to match, tests to write, and what not to touch.'
    },
    acceptance: { type: 'array', items: { type: 'string' }, description: 'Concrete checks: commands to run and what they must show' }
  },
  required: ['id', 'title', 'files', 'dependsOn', 'spec', 'acceptance']
}
const SURVEY = {
  type: 'object',
  properties: {
    area: { type: 'string' },
    files: { type: 'array', items: { type: 'string' }, description: 'The files in this area (repo-relative)' },
    behaviour: { type: 'string', description: 'What it does today, as the user sees it and internally, including limits' },
    interfaces: { type: 'string', description: 'Its IPC channels, exports, events, network or CLI surface, with argument and result shapes' },
    dependencies: { type: 'string', description: 'Libraries, OS APIs, external programs and network services it relies on' },
    dataFormats: { type: 'string', description: 'Files and formats it reads or writes, and what must stay compatible' },
    risks: { type: 'array', items: { type: 'string' } },
    forTheTask: { type: 'string', description: 'What the task means for this area: what must change, the options, and your recommendation' }
  },
  required: ['area', 'files', 'behaviour', 'interfaces', 'dependencies', 'dataFormats', 'risks', 'forTheTask']
}
const OUTLINE = {
  type: 'object',
  properties: {
    summary: { type: 'string', description: 'What the finished change does, in two or three sentences' },
    approach: { type: 'string', description: 'The design decisions and why, including options rejected. The step writers follow it.' },
    risks: { type: 'array', items: { type: 'string' } },
    verify: { type: 'array', items: { type: 'string' }, description: 'Shell commands that prove the whole change works' },
    steps: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          id: STEP.properties.id,
          title: { type: 'string' },
          files: STEP.properties.files,
          dependsOn: STEP.properties.dependsOn,
          goal: {
            type: 'string',
            description: 'What this step must achieve, the design decisions it carries out, and how it fits with the steps around it'
          }
        },
        required: ['id', 'title', 'files', 'dependsOn', 'goal']
      }
    }
  },
  required: ['summary', 'approach', 'risks', 'verify', 'steps']
}
const DETAIL = {
  type: 'object',
  properties: {
    files: { type: 'array', items: { type: 'string' }, description: 'Final list of every file this step creates, edits or deletes (repo-relative)' },
    spec: STEP.properties.spec,
    acceptance: STEP.properties.acceptance,
    notes: { type: 'string', description: 'Problems with the outline for this step (wrong file, dependency or assumption, clash with another step); empty if none' }
  },
  required: ['files', 'spec', 'acceptance', 'notes']
}
const CRITIQUE = {
  type: 'object',
  properties: {
    changes: { type: 'array', items: { type: 'string' }, description: 'Each change you made and why; empty if the plan was already right' },
    approach: { type: 'string', description: 'The full corrected approach, only if it changed; otherwise empty' },
    risks: { type: 'array', items: { type: 'string' }, description: 'The full corrected risk list, only if it changed; otherwise empty' },
    verify: { type: 'array', items: { type: 'string' }, description: 'The full corrected verify list, only if it changed; otherwise empty' },
    replaceSteps: { type: 'array', items: STEP, description: 'Complete new versions of steps you changed (same id) and steps you added (new id)' },
    removeStepIds: { type: 'array', items: { type: 'string' } }
  },
  required: ['changes', 'approach', 'risks', 'verify', 'replaceSteps', 'removeStepIds']
}
const BUILD = {
  type: 'object',
  properties: {
    status: { type: 'string', enum: ['done', 'blocked'] },
    filesChanged: { type: 'array', items: { type: 'string' }, description: 'Repo-relative paths, written as in the plan' },
    summary: { type: 'string', description: 'What you wrote, and anything the reviewer should know' },
    checks: { type: 'string', description: 'The acceptance commands you ran and their results' },
    blockedBecause: { type: 'string', description: 'Only when blocked: what in the spec is wrong or impossible' }
  },
  required: ['status', 'filesChanged', 'summary', 'checks']
}
const REVIEW = {
  type: 'object',
  properties: {
    approved: { type: 'boolean', description: 'True only when no must-fix issue remains' },
    issues: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          severity: { type: 'string', enum: ['must-fix', 'should-fix'] },
          file: { type: 'string' },
          problem: { type: 'string' },
          fix: { type: 'string', description: 'Exactly what to change, precise enough to apply without judgment' }
        },
        required: ['severity', 'file', 'problem', 'fix']
      }
    },
    notes: { type: 'string' }
  },
  required: ['approved', 'issues', 'notes']
}
const VERIFY = {
  type: 'object',
  properties: {
    passed: { type: 'boolean' },
    results: {
      type: 'array',
      items: {
        type: 'object',
        properties: { command: { type: 'string' }, passed: { type: 'boolean' }, summary: { type: 'string' } },
        required: ['command', 'passed', 'summary']
      }
    },
    diagnosis: { type: 'string', description: 'Root cause of each failure; empty when everything passed' },
    fixes: {
      type: 'array',
      items: {
        type: 'object',
        properties: { file: { type: 'string' }, instruction: { type: 'string' } },
        required: ['file', 'instruction']
      }
    }
  },
  required: ['passed', 'results', 'diagnosis', 'fixes']
}

// The ultracode standard, written out because subagents never receive the mode itself.
const ULTRACODE =
  opts.ultracode === false
    ? ''
    : [
        'ULTRACODE is on for this task: a correct, complete result matters more than a fast one.',
        'Read the code you rely on (whole functions and their callers, not snippets) and check claims against it instead of assuming. Do not re-read files or re-run checks whose result cannot have changed.',
        'Work through edge cases and failure modes deliberately. Prefer one more check over one more assumption.',
        'Before you report, go back over your work against your instructions, fix every gap you find, and report honestly what passed, what failed and what you could not check.'
      ].join('\n') + '\n\n'
const READ_ONLY =
  ULTRACODE +
  'You are the planner and reviewer. Do not create, edit or delete any file, and do not run commands that change files or git state (no installs, formatters with --write, commit, checkout, stash or reset). Read code and run read-only commands and tests only.'
const CODER_RULES =
  ULTRACODE +
  [
  'You are the coder. A senior engineer (Opus) designed this step; implement it exactly as specified.',
  'Do not redesign, rename, add features or refactor beyond the spec. If something in the spec is wrong or impossible, stop and report status "blocked" with the reason instead of improvising.',
  'Touch only the files listed for this step. Other coders may be editing other files at the same time: never revert, reformat or delete changes you did not make, and run formatters only on your own files.',
  'Do not commit, push, stash, reset or switch branches.',
  'Match the style of the surrounding code. When done, run the acceptance checks and report the real results.'
].join('\n')

const planText = p =>
  'Summary: ' + p.summary + '\n\nApproach: ' + p.approach + '\n\nRisks:\n- ' + (p.risks || []).join('\n- ') +
  '\n\nVerify commands:\n- ' + (p.verify || []).join('\n- ') + '\n\nSteps:\n' +
  p.steps.map(s => `[${s.id}] ${s.title}\n  files: ${s.files.join(', ')}\n  after: ${s.dependsOn.join(', ') || '-'}\n  spec: ${s.spec}\n  acceptance: ${s.acceptance.join(' | ')}`).join('\n\n')

const outlineText = o =>
  o.steps.map(s => `[${s.id}] ${s.title}\n  files: ${s.files.join(', ')}\n  after: ${s.dependsOn.join(', ') || '-'}\n  goal: ${s.goal}`).join('\n\n')
const surveyText = notes =>
  notes.length
    ? '\n\nSurvey notes, one area each:\n\n' +
      notes
        .map(n =>
          [`## ${n.area}`, 'Files: ' + n.files.join(', '), 'Behaviour: ' + n.behaviour, 'Interfaces: ' + n.interfaces, 'Dependencies: ' + n.dependencies, 'Data and formats: ' + n.dataFormats, 'Risks:\n- ' + n.risks.join('\n- '), 'For the task: ' + n.forTheTask].join('\n')
        )
        .join('\n\n')
    : ''

// Critique edits: replaced steps keep their place, new ones go at the end (dependencies decide the build order).
function applyCritique(p, c) {
  const removed = new Set(c.removeStepIds || [])
  const replaced = new Map((c.replaceSteps || []).map(s => [s.id, s]))
  const steps = p.steps.filter(s => !removed.has(s.id)).map(s => replaced.get(s.id) || s)
  for (const s of c.replaceSteps || []) if (!p.steps.some(x => x.id === s.id)) steps.push(s)
  const kept = new Set(steps.map(s => s.id))
  return {
    ...p,
    approach: c.approach || p.approach,
    risks: c.risks && c.risks.length ? c.risks : p.risks,
    verify: c.verify && c.verify.length ? c.verify : p.verify,
    steps: steps.map(s => ({ ...s, dependsOn: (s.dependsOn || []).filter(d => kept.has(d)) }))
  }
}

// Build order: dependencies first, unknown ids dropped, cycles broken in plan order, and steps that share a planned
// file (or every step, with sequential) run one after another in plan order.
function order(list) {
  const byId = new Map()
  list.forEach((s, i) => {
    const id = byId.has(s.id) ? s.id + '-' + i : s.id
    byId.set(id, { ...s, id, files: s.files || [], dependsOn: [...new Set(s.dependsOn || [])] })
  })
  const all = [...byId.values()]
  for (const s of all) {
    const unknown = s.dependsOn.filter(d => !byId.has(d))
    if (unknown.length) log(`Step ${s.id}: ignoring unknown dependencies ${unknown.join(', ')}`)
    s.dependsOn = s.dependsOn.filter(d => byId.has(d) && d !== s.id)
  }
  const out = []
  const placed = new Set()
  while (out.length < all.length) {
    const ready = all.filter(s => !placed.has(s.id) && s.dependsOn.every(d => placed.has(d)))
    if (!ready.length) {
      const rest = all.filter(s => !placed.has(s.id))
      log(`Dependency cycle among ${rest.map(s => s.id).join(', ')}; building those in plan order.`)
      rest.forEach(s => {
        s.dependsOn = s.dependsOn.filter(d => placed.has(d))
        out.push(s)
        placed.add(s.id)
      })
      break
    }
    ready.forEach(s => {
      out.push(s)
      placed.add(s.id)
    })
  }
  out.forEach((s, i) => {
    const earlier = out.slice(0, i)
    const shared = earlier.filter(e => e.files.some(f => s.files.includes(f))).map(e => e.id)
    const serial = opts.sequential && i ? [earlier[i - 1].id] : []
    s.dependsOn = [...new Set([...s.dependsOn, ...shared, ...serial])]
  })
  return out
}

// One Opus agent writes one step's spec; a failed writer is retried once. Resolves to the full step, or null.
async function writeSpec(outline, s, notes) {
  const given = opts.specs && opts.specs[s.id]
  for (let attempt = 0; attempt < 2; attempt++) {
    const d = given ? (attempt ? null : given) : await agent(
      [
        'Write the full build spec for one step of a planned change.',
        READ_ONLY,
        'Task: ' + task + context,
        '',
        'Design (follow it): ' + outline.approach,
        '',
        'All steps, for context (write only yours):\n' + outlineText(outline),
        '',
        `Your step [${s.id}] ${s.title}`,
        'Files: ' + s.files.join(', '),
        'After: ' + (s.dependsOn.join(', ') || '-'),
        'Goal: ' + s.goal,
        '',
        'Read the code this step touches. The spec goes to a coder model (Sonnet 5.5) that follows instructions literally, sees only this step plus the plan summary and design, and must not have to make design decisions. Make it self-contained and precise: exact file paths, names, signatures, data shapes, behaviour, error handling and edge cases, existing helpers to reuse, the style to match, the tests to write, and what not to touch. Give acceptance checks that prove this step works on its own.',
        'Earlier steps may still be being written or built while you work, so their files may not show their changes yet. Rely on the interfaces the outline and design give for them, and name those interfaces exactly in your spec.',
        'Keep to the files the outline gives this step. If you must touch another file, list it and say why in "notes". If the outline is wrong for this step (a missing file, a wrong dependency, a clash with another step), keep the spec workable and say what is wrong in "notes".',
        notes
      ].join('\n'),
      { label: `spec ${s.id}${attempt ? ' (retry)' : ''}`, phase: 'Detail', model: OPUS, effort: EFFORT.detail, agentType: 'Plan', schema: DETAIL }
    ).catch(() => null)
    if (d) {
      if (d.notes) detailNotes.push(`[${s.id}] ${d.notes}`)
      return { id: s.id, title: s.title, files: [...new Set([...s.files, ...(d.files || [])])], dependsOn: s.dependsOn, spec: d.spec, acceptance: d.acceptance || [] }
    }
  }
  log(`Spec ${s.id}: the spec writer failed twice; this step and the steps after it are skipped.`)
  return null
}

// ---- Plan: survey (optional), outline, then per-step specs (streamed to the coders, or critiqued first) ----
let plan = opts.plan
let critiqueChanges = []
let surveys = []
let detailNotes = []
let ordered = null // steps in build order (dependsOn final)
let specOf = null // step id -> Promise<full step or null>
if (!plan) {
  const areas = opts.surveys ? [] : [].concat(opts.survey || [])
  if (opts.surveys) {
    surveys = [].concat(opts.surveys).filter(Boolean)
    log(`Survey: reusing ${surveys.length} survey notes from an earlier run.`)
  }
  if (areas.length) {
    phase('Survey')
    surveys = (
      await parallel(
        areas.map((area, i) => () =>
          agent(
            [
              'Survey one area of the current repository for this task:',
              task + context,
              '',
              READ_ONLY,
              'Your area: ' + area,
              'Read the files in your area, plus what they depend on where it matters for the task. Describe the area as it is today and what the task means for it. An architect will plan the whole task from your notes and those of the other surveyors, so be concrete: file, function and channel names, data shapes, formats on disk, external programs, OS APIs, edge cases and gotchas.'
            ].join('\n'),
            { label: `survey ${i + 1}: ${area.split(/[:(]/)[0].slice(0, 40)}`, phase: 'Survey', model: OPUS, effort: EFFORT.survey, agentType: 'Plan', schema: SURVEY }
          )
        )
      )
    ).filter(Boolean)
    if (!surveys.length) throw new Error('Every survey agent failed, so there is nothing to plan from. Check their errors (a usage limit, for example) and run again.')
    if (surveys.length < areas.length) log(`Survey: ${areas.length - surveys.length} of ${areas.length} areas returned nothing; planning without them.`)
    else log(`Survey: ${surveys.length} areas mapped.`)
  }
  const notes = surveyText(surveys)

  phase('Plan')
  if (opts.outline) log('Plan: reusing the outline from an earlier run.')
  const outline = opts.outline || await agent(
    [
      'Plan this change to the code in the current repository:',
      task + context,
      '',
      READ_ONLY,
      surveys.length
        ? 'Surveyors have already mapped the code area by area; their notes are below. Use them, and check anything you rely on against the code.'
        : 'Read the relevant code first: structure, conventions, tests, build and check commands.',
      'Write the design and an outline of build steps. Separate architects will each write the full spec of one step from your outline, and a coder model (Sonnet 5.5) starts building each step as soon as its spec is written, while later specs are still being written. No one reviews the whole plan before building starts, so get the cross-step contracts right here: give every step a precise goal (what it must achieve, the decisions it carries out, and the exact names, signatures and data shapes it shares with other steps).',
      'Size each step as one coherent change a coder can finish and test on its own (up to a few hundred lines). Order the steps so the foundations come first. Give steps disjoint file lists where possible so independent steps can be built in parallel, and list dependencies explicitly. Include test steps. Leave out anything the task does not need.',
      'Put the design decisions and their reasons in "approach"; the step writers will follow it. List the commands that prove the whole change works (tests, lint, type checks, build) in "verify".',
      notes
    ].join('\n'),
    { label: 'outline', phase: 'Plan', model: OPUS, effort: EFFORT.plan, agentType: 'Plan', schema: OUTLINE }
  )
  if (!outline) throw new Error('The planner agent did not finish (see its error). Nothing was changed; run again.')
  if (!outline.steps || !outline.steps.length) throw new Error('The planner returned no steps.')
  log(`Outline: ${outline.steps.length} steps. ${outline.summary}`)
  plan = { summary: outline.summary, approach: outline.approach, risks: outline.risks, verify: outline.verify, steps: [] }

  // Spec writers start in build order, so the concurrency queue hands Opus the steps Sonnet needs first.
  const outlineOrdered = order(outline.steps)
  if (useCritique) {
    phase('Detail')
    const steps = await parallel(
      outlineOrdered.map(s => () => writeSpec(outline, s, notes).then(x => x || { ...s, spec: 'NOT WRITTEN (the spec writer failed). Goal: ' + s.goal, acceptance: [] }))
    )
    plan.steps = steps.map((x, i) => x || { ...outlineOrdered[i], spec: 'NOT WRITTEN (the spec writer failed). Goal: ' + outlineOrdered[i].goal, acceptance: [] })

    phase('Critique')
    const crit = await agent(
      [
        'Critique and improve this build plan before any code is written. The task:',
        task + context,
        '',
        READ_ONLY,
        'Check it against the actual code. Look for: steps that miss part of the task; wrong assumptions about existing code; specs too vague for a literal-minded coder; contradictions between steps (names, signatures, files, order); missing tests or edge cases; wrong or missing dependencies; two steps that would edit the same file at once; verify commands that would not catch a broken result. Write the full spec for any step marked NOT WRITTEN.',
        'Return only what changes: complete new versions of the steps you changed (same id) or added (new id), the ids of steps to remove, and the approach, risks or verify list only if they changed. List each change you made.',
        detailNotes.length ? '\nThe step writers flagged these problems with the outline:\n- ' + detailNotes.join('\n- ') : '',
        '',
        planText(plan)
      ].join('\n'),
      { label: 'critique', phase: 'Critique', model: OPUS, effort: EFFORT.critique, agentType: 'Plan', schema: CRITIQUE }
    )
    if (crit) {
      plan = applyCritique(plan, crit)
      critiqueChanges = crit.changes || []
      log(`Critique: ${critiqueChanges.length} change(s); the plan now has ${plan.steps.length} steps.`)
    } else log('The critique returned nothing; using the plan as written.')
  } else {
    ordered = outlineOrdered
    specOf = new Map(ordered.map(s => [s.id, writeSpec(outline, s, notes)]))
    log('Specs are being written in build order; Sonnet starts each step as soon as its spec and dependencies are ready.')
  }
}
if (opts.planOnly) {
  if (specOf) plan.steps = (await Promise.all(ordered.map(s => specOf.get(s.id)))).filter(Boolean)
  return { status: 'planned', task, plan, critique: critiqueChanges, detailNotes, survey: surveys }
}
if (!specOf) {
  ordered = order(plan.steps)
  specOf = new Map(ordered.map(s => [s.id, Promise.resolve(s)]))
}

// A lock per file: steps that share a file never build at once, even a file a spec added after the outline.
// All of a step's locks are taken in one synchronous move, so two steps can never deadlock on each other.
const fileLocks = new Map()
async function withFiles(files, fn) {
  const keys = [...new Set(files.map(f => f.split('\\').join('/').replace(/^\.\//, '').toLowerCase()))]
  const before = keys.map(k => fileLocks.get(k) || Promise.resolve())
  let release
  const mine = new Promise(r => (release = r))
  keys.forEach(k => fileLocks.set(k, mine))
  await Promise.all(before)
  try {
    return await fn()
  } finally {
    release()
  }
}

// ---- Build, then review and fix each step ----
const coderPrompt = s =>
  [
    CODER_RULES,
    '',
    'Overall change (for context only; build just your step): ' + plan.summary,
    'Design: ' + plan.approach,
    '',
    `Your step [${s.id}] ${s.title}`,
    'Files: ' + s.files.join(', '),
    'Spec:\n' + s.spec,
    'Acceptance checks:\n- ' + s.acceptance.join('\n- ')
  ].join('\n')

async function buildStep(s) {
  let built = await agent(coderPrompt(s), {
    label: `build ${s.id}`,
    phase: 'Build',
    model: SONNET,
    effort: EFFORT.code,
    schema: BUILD
  })
  if (!built) return { id: s.id, title: s.title, status: 'failed', files: s.files, note: 'The coder agent did not finish.' }
  if (built.status === 'blocked') return { id: s.id, title: s.title, status: 'blocked', files: s.files, note: built.blockedBecause || built.summary }
  let review = null
  for (let round = 0; ; round++) {
    review = await agent(
      [
        `Review step [${s.id}] ${s.title} of a planned change, as built by the coder.`,
        READ_ONLY,
        'Read the step files as they are now (git diff -- <files>, plus any new files) and run the acceptance checks yourself. Judge the code against the spec: correctness, edge cases, error handling, tests, and fit with the surrounding code. Approve only when no must-fix issue remains. For each issue give a fix precise enough to apply without judgment. Do not flag changes in files outside this step.',
        '',
        'Files: ' + s.files.join(', '),
        'Spec:\n' + s.spec,
        'Acceptance checks:\n- ' + s.acceptance.join('\n- '),
        '',
        "Coder's report: " + built.summary + '\nChecks the coder ran: ' + built.checks
      ].join('\n'),
      { label: `review ${s.id}${round ? ' #' + (round + 1) : ''}`, phase: 'Review', model: OPUS, effort: EFFORT.review, agentType: 'Plan', schema: REVIEW }
    )
    if (!review || review.approved || round >= maxFixRounds) break
    const fixed = await agent(
      [
        CODER_RULES,
        '',
        `The reviewer found problems in step [${s.id}] ${s.title}. Apply exactly these fixes, then rerun the acceptance checks.`,
        ...review.issues.map((x, i) => `${i + 1}. [${x.severity}] ${x.file}: ${x.problem}\n   Fix: ${x.fix}`),
        '',
        'Files: ' + s.files.join(', '),
        'Original spec (for reference):\n' + s.spec,
        'Acceptance checks:\n- ' + s.acceptance.join('\n- ')
      ].join('\n'),
      { label: `fix ${s.id} #${round + 1}`, phase: 'Build', model: SONNET, effort: EFFORT.code, schema: BUILD }
    )
    if (fixed) built = fixed
  }
  const open = review ? review.issues : []
  // Coders sometimes report absolute paths; map those back to the planned repo-relative ones.
  const asPlanned = f => {
    const n = f.split('\\').join('/')
    return s.files.find(p => n === p || n.endsWith('/' + p)) || n
  }
  return {
    id: s.id,
    title: s.title,
    status: review && review.approved ? 'approved' : review ? 'needs attention' : 'not reviewed',
    files: [...new Set([...s.files, ...(built.filesChanged || []).map(asPlanned)])],
    openIssues: open
  }
}

// Each step waits for its own spec and for the steps it depends on (built and reviewed), then takes its file locks.
// That wait is the brake: when Sonnet catches up with Opus it idles until the next spec arrives.
const runs = new Map()
for (const s of ordered) {
  runs.set(
    s.id,
    Promise.all([specOf.get(s.id), ...s.dependsOn.map(d => runs.get(d))]).then(([spec, ...deps]) => {
      if (!spec) return { id: s.id, title: s.title, status: 'failed', files: s.files, note: 'No spec: the Opus spec writer failed.' }
      const broken = deps.filter(d => !d || d.status === 'failed' || d.status === 'blocked' || d.status === 'skipped')
      if (broken.length)
        return { id: s.id, title: s.title, status: 'skipped', files: s.files, note: 'Depends on unfinished step(s): ' + broken.map(d => (d ? d.id : '?')).join(', ') }
      const step = { ...spec, id: s.id, dependsOn: s.dependsOn }
      return withFiles(step.files, () => buildStep(step))
    })
  )
}
const results = await Promise.all(ordered.map(s => runs.get(s.id)))
const builtSteps = (await Promise.all(ordered.map(s => specOf.get(s.id)))).map((x, i) => x || ordered[i])
log(results.map(r => `${r.id} ${r.status}`).join(', '))

// ---- Verify the whole change; Opus diagnoses, Sonnet fixes ----
phase('Verify')
const verifyCommands = [...new Set([...userVerify, ...(plan.verify || [])])]
let verification = null
for (let round = 0; ; round++) {
  verification = await agent(
    [
      'Verify a finished, planned change as a whole.',
      READ_ONLY,
      'Run every verify command below and inspect the overall diff (git status, git diff) for integration problems between steps: mismatched names or signatures, missing wiring, leftovers. When something fails, find the root cause and give file-by-file fix instructions precise enough for a literal-minded coder.',
      '',
      'Task: ' + task,
      'Summary: ' + plan.summary,
      'Verify commands:\n- ' + (verifyCommands.join('\n- ') || '(none given: run the project\'s tests and checks)'),
      'Step results:\n' + results.map(r => `- ${r.id} ${r.title}: ${r.status}${r.note ? ' (' + r.note + ')' : ''}`).join('\n'),
      detailNotes.length && !critiqueChanges.length
        ? '\nNo one reviewed the whole plan before building. The spec writers flagged these problems with the outline; check that each was handled:\n- ' + detailNotes.join('\n- ')
        : ''
    ].join('\n'),
    { label: `verify${round ? ' #' + (round + 1) : ''}`, phase: 'Verify', model: OPUS, effort: EFFORT.verify, agentType: 'Plan', schema: VERIFY }
  )
  if (!verification || verification.passed || round >= maxFixRounds || !verification.fixes.length) break
  await agent(
    [
      CODER_RULES.replace('Touch only the files listed for this step.', 'Touch only the files named below.'),
      '',
      'The final verification failed. Diagnosis: ' + verification.diagnosis,
      'Apply exactly these fixes:',
      ...verification.fixes.map((f, i) => `${i + 1}. ${f.file}: ${f.instruction}`),
      '',
      'Then rerun:\n- ' + verifyCommands.join('\n- ')
    ].join('\n'),
    { label: `fix verify #${round + 1}`, phase: 'Verify', model: SONNET, effort: EFFORT.code, schema: BUILD }
  )
}

return {
  status: verification && verification.passed && results.every(r => r.status === 'approved') ? 'done' : 'needs attention',
  task,
  plan: { summary: plan.summary, approach: plan.approach, risks: plan.risks, steps: builtSteps.map(s => ({ id: s.id, title: s.title, files: s.files, dependsOn: s.dependsOn })) },
  critique: critiqueChanges,
  detailNotes,
  steps: results,
  verification,
  filesChanged: [...new Set(results.flatMap(r => r.files || []))]
}
