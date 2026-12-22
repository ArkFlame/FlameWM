// Workflow: one agent per item, then a second agent reviews. Run several in parallel (each caps at 10 agents).
// args: {issues:[N], tasks:[{name,text}], scouts:[[name,area]], repo:"/abs/path", notes:"extra context"}
export const meta = {
  name: 'fleet',
  description: 'Fix or scout in parallel, each in its own worktree, then review',
  phases: [{ title: 'Fix' }, { title: 'Review' }],
}
const docs = `${args.repo}/docs/goals/agents`
const head = (role, name) => `Repository: ${args.repo}. Read ${docs}/BRIEF.md and ${docs}/${role}.md first and obey them.
NAME=${name}. ${args.notes || ''}`
const items = [
  ...(args.issues || []).map(n => ({ name: `r${n}`, role: 'FIX', text: `Issue #${n}. A fix may already be on main: find what is still wrong.` })),
  ...(args.tasks || []).map(t => ({ name: t.name, role: 'FIX', text: t.text })),
  ...(args.scouts || []).map(([name, area]) => ({ name, role: 'SCOUT', text: `Area: ${area}` })),
]
return await pipeline(
  items,
  it => agent(`${head(it.role, it.name)}\n\n${it.text}`, { label: it.name, phase: 'Fix' }),
  (report, it) => !report || /NOTHING|already fixed|no commit/i.test(report) ? report
    : agent(`${head('REVIEW', it.name)}\n\nAuthor report: ${report}`, { label: `review:${it.name}`, phase: 'Review' }),
)
