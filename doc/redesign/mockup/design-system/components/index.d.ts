/** tod ZGX components: plain JS on window.TodZ. Small components return HTML strings. */
export type Status = 'Working' | 'Needs decision' | 'Approval' | 'Planning' | 'Waiting' | 'Done' | 'Failed' | 'Blocked' | 'Limited';
export interface Item { id: string; type: 'Task' | 'Requirement' | 'Constraint' | 'Component' | 'Lesson'; title: string; tags: string[]; status?: Status | null; phase?: string; cost?: number; desc: string; rel: Record<string, string[]>; decision?: Decision }
export interface Decision { q: string; options: string[]; context?: string; evidence?: string; age?: string; answer?: string; when?: string }
export type Chip = { kind: 'filter'; f: string; op: string; v: string } | { kind: 'sort'; f: string; dir: 'asc' | 'desc' } | { kind: 'group'; f: string } | { kind: 'nest'; f: string } | { kind: 'show'; fields: string[] };
export interface WindowProps { surface?: 'settings' | 'lifecycle'; palette?: boolean | string; theme?: 'dark' | 'light'; /** A starter view to open. */ view?: 'Workbench' | 'Shepherding' | 'Resolve blockers' | 'Agent watch'; autofocus?: boolean }
/** Mounts the interactive ZGX window mockup. */
export declare function Window(el: HTMLElement, props?: WindowProps): { state: object; render(): void };
/** Mounts the window with the command palette open, optionally on a query. */
export declare function CommandPalette(el: HTMLElement, query?: string): { state: object; render(): void };
/** Mounts the window on the Shepherding view. */
export declare function Shepherd(el: HTMLElement): { state: object; render(): void };
/** Mounts the window on the Resolve blockers view. */
export declare function ResolveBlockers(el: HTMLElement): { state: object; render(): void };
export declare function ConfigStrip(props: { chips: Chip[]; sel?: number }): string;
export declare function CollectionRow(props: { item: Item; fields?: string[]; cur?: boolean; marked?: boolean; depth?: number; chat?: 'seen' | 'working' | 'unseen' | null }): string;
export declare function DecisionCard(props: { decision: Decision; item?: string; keys?: boolean }): string;
export declare function Button(props: { label?: string; variant?: 'primary' | 'ghost' | 'danger'; size?: 'sm' | 'sm icon'; icon?: string; kbd?: string; /** Key hint drawn over the corner; never changes layout. */ hint?: string; disabled?: boolean; title?: string }): string;
export declare function Badge(props: { label: string; tone?: 'accent' | 'success' | 'warning' | 'danger' | 'info'; icon?: Status }): string;
export declare function StatusIcon(props: { status: Status; tip?: boolean }): string;
export declare function TypeIcon(item: Pick<Item, 'type' | 'status'>): string;
export declare function ChatIcon(state: 'seen' | 'working' | 'unseen' | null): string;
export interface IntegerFieldProps { key: string; value: number; min?: number; max?: number; unit?: string; label?: string }
/** The standard whole-number control (markup). */
export declare function IntegerField(props: IntegerFieldProps): string;
/** Attaches IntegerField behaviour inside root: digit filtering, Up/Down stepping, Enter commits, Escape reverts. */
export declare function bindIntegerFields(root: HTMLElement, onCommit?: (key: string, value: number) => void, onDone?: () => void): void;
export interface GraphNode { id: string; label: string; sub?: string; kind?: 'step' | 'gate'; col?: number; row?: number; /** Marks the current position. */ here?: boolean; /** Outline for a brief; say it in `sub` too. */ mark?: 'changed' | 'affected' | 'same' | 'fails' }
export interface GraphEdge { from: string; to: string; label?: string; /** A return route. */ back?: boolean }
/** `selected` is a node id, or `e<index>` for an edge. */
export interface GraphViewProps { key: string; nodes: GraphNode[]; edges: GraphEdge[]; selected?: string; label?: string; act?: string; /** Inside a scrolling page: fits itself, and plain scrolling scrolls the page. */ inline?: boolean }
/** The one graph component (markup). */
export declare function GraphView(props: GraphViewProps): string;
/** Attaches pan, zoom, minimap and selection. Keep `views` between renders. */
export declare function bindGraphViews(root: HTMLElement, views: Record<string, unknown>, onSelect?: (id: string, key: string) => void): void;
/** Handles a key for the focused graph; true when it did. */
export declare function graphKey(e: KeyboardEvent, props: GraphViewProps, views: Record<string, unknown>, select: (id: string) => void): boolean;
export declare function icon(name: string, cls?: string): string;
export declare function seed(): Item[];
