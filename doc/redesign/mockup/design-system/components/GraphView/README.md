# GraphView

The one component for every graph: lifecycle workflows now; dependencies, relationships and runs later. Give it nodes and edges; it handles layout, routing, pan and zoom.

- **Opens readable.** A graph that fits opens whole. A larger one opens at 100% with the selection in view, never shrunk to fit.
- **Pan:** drag, scroll, or Shift with arrows. **Zoom:** pinch, ⌘ or Ctrl with scroll (towards the pointer), + and −, or the corner controls. 0 is actual size, F fits everything. Range 20–300%.
- **Minimap** appears only when part of the graph is out of view. Click or drag it to move.
- **Select** a node or an edge by clicking. Arrows go to the nearest node in that direction, and the view follows.
- **Layout:** place nodes with `col` and `row`, or leave them out for automatic layers. Edges route themselves, and two-way pairs run side by side.
- **Meaning without colour:** a gate has a dashed outline, a return route a dashed line, the current position a flag.

Keep the `views` object outside rendering so pan and zoom survive a redraw. Editing in place is opt-in and lives with the caller: give a node `edit: {val}` (an input in its box), `problem` (outlined, with a `!`), an edge `edit` or `problem`, and the graph `tools` (a small toolbar under the selection), `handle` (to start a connection) and `preview` (the arrow being drawn). Steps slide to their new places when an edit moves them. The Lifecycle page of the mockup is the reference.
