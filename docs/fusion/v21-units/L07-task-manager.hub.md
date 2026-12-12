# L07 Task Manager shared UI hub request

Owner: parent, because `ui/task-manager/**` and the shared UI input/scroll hubs are outside
`crates/flamewm-task-manager/**`.

Keep the existing fixed process-table header and add a vertical scrollbar track/thumb beside
`#process-list`. Keep rows clipped within the existing list viewport; do not increase document row
count or resize the window when the process count grows. The thumb geometry must represent
`visible_rows / filtered_process_count`, with its position representing the clamped first visible
filtered row. A single filtered process or empty result must not produce a draggable range.

Wire wheel, track click and thumb drag to the task-manager owner using the existing typed UI
interaction boundary. The owner must receive enough information to map pointer position to a
filtered row offset; do not invent a second independent scroll state in the template. Preserve the
fixed column-header alignment and keep the row viewport bounded at small window sizes.

Implementation dependencies: establish the existing shared drag/scroll event payload before
choosing the concrete action names or geometry-update API. L07 has not edited the template or
guessed a new shared event contract.
