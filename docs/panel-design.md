# Panel design (Orca right sidebar)

The Treile panel (`plugin/src/panel.tsx`) is designed for Orca's right sidebar at 320-400 px;
wider is a bonus. It uses only Orca's components (no build step, no dependencies), so it follows
Orca's light and dark themes, focus and keyboard rules.

## Structure

Three levels, each a drill-in with a back button in the header (`‹ Fleet`, `‹ crowpc-dev`):

1. **Fleet**: a one-line summary ("3 machines · 1 unreachable · 2 need attention"), then *Needs
   attention* (failed and overdue units of every machine), then *Machines*, each with a status
   dot and "all ok", "1 failed · 1 overdue" or why it is unreachable. With a single machine the
   panel opens straight on it.
2. **Machine**: name, status badge, one line of facts (OS, units, CPU, memory, agent version),
   then *Needs attention*, *Timers and services* (running and scheduled), *Scheduled tasks*
   (Windows) and a collapsed *Idle* group.
3. **Unit**: status badge, description, service and timer state, next and last run, Restart
   for controllable services, and the log.

Rules applied throughout:

- **Problems first.** Failed and overdue rows lead every list; healthy idle rows are collapsed.
- **One row per job.** `foo.service` and `foo.timer` are one row, `foo`, whose second line says
  what matters now: "failed: exit-code · 5m ago", "overdue · was due 20m ago", "running · since
  4m ago", "next in 43m · last 1h ago". Times are Orca `RelativeTime`, kept current without
  polling. Hash-named template instances are shortened (`ci-runner-run@987deadd…`).
- **Two-line list rows instead of a table**: a table's columns truncate unit names at sidebar
  width and hide the times.
- **Header**: no raw agent URL (it is in Settings); "12s ago" for the last poll and a refresh icon
  button.
- **Logs as a detail view**: newest 60 lines (400 on request), local short timestamps (`21:05:32`
  today, `Dec 1 21:05` before), `ERR`/`WARN` tags from journal priorities, no wrap by default with
  a Wrap switch, horizontal scroll.
- **Intentional states**: loading skeleton, "Connect an agent" when no URL is set, the agent not
  answering, an unreachable machine (with the full error in its view, a short phrase in lists),
  partial data, game mode on, no watched units.

The view model (`plugin/src/model.ts`: rows, statuses, summaries, log formatting) is pure and
tested in `plugin/src/model.test.ts`; the panel is layout only. The worker protocol did not
change; `protocol.ts` only gained types for fields the agent already sent (metrics, containers).

## Sources

- VS Code UX guidelines, [Views](https://code.visualstudio.com/api/ux-guidelines/views): views in a
  sidebar are lists or trees with few toolbar actions (it warns against crowded toolbars and more
  than three actions per item), and detail opens on selection rather than inline.
- Atlassian Statuspage, [component statuses](https://support.atlassian.com/statuspage/docs/what-is-statuspage/):
  status pages reduce health to a few named states shown as coloured dots (operational, degraded,
  partial or major outage); the panel's dot and "all ok" / "failed" / "overdue" / "unreachable"
  follow that convention.
- Tailscale admin console, [machines list](https://tailscale.com/kb/1176/filters): a machine shows
  either "connected" or when it was last seen, which is the model for "unreachable: connection
  refused" in place of a raw error.
- Orca's components catalog and limits ([plugin-declarative-ui.md](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-declarative-ui.md#catalog)):
  `List`/`ListItem` (a pressable row cannot contain controls, so Restart lives in the detail
  view), `Collapsible`, `RelativeTime`, `CodeView`, `Skeleton`, `IconButton`.

## Known limits

- `CodeView` has no scroll position: the log opens at its oldest shown line, so only the newest
  60 are fetched by default to keep the newest close.
- Orca's icon set has no back arrow; the back button is a text button (`‹ Fleet`).
- Screenshots for this change were taken in Orca's light theme (a private Orca instance drawing
  on a virtual display); the components follow the dark theme by construction.
